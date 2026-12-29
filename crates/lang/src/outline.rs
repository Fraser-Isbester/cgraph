//! From source text to an [`Outline`]: declared symbols, their structural hashes, and the
//! names they mention.
//!
//! A structural hash covers the shape and tokens of a symbol but not its comments, its
//! formatting, its own name, or the bodies of symbols nested inside it. Consequences:
//!
//! * reformatting and re-commenting a file changes no hash;
//! * a renamed or moved symbol keeps its hash, which is how moves are recognised;
//! * editing a method changes the method, not the class around it.

use crate::scip::Names;
use crate::value::{Base, MAX_EXPRESSION, Raw, Reader, member};
use cgraph_core::graph::NodeKind;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use tree_sitter::{Node, Parser, Tree};

/// Bump when hashes or outlines change meaning. Stores built by another version re-index.
pub const EXTRACTOR_VERSION: u32 = 7;

/// Files above this size are tracked as opaque blobs. Hand-written source does not get
/// this large, and parsing machine-written megabytes buys no insight.
pub const MAX_SOURCE_BYTES: usize = 1 << 20;

const MAX_NESTING: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Python,
    Go,
    Rust,
    TypeScript,
    /// TypeScript with JSX, in which `<T>x` is not a type assertion.
    Tsx,
    JavaScript,
}

impl Language {
    pub fn of_path(path: &str) -> Option<Language> {
        match path.rsplit_once('.')?.1 {
            "py" | "pyi" => Some(Language::Python),
            "go" => Some(Language::Go),
            "rs" => Some(Language::Rust),
            "ts" | "mts" | "cts" => Some(Language::TypeScript),
            "tsx" => Some(Language::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Language::JavaScript),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Language::Python => "python",
            Language::Go => "go",
            Language::Rust => "rust",
            Language::TypeScript | Language::Tsx => "typescript",
            Language::JavaScript => "javascript",
        }
    }

    /// Files of these languages import each other freely.
    pub(crate) fn is_script(self) -> bool {
        matches!(self, Language::TypeScript | Language::Tsx | Language::JavaScript)
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Language::Python => tree_sitter_python::LANGUAGE.into(),
            Language::Go => tree_sitter_go::LANGUAGE.into(),
            Language::Rust => tree_sitter_rust::LANGUAGE.into(),
            Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            // JavaScript is a subset, and JSX is as common in it.
            Language::Tsx | Language::JavaScript => tree_sitter_typescript::LANGUAGE_TSX.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefKind {
    Use,
    Call,
    Implements,
}

/// A mention of another symbol. Three shapes of `path`:
/// `a.b.c` starts from a name in scope, `self.x` from the enclosing type, and `.x` is a
/// method called on a value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ref {
    pub path: String,
    pub kind: RefKind,
    pub count: u32,
    /// What the value is that `.x` is called on, as an expression (see `value.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// TypeScript: the name of a type, which can also be that of a value.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_type: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Import {
    /// Go: the quoted path. Python: dotted, with leading dots when relative. Rust: segments
    /// joined by dots, possibly starting with `crate`, `self` or `super`. TypeScript: the quoted
    /// module, or nothing when a file exports its own `member` under another name.
    pub path: String,
    /// TypeScript: which export of the module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    /// Name it binds; `*` for a glob, empty when it binds nothing usable.
    pub binds: String,
    /// Inline module (Rust `mod x { .. }`) the import sits in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub module: String,
    /// The symbol whose body the import sits in, when it is visible only there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<u32>,
    /// The bound name was derived from a Go path, not written in the source. The package
    /// clause has the last word.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub implied: bool,
    /// TypeScript: other files can have it from here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    /// Unique within the file. Empty for the file itself.
    pub qual: String,
    pub name: String,
    /// Type a method belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(with = "kind_name")]
    pub kind: NodeKind,
    /// Index of the enclosing symbol. The file (index 0) is its own parent.
    pub parent: u32,
    /// 1-based, inclusive.
    pub start: u32,
    pub end: u32,
    pub hash: u128,
    pub tokens: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<Ref>,
    /// What a function returns or a constant holds, as an expression (see `value.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    /// What the fields of a type or the variables of a Python module hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<(String, String)>,
    /// Go methods: the types of parameters and results, by which interfaces are recognised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<u32>,
    /// TypeScript: declared in an `export`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outline {
    pub language: Language,
    /// Go package clause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// Carries a machine-generated marker near the top.
    #[serde(default)]
    pub generated: bool,
    /// The parser had to recover from a syntax error.
    #[serde(default)]
    pub recovered: bool,
    /// `symbols[0]` is the file.
    pub symbols: Vec<Symbol>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<Import>,
    /// What a compiler's index says about this very text. The only part that does not follow
    /// from the text itself: someone has to supply it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<Names>,
}

mod kind_name {
    use cgraph_core::graph::NodeKind;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(kind: &NodeKind, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(kind.name())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NodeKind, D::Error> {
        let name = String::deserialize(d)?;
        NodeKind::parse(&name).ok_or_else(|| D::Error::custom(format!("unknown kind {name}")))
    }
}

/// How much to extract. History only needs identities; the present needs references too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Identities,
    Full,
}

/// Text and syntax tree. `None` when `source` is too large, binary, or not UTF-8.
pub(crate) fn parse(language: Language, source: &[u8]) -> Option<(&str, Tree)> {
    if source.len() > MAX_SOURCE_BYTES || source.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(source).ok()?;
    let tree = PARSERS.with_borrow_mut(|parsers| {
        parsers
            .entry(language)
            .or_insert_with(|| {
                let mut p = Parser::new();
                p.set_language(&language.grammar()).expect("grammar ABI matches tree-sitter");
                p
            })
            .parse(text, None)
    })?;
    Some((text, tree))
}

/// Outline `source`. `None` when it cannot be parsed at all.
pub fn outline(language: Language, source: &[u8], detail: Detail) -> Option<Outline> {
    let (text, tree) = parse(language, source)?;
    if language.is_script() && is_minified(text) {
        return None;
    }
    let mut b = Builder {
        text,
        language,
        decls: Vec::new(),
        claimed: HashSet::new(),
        quals: HashMap::new(),
        trait_impls: Vec::new(),
    };
    let root = tree.root_node();
    b.decls.push(Decl {
        qual: String::new(),
        name: String::new(),
        owner: None,
        kind: NodeKind::File,
        parent: 0,
        node: root,
        inner: root,
        name_node: None,
        attributes: Vec::new(),
        receiver: None,
        module: String::new(),
    });
    b.container(root, 0, 0, Vec::new());
    b.settle();

    let mut imports = Vec::new();
    let mut assigned: Vec<(u32, String, String)> = Vec::new();
    let mut symbols: Vec<Symbol> =
        (0..b.decls.len()).map(|i| b.finish(i, detail, &mut imports, &mut assigned)).collect();
    for (ty, field, value) in assigned {
        let ty = &mut symbols[ty as usize];
        if matches!(ty.kind, NodeKind::Type) && !ty.fields.iter().any(|(f, _)| *f == field) {
            ty.fields.push((field, value));
        }
    }
    if detail == Detail::Full {
        for (ty, module, path) in std::mem::take(&mut b.trait_impls) {
            let at = symbols
                .iter()
                .position(|s| s.name == ty && s.owner.is_none() && s.qual == join(&module, &ty))
                .unwrap_or(0);
            let refs = &mut symbols[at].refs;
            match refs.iter_mut().find(|r| r.path == path && r.kind == RefKind::Implements) {
                Some(r) => r.count += 1,
                None => refs.push(Ref {
                    path,
                    kind: RefKind::Implements,
                    count: 1,
                    on: None,
                    is_type: false,
                }),
            }
        }
    }
    Some(Outline {
        language,
        package: go_package(root, text),
        generated: looks_generated(text),
        recovered: root.has_error(),
        symbols,
        imports,
        names: None,
    })
}

thread_local! {
    static PARSERS: RefCell<HashMap<Language, Parser>> = RefCell::new(HashMap::new());
}

pub(crate) fn looks_generated(text: &str) -> bool {
    text.lines().take(20).any(|l| {
        let l = l.trim_start();
        (l.starts_with("//") || l.starts_with('#') || l.starts_with("/*"))
            && (l.contains("@generated")
                || (l.to_ascii_lowercase().contains("generated") && l.contains("DO NOT EDIT")))
    })
}

/// Written by a bundler, for browsers.
fn is_minified(text: &str) -> bool {
    text.len() > 4096 && text.len() / (text.lines().count().max(1)) > 400
}

fn go_package(root: Node, text: &str) -> Option<String> {
    let clause = named(root).into_iter().find(|n| n.kind() == "package_clause")?;
    Some(slice(text, clause.named_child(0)?).to_string())
}

pub(crate) fn slice<'a>(text: &'a str, node: Node) -> &'a str {
    &text[node.byte_range()]
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() { name.to_string() } else { format!("{prefix}.{name}") }
}

pub(crate) fn named(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).collect()
}

/// TypeScript: one of several signatures of the function that follows.
fn is_overload(node: Node) -> bool {
    match node.kind() {
        "function_signature" => node.parent().is_none_or(|p| p.kind() != "ambient_declaration"),
        "method_signature" => node.parent().is_some_and(|p| p.kind() == "class_body"),
        "export_statement" => node.child_by_field_name("declaration").is_some_and(is_overload),
        _ => false,
    }
}

struct Decl<'t> {
    qual: String,
    name: String,
    owner: Option<String>,
    kind: NodeKind,
    parent: u32,
    node: Node<'t>,
    /// `node` without decorators.
    inner: Node<'t>,
    name_node: Option<usize>,
    /// What is written above it: decorators, Rust attributes, TypeScript overloads.
    attributes: Vec<Node<'t>>,
    /// Go receiver variable.
    receiver: Option<String>,
    module: String,
}

struct Builder<'t> {
    text: &'t str,
    language: Language,
    decls: Vec<Decl<'t>>,
    /// Nodes that belong to a nested symbol and so not to the symbol around them.
    claimed: HashSet<usize>,
    quals: HashMap<String, u32>,
    /// `(type, module, trait)` for each Rust `impl Trait for Type`.
    trait_impls: Vec<(String, String, String)>,
}

/// What a container's child contributes.
enum Found<'t> {
    Symbol {
        kind: NodeKind,
        name: Node<'t>,
        body: Option<Node<'t>>,
    },
    /// Not a symbol, but may hold some.
    Transparent,
    Nothing,
}

impl<'t> Builder<'t> {
    fn add(&mut self, mut decl: Decl<'t>) -> u32 {
        // Overloads, cfg'd twins and Go's repeatable init() share a name. Number them in
        // source order.
        let seen = self.quals.entry(decl.qual.clone()).or_insert(0);
        *seen += 1;
        if *seen > 1 {
            decl.qual = format!("{}#{}", decl.qual, seen);
        }
        self.claimed.insert(decl.node.id());
        self.claimed.extend(decl.attributes.iter().map(|a| a.id()));
        self.decls.push(decl);
        self.decls.len() as u32 - 1
    }

    fn classify(&self, node: Node<'t>) -> Found<'t> {
        let body = node.child_by_field_name("body");
        let symbol = |kind, body| match node.child_by_field_name("name") {
            Some(name) if slice(self.text, name) != "_" => Found::Symbol { kind, name, body },
            _ => Found::Nothing,
        };
        match (self.language, node.kind()) {
            (_, "ERROR") => Found::Transparent,

            (Language::Python, "function_definition") => symbol(NodeKind::Function, None),
            (Language::Python, "class_definition") => symbol(NodeKind::Type, body),
            (
                Language::Python,
                "if_statement" | "elif_clause" | "else_clause" | "try_statement" | "except_clause"
                | "finally_clause" | "with_statement" | "block",
            ) => Found::Transparent,

            (Language::Go, "function_declaration") => symbol(NodeKind::Function, None),
            (Language::Go, "method_declaration") => symbol(NodeKind::Method, None),
            (Language::Go, "type_spec") => {
                let interface =
                    node.child_by_field_name("type").is_some_and(|t| t.kind() == "interface_type");
                match interface {
                    true => symbol(NodeKind::Interface, node.child_by_field_name("type")),
                    false => symbol(NodeKind::Type, None),
                }
            }
            (Language::Go, "method_elem") => symbol(NodeKind::Function, None),
            (Language::Go, "type_alias") => symbol(NodeKind::Alias, None),
            (Language::Go, "const_spec" | "var_spec") => symbol(NodeKind::Constant, None),
            (
                Language::Go,
                "type_declaration" | "const_declaration" | "var_declaration" | "var_spec_list",
            ) => Found::Transparent,

            (Language::Rust, "function_item" | "function_signature_item") => {
                symbol(NodeKind::Function, None)
            }
            (Language::Rust, "struct_item" | "enum_item" | "union_item") => {
                symbol(NodeKind::Type, None)
            }
            (Language::Rust, "trait_item") => symbol(NodeKind::Interface, body),
            (Language::Rust, "type_item") => symbol(NodeKind::Alias, None),
            (Language::Rust, "const_item" | "static_item") => symbol(NodeKind::Constant, None),
            (Language::Rust, "macro_definition") => symbol(NodeKind::Macro, None),
            // `mod x;` is an edge to another file, not a symbol of this one.
            (Language::Rust, "mod_item") if body.is_some() => symbol(NodeKind::Module, body),
            (language, kind) if language.is_script() => self.classify_script(node, kind),
            _ => Found::Nothing,
        }
    }

    fn classify_script(&self, node: Node<'t>, kind: &str) -> Found<'t> {
        let field = |name| node.child_by_field_name(name);
        let found = |kind, name: Option<Node<'t>>, body| match name {
            Some(name) if name.kind().ends_with("identifier") => Found::Symbol { kind, name, body },
            _ => Found::Nothing,
        };
        let up = node.parent().map_or("", |p| p.kind());
        // What a name is bound to says what it is.
        let bound = |name, value: Option<Node<'t>>| match value.map(|v| (v.kind(), v)) {
            Some(("arrow_function" | "function_expression" | "generator_function", _)) => {
                found(NodeKind::Function, name, None)
            }
            Some(("class", v)) => found(NodeKind::Type, name, v.child_by_field_name("body")),
            Some(("object", v)) => found(NodeKind::Constant, name, Some(v)),
            Some(("call_expression", v)) => {
                let function =
                    v.child_by_field_name("function").map_or("", |f| slice(self.text, f));
                match function.rsplit('.').next().unwrap_or_default() {
                    "require" => Found::Nothing,
                    "memo" | "forwardRef" | "observer" => found(NodeKind::Function, name, None),
                    _ => found(NodeKind::Constant, name, None),
                }
            }
            _ => found(NodeKind::Constant, name, None),
        };
        match kind {
            "export_statement"
            | "ambient_declaration"
            | "lexical_declaration"
            | "variable_declaration"
            | "expression_statement" => Found::Transparent,
            "function_declaration" | "generator_function_declaration" => {
                found(NodeKind::Function, field("name"), None)
            }
            // Elsewhere it is one of the signatures of the function that follows.
            "function_signature" if up == "ambient_declaration" => {
                found(NodeKind::Function, field("name"), None)
            }
            "class_declaration" | "abstract_class_declaration" => {
                found(NodeKind::Type, field("name"), field("body"))
            }
            "interface_declaration" => found(NodeKind::Interface, field("name"), field("body")),
            "type_alias_declaration" => found(NodeKind::Alias, field("name"), None),
            "enum_declaration" => found(NodeKind::Type, field("name"), None),
            "internal_module" | "module" => found(NodeKind::Module, field("name"), field("body")),
            "variable_declarator" => bound(field("name"), field("value")),
            // `exports.run = function () { .. }`
            "assignment_expression" if up == "expression_statement" => {
                let Some((on, name)) = field("left").and_then(|l| member(l, l.kind())) else {
                    return Found::Nothing;
                };
                match slice(self.text, on) {
                    "exports" | "module.exports" => bound(Some(name), field("right")),
                    _ => Found::Nothing,
                }
            }
            "method_definition" | "abstract_method_signature" => {
                found(NodeKind::Function, field("name"), None)
            }
            "method_signature" if up == "interface_body" => {
                found(NodeKind::Function, field("name"), None)
            }
            "public_field_definition" | "pair" => {
                let value = field("value").map_or("", |v| v.kind());
                match value {
                    "arrow_function" | "function_expression" => {
                        found(NodeKind::Function, field("name").or(field("key")), None)
                    }
                    _ => Found::Nothing,
                }
            }
            _ => Found::Nothing,
        }
    }

    /// `attributes` are those written in front of `node`.
    fn container(
        &mut self,
        node: Node<'t>,
        parent: u32,
        depth: usize,
        mut attributes: Vec<Node<'t>>,
    ) {
        if depth > MAX_NESTING {
            return;
        }
        for child in named(node) {
            if matches!(child.kind(), "attribute_item" | "decorator") || is_overload(child) {
                attributes.push(child);
                continue;
            }
            if is_comment(child.kind()) {
                continue;
            }
            let attributes = std::mem::take(&mut attributes);
            if self.language == Language::Rust && child.kind() == "impl_item" {
                self.rust_impl(child, parent);
                continue;
            }
            // Decorators belong to what they decorate.
            let inner = if child.kind() == "decorated_definition" {
                child.child_by_field_name("definition").unwrap_or(child)
            } else {
                child
            };
            match self.classify(inner) {
                Found::Symbol { kind, name, body } => {
                    let ix = self.declare(kind, name, child, inner, attributes, parent);
                    if let Some(body) = body {
                        self.container(body, ix, depth + 1, Vec::new());
                    }
                }
                Found::Transparent => self.container(child, parent, depth + 1, attributes),
                Found::Nothing => {}
            }
        }
    }

    fn declare(
        &mut self,
        kind: NodeKind,
        name_node: Node<'t>,
        node: Node<'t>,
        inner: Node<'t>,
        attributes: Vec<Node<'t>>,
        parent: u32,
    ) -> u32 {
        let name = slice(self.text, name_node).to_string();
        let up = &self.decls[parent as usize];
        let (up_qual, up_name) = (up.qual.clone(), up.name.clone());
        // `const api = { load() { .. } }` has methods as well.
        let in_type = matches!(up.kind, NodeKind::Type | NodeKind::Interface)
            || self.language.is_script() && up.kind == NodeKind::Constant;
        let mut module = up.module.clone();
        let (mut parent, mut kind, mut receiver) = (parent, kind, None);
        let mut owner = (in_type && kind == NodeKind::Function).then_some(up_name);
        let mut qual = join(&up_qual, &name);

        if self.language == Language::Go && kind == NodeKind::Method {
            let param =
                inner.child_by_field_name("receiver").and_then(|r| named(r).into_iter().next());
            receiver = param
                .and_then(|p| p.child_by_field_name("name"))
                .map(|n| slice(self.text, n).to_string());
            if let Some(ty) =
                param.and_then(|p| p.child_by_field_name("type")).and_then(|t| self.base_type(t))
            {
                qual = format!("{ty}.{name}");
                parent = self.type_named("", &ty).unwrap_or(parent);
                owner = Some(ty);
            }
        }
        if owner.is_some() {
            kind = NodeKind::Method;
        }
        if kind == NodeKind::Module && !self.language.is_script() {
            module = qual.clone();
        }
        let name_node = Some(name_node.id());
        self.add(Decl {
            qual,
            name,
            owner,
            kind,
            parent,
            node,
            inner,
            name_node,
            attributes,
            receiver,
            module,
        })
    }

    /// Methods can be written above their type. Move them under it now that every type is
    /// known, keeping symbols after the one that contains them.
    fn settle(&mut self) {
        let mut moved = false;
        for i in 1..self.decls.len() {
            let d = &self.decls[i];
            let Some(owner) = &d.owner else { continue };
            if self.decls[d.parent as usize].name == *owner {
                continue;
            }
            let module = if self.language == Language::Rust { d.module.as_str() } else { "" };
            if let Some(ty) = self.type_named(module, owner) {
                moved |= ty as usize > i;
                self.decls[i].parent = ty;
            }
        }
        if !moved {
            return;
        }
        let mut order: Vec<usize> = Vec::with_capacity(self.decls.len());
        let mut waiting: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut placed = vec![false; self.decls.len()];
        for (i, d) in self.decls.iter().enumerate() {
            let parent = d.parent as usize;
            if i != 0 && !placed[parent] {
                waiting.entry(parent).or_default().push(i);
                continue;
            }
            let mut ready = vec![i];
            while let Some(x) = ready.pop() {
                placed[x] = true;
                order.push(x);
                ready.extend(waiting.remove(&x).into_iter().flatten().rev());
            }
        }
        let mut new_index = vec![0; order.len()];
        order.iter().enumerate().for_each(|(new, &old)| new_index[old] = new as u32);
        let mut old: Vec<Option<Decl<'t>>> = self.decls.drain(..).map(Some).collect();
        self.decls = order
            .into_iter()
            .map(|i| {
                let d = old[i].take().expect("each symbol is placed once");
                Decl { parent: new_index[d.parent as usize], ..d }
            })
            .collect();
    }

    fn type_named(&self, module: &str, ty: &str) -> Option<u32> {
        let qual = join(module, ty);
        self.decls
            .iter()
            .position(|d| {
                d.qual == qual
                    && matches!(d.kind, NodeKind::Type | NodeKind::Interface | NodeKind::Alias)
            })
            .map(|i| i as u32)
    }

    /// `impl` blocks are not symbols: their methods hang off the type.
    fn rust_impl(&mut self, node: Node<'t>, parent: u32) {
        let module = self.decls[parent as usize].module.clone();
        let Some(ty) = node.child_by_field_name("type").and_then(|t| self.base_type(t)) else {
            return;
        };
        let parent = self.type_named(&module, &ty).unwrap_or(parent);
        let of_trait = node.child_by_field_name("trait");
        if let Some(path) = of_trait.and_then(|t| chain(t, self.text)) {
            self.trait_impls.push((ty.clone(), module.clone(), path));
        }
        // The trait is part of the name, whitespace aside, so that `From<A>` and `From<B>`
        // keep separate identities no matter which comes first.
        let prefix = match of_trait {
            Some(t) => {
                let t: String = slice(self.text, t).split_whitespace().collect();
                format!("<{ty} as {t}>")
            }
            None => ty.clone(),
        };
        let Some(body) = node.child_by_field_name("body") else { return };
        let mut attributes: Vec<Node<'t>> = Vec::new();
        for child in named(body) {
            if child.kind() == "attribute_item" {
                attributes.push(child);
                continue;
            }
            if is_comment(child.kind()) {
                continue;
            }
            let attributes = std::mem::take(&mut attributes);
            let kind = match child.kind() {
                "function_item" => NodeKind::Method,
                "const_item" => NodeKind::Constant,
                _ => continue,
            };
            let Some(name_node) = child.child_by_field_name("name") else { continue };
            let name = slice(self.text, name_node).to_string();
            self.add(Decl {
                qual: join(&module, &format!("{prefix}.{name}")),
                name,
                owner: Some(ty.clone()),
                kind,
                parent,
                node: child,
                inner: child,
                name_node: Some(name_node.id()),
                attributes,
                receiver: None,
                module: module.clone(),
            });
        }
    }

    /// `&'a mut Vec<T>` -> `Vec`.
    fn base_type(&self, node: Node<'t>) -> Option<String> {
        let mut at = node;
        for _ in 0..MAX_NESTING {
            match at.kind() {
                "type_identifier" | "primitive_type" => {
                    return Some(slice(self.text, at).to_string());
                }
                "scoped_type_identifier" => at = at.child_by_field_name("name")?,
                _ => at = at.child_by_field_name("type").or_else(|| at.named_child(0))?,
            }
        }
        None
    }

    /// Whether a node says anything about its symbol that a reader would call a change.
    fn is_meaningful(&self, node: Node) -> bool {
        let kind = node.kind();
        if is_comment(kind) || node.is_extra() && kind != "ERROR" {
            return false;
        }
        match kind {
            // A bare string statement does nothing: it is a docstring. An f-string runs the
            // code inside it.
            "expression_statement" if self.language == Language::Python => {
                let inert = |c: Node| {
                    let mut cursor = c.walk();
                    c.kind() == "string"
                        && !c.named_children(&mut cursor).any(|part| part.kind() == "interpolation")
                };
                node.named_child_count() != 1 || !node.named_child(0).is_some_and(inert)
            }
            // Wrappers around declarations that are all symbols in their own right.
            "type_declaration" | "const_declaration" | "var_declaration" | "var_spec_list" => {
                self.has_unclaimed(node)
            }
            "export_statement"
            | "ambient_declaration"
            | "lexical_declaration"
            | "variable_declaration"
            | "expression_statement"
                if self.language.is_script() =>
            {
                // Which one is the default is up to the file.
                self.has_unclaimed(node) || node.child(1).is_some_and(|c| c.kind() == "default")
            }
            _ => true,
        }
    }

    fn has_unclaimed(&self, node: Node) -> bool {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .any(|c| !self.claimed.contains(&c.id()) && self.is_meaningful(c))
    }

    fn finish(
        &self,
        ix: usize,
        detail: Detail,
        imports: &mut Vec<Import>,
        assigned: &mut Vec<(u32, String, String)>,
    ) -> Symbol {
        let d = &self.decls[ix];
        let mut hasher = StructuralHasher::default();
        let mut mentions = Mentions::new(self.language, self.text, d);
        let outer_imports = imports.len();
        for &root in d.attributes.iter().chain([&d.node]) {
            walk(root, |node, field, stack| {
                let nested = node.id() != root.id() && self.claimed.contains(&node.id());
                if nested || !hasher.enter(node, self, d.name_node) {
                    return false;
                }
                if detail == Detail::Full {
                    mentions.visit(node, field, stack, imports);
                }
                true
            });
        }
        if !matches!(d.kind, NodeKind::File | NodeKind::Module) {
            imports[outer_imports..].iter_mut().for_each(|i| i.local = Some(ix as u32));
        }
        let (hash, tokens) = hasher.finish();
        let (mut of, mut fields, mut signature) = (None, Vec::new(), None);
        if detail == Detail::Full {
            of = mentions.outcome();
            fields = mentions.fields();
            signature = (self.language == Language::Go && d.kind == NodeKind::Method)
                .then(|| go_signature(d.inner, self.text));
            assigned.extend(mentions.assigned().into_iter().map(|(f, v)| (d.parent, f, v)));
        }
        Symbol {
            qual: d.qual.clone(),
            name: d.name.clone(),
            owner: d.owner.clone(),
            kind: d.kind,
            parent: d.parent,
            // With what decorates it.
            start: d.attributes.first().unwrap_or(&d.node).start_position().row as u32 + 1,
            // A trailing newline puts the end at column 0 of the next line.
            end: {
                let end = d.node.end_position();
                (end.row as u32 + u32::from(end.column > 0))
                    .max(d.node.start_position().row as u32 + 1)
            },
            hash,
            tokens,
            refs: mentions.finish(),
            of,
            fields,
            signature,
            exported: self.language.is_script() && d.parent == 0 && is_exported(d.node),
        }
    }
}

/// `export const run = ..` is a statement around a declaration around `run = ..`.
fn is_exported(node: Node) -> bool {
    let up = std::iter::successors(Some(node), |n| n.parent());
    up.take(3).any(|n| n.kind() == "export_statement")
}

type Stack<'t> = Vec<(&'t str, Option<&'t str>, Node<'t>)>;

/// Depth-first walk that uses no call stack, so deeply nested input cannot overflow it.
/// `enter` returns whether to descend and sees the kind and field of every ancestor.
fn walk<'t>(root: Node<'t>, mut enter: impl FnMut(Node<'t>, Option<&'t str>, &Stack<'t>) -> bool) {
    let mut stack: Stack<'t> = Vec::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        let field = if stack.is_empty() { None } else { cursor.field_name() };
        if enter(node, field, &stack) && cursor.goto_first_child() {
            stack.push((node.kind(), field, node));
            continue;
        }
        loop {
            if stack.is_empty() {
                return;
            }
            if cursor.goto_next_sibling() {
                break;
            }
            cursor.goto_parent();
            stack.pop();
        }
    }
}

pub(crate) fn is_comment(kind: &str) -> bool {
    matches!(kind, "comment" | "line_comment" | "block_comment")
}

/// Text in which every character counts, spaces included. Grammars give the escapes in it nodes
/// of their own but not what is between them, so it is only ever read as a whole.
fn is_literal_text(kind: &str) -> bool {
    matches!(
        kind,
        "string_content"
            | "string_literal"
            | "raw_string_literal"
            | "interpreted_string_literal"
            | "char_literal"
            | "rune_literal"
            | "string_fragment"
    )
}

/// Hashes a pre-order serialisation in which every node states its kind and child count,
/// so distinct trees cannot serialise alike.
#[derive(Default)]
struct StructuralHasher {
    hasher: blake3::Hasher,
    tokens: u32,
}

impl StructuralHasher {
    /// Returns false for nodes that carry no meaning.
    fn enter(&mut self, node: Node, scope: &Builder, name_node: Option<usize>) -> bool {
        if !scope.is_meaningful(node) {
            return false;
        }
        let kind = node.kind();
        let literal = is_literal_text(kind);
        if node.child_count() > 0 && !literal {
            // Depth is implied by byte ranges the hash cannot see, so record the extent in
            // meaningful named children instead.
            let mut cursor = node.walk();
            let meaningful = node
                .named_children(&mut cursor)
                .filter(|c| !scope.claimed.contains(&c.id()) && scope.is_meaningful(*c))
                .count() as u32;
            self.hasher.update(b"\x01").update(kind.as_bytes()).update(&meaningful.to_le_bytes());
            return true;
        }
        let token = slice(scope.text, node);
        if !literal && token.trim().is_empty() {
            return false;
        }
        // Formatters add and remove trailing commas; Go's grammar exposes optional semicolons.
        if token == ";" && !node.is_named()
            || token == ","
                && node.next_sibling().is_none_or(|n| matches!(n.kind(), ")" | "]" | "}" | ">"))
        {
            return false;
        }
        let script = scope.language.is_script();
        // Formatters choose the quotes.
        if script && matches!(token, "'" | "\"") && !node.is_named() {
            return false;
        }
        let unwrapped;
        let token = match () {
            _ if Some(node.id()) == name_node => "\x02self",
            // Where the lines break in the text of an element is up to the formatter, too.
            _ if kind == "jsx_text" => {
                unwrapped = token.split_whitespace().collect::<Vec<_>>().join(" ");
                &unwrapped
            }
            _ => token,
        };
        self.hasher.update(b"\x03").update(&(token.len() as u32).to_le_bytes());
        self.hasher.update(token.as_bytes());
        self.tokens += 1;
        !literal
    }

    fn finish(self) -> (u128, u32) {
        let mut out = [0; 16];
        self.hasher.finalize_xof().fill(&mut out);
        (u128::from_le_bytes(out), self.tokens)
    }
}

/// `a::b::c`, `a.b.c` as a dotted path, or `None` when the base is not a plain name.
pub(crate) fn chain(node: Node, text: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    let mut at = node;
    loop {
        let (base, last) = match at.kind() {
            "identifier" | "type_identifier" | "package_identifier" | "self" | "super"
            | "crate" => {
                parts.push(slice(text, at));
                break;
            }
            "this" => {
                parts.push("self");
                break;
            }
            // `a!.b`
            "non_null_expression" => {
                at = at.named_child(0)?;
                continue;
            }
            "member_expression" | "nested_identifier" => {
                (at.child_by_field_name("object"), "property")
            }
            "nested_type_identifier" => (at.child_by_field_name("module"), "name"),
            "attribute" => (at.child_by_field_name("object"), "attribute"),
            "selector_expression" => (at.child_by_field_name("operand"), "field"),
            "field_expression" => (at.child_by_field_name("value"), "field"),
            "qualified_type" => (at.child_by_field_name("package"), "name"),
            "scoped_identifier" | "scoped_type_identifier" => {
                match at.child_by_field_name("path") {
                    Some(p) => (Some(p), "name"),
                    // `::name`
                    None => {
                        parts.push(slice(text, at.child_by_field_name("name")?));
                        break;
                    }
                }
            }
            "generic_type" => {
                at = at
                    .child_by_field_name("type")
                    .or_else(|| at.child_by_field_name("name"))
                    .or_else(|| at.named_child(0))?;
                continue;
            }
            "generic_function" => {
                at = at.child_by_field_name("function")?;
                continue;
            }
            _ => return None,
        };
        parts.push(slice(text, at.child_by_field_name(last)?));
        at = base?;
    }
    parts.reverse();
    Some(parts.join("."))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Space {
    /// Local variables come first.
    Value,
    /// The name of a type, which only type parameters and local types shadow.
    Type,
    /// Written with `::`, which no local can shadow.
    Scoped,
}

struct Mention {
    path: String,
    kind: RefKind,
    space: Space,
    /// What a method is called on, when it is not just a path.
    on: Option<Raw>,
    at: usize,
}

/// One meaning of a local name.
struct Local {
    seen: Range<usize>,
    what: Option<Raw>,
    /// Set to nothing here, and to something elsewhere.
    empty: bool,
}

/// Collects references and the local bindings that shadow them.
struct Mentions<'a, 't> {
    language: Language,
    text: &'t str,
    decl: &'a Decl<'t>,
    found: Vec<Mention>,
    /// Where each name means something local, as byte ranges.
    locals: HashMap<&'t str, Vec<Range<usize>>>,
    /// The same names with what they hold.
    held: HashMap<&'t str, Vec<Local>>,
    /// Type parameters and local types, with what a parameter is bounded by.
    types: HashMap<&'t str, Option<Raw>>,
    /// Results of `return`, for functions that do not state their type.
    returned: Vec<Option<Raw>>,
    /// `self.x = value`
    assigned: Vec<(&'t str, Option<Raw>)>,
    /// Where an attribute for the compiler ends, such as `#[cfg(unix)]`. It names no code.
    directive: usize,
}

const CHAINS: [&str; 9] = [
    "attribute",
    "selector_expression",
    "field_expression",
    "qualified_type",
    "scoped_identifier",
    "scoped_type_identifier",
    "member_expression",
    "nested_type_identifier",
    "nested_identifier",
];

/// Attributes that speak to the compiler alone.
const DIRECTIVES: [&str; 14] = [
    "allow",
    "cfg",
    "cfg_attr",
    "deny",
    "deprecated",
    "doc",
    "expect",
    "feature",
    "forbid",
    "inline",
    "must_use",
    "repr",
    "target_feature",
    "warn",
];

/// Links a decision to its last steps, so it should not take forever on machine-written code.
const MAX_MEANINGS: usize = 64;

impl<'a, 't> Mentions<'a, 't> {
    fn new(language: Language, text: &'t str, decl: &'a Decl<'t>) -> Self {
        Mentions {
            language,
            text,
            decl,
            found: Vec::new(),
            locals: HashMap::new(),
            held: HashMap::new(),
            types: HashMap::new(),
            returned: Vec::new(),
            assigned: Vec::new(),
            directive: 0,
        }
    }

    fn reader(&self) -> Reader<'t> {
        Reader { language: self.language, text: self.text }
    }

    fn push(&mut self, path: String, kind: RefKind, at: usize) {
        self.found.push(Mention { path, kind, space: Space::Value, on: None, at });
    }

    fn push_scoped(&mut self, path: String, kind: RefKind, at: usize) {
        self.found.push(Mention { path, kind, space: Space::Scoped, on: None, at });
    }

    fn visit(
        &mut self,
        node: Node<'t>,
        field: Option<&'t str>,
        stack: &Stack<'t>,
        imports: &mut Vec<Import>,
    ) {
        let kind = node.kind();
        if self.language == Language::Rust {
            if node.start_byte() < self.directive {
                return;
            }
            if kind == "attribute"
                && let Some(name) = node.named_child(0)
                && DIRECTIVES.contains(&slice(self.text, name))
            {
                self.directive = node.end_byte();
                return;
            }
        }
        let script = self.language.is_script();
        let (up, up_field) = stack.last().map_or(("", None), |&(kind, field, _)| (kind, field));
        if matches!(
            kind,
            "import_statement" | "import_from_statement" | "import_spec" | "use_declaration"
        ) {
            match script {
                true => script_import(node, self.text, imports),
                false => {
                    collect_import(self.language, node, self.text, &self.decl.module, imports);
                }
            }
            return;
        }
        if script && kind == "export_statement" {
            script_import(node, self.text, imports);
        }
        if script && kind == "call_expression" {
            let function = node.child_by_field_name("function");
            if function.is_some_and(|f| matches!(slice(self.text, f), "require" | "import")) {
                script_require(node, stack, self.text, imports);
            }
        }
        // Everything below an import was handled there; everything below a chain was
        // recorded when the chain was entered.
        if stack.iter().rev().take(8).any(|(k, ..)| {
            matches!(
                *k,
                "import_statement"
                    | "import_from_statement"
                    | "import_spec"
                    | "use_declaration"
                    | "export_clause"
                    | "namespace_export"
                    | "jsx_closing_element"
            )
        }) {
            return;
        }
        self.note(node, kind, stack);
        if kind == "token_tree" {
            self.token_tree(node);
            return;
        }
        let callee = matches!(
            (up, field),
            ("call" | "call_expression", Some("function"))
                | ("generic_function", Some("function"))
                | ("macro_invocation", Some("macro"))
                | ("new_expression", Some("constructor"))
                | ("jsx_opening_element" | "jsx_self_closing_element", Some("name"))
        );
        let ref_kind = if callee {
            RefKind::Call
        } else if self.decl.kind == NodeKind::Type
            && (up == "argument_list" && up_field == Some("superclasses"))
            || up == "trait_bounds" && up_field == Some("bounds") && stack.len() == 2
            || matches!(up, "extends_clause" | "implements_clause" | "extends_type_clause")
            || matches!((up, field), ("generic_type", Some("name")))
                && stack.iter().rev().nth(1).is_some_and(|(k, ..)| {
                    matches!(*k, "implements_clause" | "extends_type_clause")
                })
        {
            RefKind::Implements
        } else {
            RefKind::Use
        };

        if CHAINS.contains(&kind) {
            // Inside a longer plain chain: already part of it.
            if CHAINS.contains(&up)
                && field.is_some_and(|f| {
                    matches!(f, "object" | "operand" | "value" | "path" | "module")
                })
                && self.outer_chain_is_plain(node)
            {
                return;
            }
            let at = node.start_byte();
            match chain(node, self.text) {
                Some(path) if kind.starts_with("scoped_") => self.push_scoped(path, ref_kind, at),
                Some(path) if matches!(kind, "qualified_type" | "nested_type_identifier") => {
                    let space = Space::Type;
                    self.found.push(Mention { path, kind: ref_kind, space, on: None, at });
                }
                // A field can have the name of a method. Reading it is not a mention of the method.
                Some(path) if kind == "field_expression" && !callee => {
                    let base = path.rsplit_once('.').map_or("", |(base, _)| base);
                    self.push(base.to_string(), ref_kind, at);
                }
                Some(path) => self.push(path, ref_kind, at),
                None if callee => {
                    if let Some((on, last)) = member(node, kind) {
                        self.found.push(Mention {
                            path: format!(".{}", slice(self.text, last)),
                            kind: RefKind::Call,
                            space: Space::Value,
                            on: self.reader().of(on),
                            at,
                        });
                    }
                }
                None => {}
            }
            return;
        }
        if !matches!(
            kind,
            "identifier"
                | "type_identifier"
                | "shorthand_field_identifier"
                | "shorthand_property_identifier"
                | "shorthand_property_identifier_pattern"
        ) || Some(node.id()) == self.decl.name_node
        {
            return;
        }
        // A chain's own identifiers. When the base is complex, the base is visited in its
        // own right and the member name was recorded above.
        if CHAINS.contains(&up) || up == "token_tree" {
            return;
        }
        let name = slice(self.text, node);
        // `<div>` is not a name in scope.
        if up.starts_with("jsx_") && name.starts_with(|c: char| c.is_ascii_lowercase()) {
            return;
        }
        match self.binding(up, up_field, field, stack, name) {
            Role::Binds => {
                let scope = self.scope(stack);
                let what = self.given(node, stack);
                let empty = self.starts_empty(stack);
                let held = self.held.entry(name).or_default();
                for seen in scope.iter().filter(|r| !r.is_empty()) {
                    held.push(Local { seen: seen.clone(), what: what.clone(), empty });
                }
                self.locals.entry(name).or_default().extend(scope);
            }
            Role::BindsType => {
                let bound = ["constraint", "bounds", "type"]
                    .iter()
                    .find_map(|f| stack.last()?.2.child_by_field_name(f))
                    .filter(|_| up.contains("type_parameter"));
                let bound = bound.and_then(|b| match b.kind() {
                    "constraint" | "trait_bounds" | "type_constraint" => b.named_child(0),
                    _ => Some(b),
                });
                let bound = bound.and_then(|b| self.reader().of_type(b));
                self.types.insert(name, bound);
            }
            Role::Label => {}
            Role::Mention => {
                let space = if kind == "type_identifier" { Space::Type } else { Space::Value };
                let (path, at) = (name.to_string(), node.start_byte());
                self.found.push(Mention { path, kind: ref_kind, space, on: None, at });
            }
        }
    }

    /// Plain chains are recorded from their outermost node, so inner ones must be skipped.
    /// If this node is plain then so is the one around it: a chain is plain when its base is.
    fn outer_chain_is_plain(&self, node: Node) -> bool {
        chain(node, self.text).is_some()
    }

    fn binding(
        &self,
        up: &str,
        up_field: Option<&str>,
        field: Option<&str>,
        stack: &Stack,
        name: &str,
    ) -> Role {
        match self.language {
            Language::Python => match (up, field) {
                ("keyword_argument", Some("name")) => Role::Label,
                (
                    "parameters"
                    | "lambda_parameters"
                    | "typed_parameter"
                    | "list_splat_pattern"
                    | "dictionary_splat_pattern"
                    | "pattern_list"
                    | "tuple_pattern"
                    | "as_pattern_target",
                    _,
                )
                | (
                    "default_parameter" | "typed_default_parameter" | "named_expression",
                    Some("name"),
                )
                | ("assignment" | "for_statement" | "for_in_clause", Some("left")) => Role::Binds,
                _ => Role::Mention,
            },
            Language::Go => match (up, field) {
                (
                    "parameter_declaration"
                    | "variadic_parameter_declaration"
                    | "var_spec"
                    | "const_spec",
                    Some("name"),
                ) => Role::Binds,
                ("type_parameter_declaration" | "type_spec" | "type_alias", Some("name")) => {
                    Role::BindsType
                }
                ("expression_list", _) if up_field == Some("left") => {
                    let declares = stack.iter().rev().nth(1).is_some_and(|(k, ..)| {
                        matches!(*k, "short_var_declaration" | "range_clause" | "receive_statement")
                    });
                    if declares { Role::Binds } else { Role::Mention }
                }
                ("literal_element", _) if up_field == Some("key") => {
                    // The keys of a map or a list are values. Those of a struct are fields, and
                    // what has only a name is most likely a struct.
                    let list = stack.iter().rev().nth(3).and_then(|(.., whole)| {
                        Some(whole.child_by_field_name("type")?.kind().to_string())
                    });
                    match list.as_deref() {
                        Some("map_type" | "slice_type" | "array_type") => Role::Mention,
                        _ => Role::Label,
                    }
                }
                _ => Role::Mention,
            },
            Language::Rust => {
                if field == Some("type") {
                    return Role::Mention;
                }
                match (up, field) {
                    ("const_parameter" | "function_item", Some("name")) => return Role::Binds,
                    ("type_parameter" | "struct_item" | "enum_item", Some("name")) => {
                        return Role::BindsType;
                    }
                    _ => {}
                }
                let in_pattern = stack
                    .iter()
                    .rev()
                    .take_while(|(k, ..)| !k.ends_with("expression") && *k != "block")
                    .any(|(k, f, _)| {
                        *f == Some("pattern")
                            || matches!(*k, "match_pattern" | "closure_parameters")
                    })
                    || field == Some("pattern")
                    || up == "closure_parameters";
                // `None`, `MAX`: a capitalised name in a pattern is a constant or variant.
                if in_pattern && !name.starts_with(char::is_uppercase) {
                    Role::Binds
                } else {
                    Role::Mention
                }
            }
            Language::TypeScript | Language::Tsx | Language::JavaScript => match (up, field) {
                (
                    "type_parameter"
                    | "mapped_type_clause"
                    | "interface_declaration"
                    | "type_alias_declaration",
                    Some("name"),
                )
                | ("infer_type", _) => Role::BindsType,
                _ if name_binds(up, field) => Role::Binds,
                // What the pattern takes apart, as opposed to what it makes of it.
                _ if stack.last().is_none() => Role::Mention,
                ("object_pattern", _) => Role::Binds,
                ("for_in_statement", Some("left")) => {
                    let declares = stack.last().expect("has a parent").2;
                    match declares.child_by_field_name("kind") {
                        Some(_) => Role::Binds,
                        None => Role::Mention,
                    }
                }
                (
                    "index_signature" | "tuple_parameter" | "optional_tuple_parameter",
                    Some("name"),
                ) => Role::Label,
                _ => Role::Mention,
            },
        }
    }

    /// Where the name bound under `stack` can be seen, in one or two pieces.
    fn scope(&self, stack: &Stack) -> [Range<usize>; 2] {
        if self.language.is_script() {
            return [self.script_scope(stack), 0..0];
        }
        if self.language != Language::Python {
            return [self.block_scope(stack), 0..0];
        }
        // Locals belong to the whole function, save for those of the expressions that have a
        // scope of their own.
        let mut around = stack.iter().rev().skip_while(|(kind, ..)| {
            !matches!(
                *kind,
                "lambda_parameters"
                    | "for_in_clause"
                    | "parameters"
                    | "assignment"
                    | "for_statement"
                    | "named_expression"
                    | "as_pattern_target"
            )
        });
        let part = |node: Node, field| node.child_by_field_name(field).map(|n| n.byte_range());
        match (around.next(), around.next()) {
            // Defaults are worked out outside.
            (Some(("lambda_parameters", ..)), Some((_, _, lambda))) => {
                [part(*lambda, "body").unwrap_or(lambda.byte_range()), 0..0]
            }
            (Some(("for_in_clause", ..)), Some((_, _, whole))) => {
                // So is the first thing to go through.
                let first = named(*whole).into_iter().find(|n| n.kind() == "for_in_clause");
                let through = first.and_then(|n| part(n, "right")).unwrap_or(0..0);
                [whole.start_byte()..through.start, through.end..whole.end_byte()]
            }
            _ => [0..usize::MAX, 0..0],
        }
    }

    /// JavaScript: a name means the same in all of the block that declares it.
    fn script_scope(&self, stack: &Stack) -> Range<usize> {
        const BLOCKS: [&str; 6] = [
            "statement_block",
            "for_statement",
            "switch_body",
            "class_static_block",
            "for_in_statement",
            "program",
        ];
        let mut around = stack.iter().rev().map(|&(kind, _, node)| (kind, node));
        while let Some((kind, node)) = around.next() {
            match kind {
                "for_in_statement"
                | "catch_clause"
                | "arrow_function"
                | "function_expression"
                | "class"
                | "generator_function" => return node.byte_range(),
                "formal_parameters" => {
                    return around.next().map_or(0..usize::MAX, |(_, n)| n.byte_range());
                }
                "variable_declarator"
                | "function_declaration"
                | "class_declaration"
                | "generator_function_declaration"
                | "enum_declaration" => {
                    return around
                        .find(|(kind, _)| BLOCKS.contains(kind))
                        .filter(|(kind, _)| *kind != "program")
                        .map_or(0..usize::MAX, |(_, n)| n.byte_range());
                }
                _ => {}
            }
        }
        0..usize::MAX
    }

    /// What the name being bound at `node` holds.
    fn given(&self, node: Node<'t>, stack: &Stack<'t>) -> Option<Raw> {
        let reader = self.reader();
        let mut below = node;
        let mut steps = String::new();
        if node.kind() == "shorthand_property_identifier_pattern" {
            steps = format!("/{}", slice(self.text, node));
        }
        let then = |raw: Option<Raw>, step: &str| {
            raw.map(|mut r| {
                r.steps.push_str(step);
                r
            })
        };
        for (i, &(kind, _, at)) in stack.iter().enumerate().rev() {
            let field = |name| at.child_by_field_name(name);
            let place = || named(at).iter().position(|c| c.id() == below.id());
            match kind {
                // Patterns that let through what they match.
                "mut_pattern"
                | "ref_pattern"
                | "reference_pattern"
                | "match_pattern"
                | "object_pattern"
                | "object_assignment_pattern"
                | "assignment_pattern"
                | "expression_list" => {
                    if kind == "expression_list" {
                        let (up, _, whole) = *stack.get(i.checked_sub(1)?)?;
                        let right = whole.child_by_field_name("right")?;
                        let values = if right.kind() == "expression_list" {
                            named(right)
                        } else {
                            vec![right]
                        };
                        let names = named(at).len();
                        return match (up, place()?) {
                            ("range_clause", 1) => then(reader.of(right), "[]"),
                            ("range_clause", _) => None,
                            (_, i) if values.len() == names => reader.of(values[i]),
                            (_, 0) => reader.of(values[0]),
                            _ => None,
                        };
                    }
                }
                "tuple_struct_pattern" => {
                    let ty = field("type").map_or("", |t| slice(self.text, t));
                    if !matches!(ty, "Some" | "Ok") {
                        return None;
                    }
                }
                "pair_pattern" => {
                    steps = format!("/{}{steps}", slice(self.text, field("key")?));
                }
                "parameter_declaration" | "typed_default_parameter" | "parameter" => {
                    return reader.of_type(field("type")?);
                }
                "variadic_parameter_declaration" => {
                    return match reader.of_type(field("type")?)? {
                        Raw { base: Base::Type(t), steps, at } => {
                            Some(Raw { base: Base::Type(format!("[]{t}")), steps, at })
                        }
                        other => Some(other),
                    };
                }
                "typed_parameter" => {
                    // `*args: T` is a tuple of them.
                    let splat = below.kind() != "identifier";
                    return reader.of_type(field("type")?).filter(|_| !splat);
                }
                "var_spec" | "const_spec" => {
                    if let Some(ty) = field("type") {
                        return reader.of_type(ty);
                    }
                    let values = field("value").map(named)?;
                    let i = place()?;
                    return if values.len() > i { reader.of(values[i]) } else { None };
                }
                "let_declaration"
                | "required_parameter"
                | "optional_parameter"
                | "variable_declarator" => return then(reader.declared(at), &steps),
                "assignment" | "named_expression" if below.id() == node.id() => {
                    return reader.declared(at);
                }
                "let_condition" => return reader.of(field("value")?),
                "match_arm" => {
                    let whole = stack[..i].iter().rev().find(|(k, ..)| *k == "match_expression")?.2;
                    return reader.of(whole.child_by_field_name("value")?);
                }
                "for_expression" => return then(reader.of(field("value")?), "[]"),
                "for_statement" | "for_in_clause" if below.id() == node.id() => {
                    return then(reader.of(field("right")?), "[]");
                }
                "for_in_statement" => {
                    let of = field("operator").is_some_and(|o| o.kind() == "of");
                    return then(reader.of(field("right")?), &format!("[]{steps}")).filter(|_| of);
                }
                // `with connect() as c`, where most things return themselves.
                "as_pattern_target" => {}
                "as_pattern" => {
                    let what = at.named_child(0)?;
                    let caught = stack[..i].last().is_some_and(|(k, ..)| *k == "except_clause");
                    return if caught { reader.of_type(what) } else { reader.of(what) };
                }
                _ => return None,
            }
            below = at;
        }
        None
    }

    /// `x = None`
    fn starts_empty(&self, stack: &Stack<'t>) -> bool {
        stack.last().is_some_and(|&(kind, _, node)| {
            kind == "assignment"
                && node.child_by_field_name("type").is_none()
                && node.child_by_field_name("right").is_some_and(|v| self.reader().is_nothing(v))
        })
    }

    /// What the function returns, and what it puts into the fields of its object.
    fn note(&mut self, node: Node<'t>, kind: &str, stack: &Stack<'t>) {
        let field = |name| node.child_by_field_name(name);
        match kind {
            "return_statement" if self.returned.len() < 16 => {
                let nested = stack.iter().skip(1).any(|(k, _, n)| {
                    matches!(
                        *k,
                        "function_definition"
                            | "lambda"
                            | "function_declaration"
                            | "method_definition"
                            | "arrow_function"
                            | "function_expression"
                    ) && Some(n.id())
                        != self.decl.inner.child_by_field_name("value").map(|v| v.id())
                        && n.id() != self.decl.inner.id()
                });
                if let (false, Some(value)) = (nested, node.named_child(0))
                    && !self.reader().is_nothing(value)
                {
                    self.returned.push(self.reader().of(value));
                }
            }
            "assignment" | "assignment_expression" if self.decl.owner.is_some() => {
                let Some(left) = field("left") else { return };
                let Some((on, name)) = member(left, left.kind()) else { return };
                if !matches!(slice(self.text, on), "self" | "this") {
                    return;
                }
                let value = self.reader().declared(node);
                let empty =
                    value.is_none() && field("right").is_some_and(|v| self.reader().is_nothing(v));
                if !empty {
                    self.assigned.push((slice(self.text, name), value));
                }
            }
            _ => {}
        }
    }

    /// Rust and Go: a name means what it did before until its declaration ends.
    fn block_scope(&self, stack: &Stack) -> Range<usize> {
        const EVERYWHERE: Range<usize> = 0..usize::MAX;
        let outward = || stack.iter().rev().map(|&(kind, _, node)| (kind, node));
        let part = |node: Node, field| node.child_by_field_name(field).unwrap_or(node).byte_range();
        match self.language {
            Language::Go => {
                let declared = outward().find(|(kind, _)| {
                    matches!(
                        *kind,
                        "short_var_declaration"
                            | "range_clause"
                            | "receive_statement"
                            | "var_spec"
                            | "const_spec"
                            | "parameter_declaration"
                            | "variadic_parameter_declaration"
                    )
                });
                let Some((kind, declared)) = declared else { return EVERYWHERE };
                if kind.ends_with("parameter_declaration") {
                    return outward()
                        .find(|(kind, _)| {
                            matches!(
                                *kind,
                                "func_literal" | "function_type" | "method_elem" | "method_spec"
                            )
                        })
                        .map_or(EVERYWHERE, |(_, n)| n.byte_range());
                }
                outward()
                    .skip_while(|(_, n)| n.id() != declared.id())
                    .find(|(kind, _)| {
                        matches!(
                            *kind,
                            "block"
                                | "if_statement"
                                | "for_statement"
                                | "expression_switch_statement"
                                | "type_switch_statement"
                                | "expression_case"
                                | "default_case"
                                | "type_case"
                                | "communication_case"
                        )
                    })
                    .map_or(EVERYWHERE, |(_, n)| declared.end_byte()..n.end_byte())
            }
            Language::Rust => {
                let mut around = outward();
                while let Some((kind, node)) = around.next() {
                    match kind {
                        "let_declaration" => {
                            let end = around.next().map_or(usize::MAX, |(_, n)| n.end_byte());
                            return node.end_byte()..end;
                        }
                        "let_condition" => {
                            let end = around.find_map(|(kind, n)| match kind {
                                // Not in the `else`.
                                "if_expression" => Some(part(n, "consequence").end),
                                "while_expression" | "match_arm" => Some(n.end_byte()),
                                _ => None,
                            });
                            return node.end_byte()..end.unwrap_or(usize::MAX);
                        }
                        "for_expression" => return part(node, "body"),
                        // Named here, and known in all of the block around it.
                        "function_item" if stack.last().is_some_and(|s| s.2 == node) => {
                            return around.next().map_or(EVERYWHERE, |(_, n)| n.byte_range());
                        }
                        "match_arm" | "closure_expression" | "function_type" | "function_item" => {
                            return node.byte_range();
                        }
                        _ => {}
                    }
                }
                EVERYWHERE
            }
            _ => EVERYWHERE,
        }
    }

    /// Macro arguments are flat tokens, so paths have to be reassembled from them.
    fn token_tree(&mut self, node: Node<'t>) {
        let text = self.text;
        let mut cursor = node.walk();
        let mut path: Vec<&str> = Vec::new();
        let (mut linked, mut dotted) = (false, false);
        let mut at = node.start_byte();
        let mut flush = |path: &mut Vec<&'t str>, dotted: &mut bool, called: bool, at: usize| {
            if let Some(last) = path.last() {
                let kind = if called { RefKind::Call } else { RefKind::Use };
                let method_on_value = *dotted && !(path.len() == 2 && path[0] == "self");
                if path.len() > 1 && !*dotted {
                    self.push_scoped(path.join("."), kind, at);
                } else if !method_on_value {
                    self.push(path.join("."), kind, at);
                } else if called {
                    self.push(format!(".{last}"), kind, at);
                }
            }
            path.clear();
            *dotted = false;
        };
        for child in node.children(&mut cursor) {
            match child.kind() {
                "identifier" | "self" | "super" | "crate" | "type_identifier" => {
                    if !linked {
                        flush(&mut path, &mut dotted, false, at);
                        at = child.start_byte();
                    }
                    path.push(slice(text, child));
                    linked = false;
                }
                "::" => linked = true,
                "." => (linked, dotted) = (true, true),
                "token_tree" => {
                    let called = slice(text, child).starts_with('(');
                    flush(&mut path, &mut dotted, called, at);
                    linked = false;
                }
                "!" => {}
                _ => {
                    flush(&mut path, &mut dotted, false, at);
                    linked = false;
                }
            }
        }
        flush(&mut path, &mut dotted, false, at);
    }

    /// Whether `name` is a local variable at `at`.
    fn is_local(&self, name: &str, at: usize) -> bool {
        self.locals.get(name).is_some_and(|ranges| {
            let after = ranges.partition_point(|r| r.start <= at);
            after > 0 && at < ranges[after - 1].end
        })
    }

    /// Call before asking anything about locals.
    fn sort(&mut self) {
        for ranges in self.locals.values_mut() {
            ranges.sort_unstable_by_key(|r| r.start);
            // Joined where they overlap, so that looking one up stays cheap.
            ranges.dedup_by(|next, last| {
                let overlaps = next.start <= last.end;
                if overlaps {
                    last.end = last.end.max(next.end);
                }
                overlaps
            });
        }
        self.held.values_mut().for_each(|held| held.sort_by_key(|l| l.seen.start));
    }

    /// What a local holds. Python has one variable per function and not per assignment, so all
    /// assignments have to agree.
    fn local(&self, name: &str, at: usize, depth: usize) -> Option<String> {
        let held = self.held.get(name)?;
        let after = held.partition_point(|l| l.seen.start <= at);
        let mut meanings =
            held[..after].iter().rev().take(MAX_MEANINGS).filter(|l| at < l.seen.end);
        let first = meanings.next()?;
        let same: Vec<&Local> = std::iter::once(first)
            .chain(meanings.take_while(|l| l.seen == first.seen))
            .filter(|l| !l.empty)
            .collect();
        let what = self.settle(same.first()?.what.as_ref()?, depth + 1)?;
        let agrees = |l: &&Local| {
            l.what.as_ref().and_then(|w| self.settle(w, depth + 1)).as_ref() == Some(&what)
        };
        same[1..].iter().all(agrees).then_some(what)
    }

    /// An expression in terms of names from outside this function.
    fn settle(&self, raw: &Raw, depth: usize) -> Option<String> {
        if depth > 8 {
            return None;
        }
        let steps = &raw.steps;
        let out = match &raw.base {
            Base::Builtin => "!".to_string(),
            Base::Type(path) => {
                let name = path.trim_start_matches("[]");
                let head = name.split('.').next().unwrap_or(name);
                match self.types.get(head) {
                    // A list of `T`, for some `T`.
                    Some(_) if name.len() != path.len() => return None,
                    Some(bound) => format!("{}{steps}", self.settle(bound.as_ref()?, depth + 1)?),
                    None if matches!(name, "Self" | "self" | "this") => {
                        format!(":{}self{steps}", &path[..path.len() - name.len()])
                    }
                    None => format!(":{path}{steps}"),
                }
            }
            Base::Name(path) => {
                let (head, rest) = path.split_once('.').unwrap_or((path, ""));
                let fields: String =
                    rest.split('.').filter(|p| !p.is_empty()).map(|p| format!("/{p}")).collect();
                let own = Some(head) == self.decl.receiver.as_deref()
                    || matches!(head, "self" | "Self" | "cls") && self.decl.owner.is_some();
                if own {
                    format!("=self{fields}{steps}")
                } else if self.is_local(head, raw.at) {
                    format!("{}{fields}{steps}", self.local(head, raw.at, depth)?)
                } else {
                    format!("={path}{steps}")
                }
            }
        };
        (out.len() <= MAX_EXPRESSION).then_some(out)
    }

    /// What the symbol stands for: the result of a function, or the value of a constant.
    fn outcome(&mut self) -> Option<String> {
        self.sort();
        let node = self.decl.inner;
        let reader = self.reader();
        let stated =
            |n: Node<'t>| ["result", "return_type"].iter().find_map(|f| n.child_by_field_name(f));
        match self.decl.kind {
            NodeKind::Function | NodeKind::Method => {
                let value = node.child_by_field_name("value").or(node.child_by_field_name("right"));
                if let Some(ty) = stated(node).or_else(|| stated(value?)) {
                    return self.settle(&reader.of_type(ty)?, 0);
                }
                // `() => new Store()`
                if let Some(body) = value.and_then(|v| v.child_by_field_name("body"))
                    && body.kind() != "statement_block"
                {
                    return self.settle(&reader.of(body)?, 0);
                }
                let first = self.settle(self.returned.first()?.as_ref()?, 0)?;
                let agrees = |r: &Option<Raw>| {
                    r.as_ref().and_then(|r| self.settle(r, 0)).as_ref() == Some(&first)
                };
                self.returned.iter().all(agrees).then_some(first)
            }
            NodeKind::Constant => {
                let raw = match node.kind() {
                    "var_spec" | "const_spec" => {
                        let mut cursor = node.walk();
                        let i = node
                            .children_by_field_name("name", &mut cursor)
                            .position(|n| Some(n.id()) == self.decl.name_node);
                        match node.child_by_field_name("type") {
                            Some(ty) => reader.of_type(ty),
                            None => {
                                let values = named(node.child_by_field_name("value")?);
                                reader.of(*values.get(i?)?)
                            }
                        }
                    }
                    _ => reader.declared(node),
                };
                self.settle(&raw?, 0).filter(|v| v != "!")
            }
            NodeKind::Alias => {
                let of = ["type", "value"].iter().find_map(|f| node.child_by_field_name(f))?;
                self.settle(&reader.of_type(of)?, 0).filter(|v| v != "!")
            }
            _ => None,
        }
    }

    fn fields(&self) -> Vec<(String, String)> {
        let holds = match self.decl.kind {
            NodeKind::Type | NodeKind::Interface | NodeKind::Alias => true,
            NodeKind::File => self.language == Language::Python,
            _ => false,
        };
        if !holds {
            return Vec::new();
        }
        self.agreed(self.reader().fields(self.decl.inner))
    }

    fn assigned(&mut self) -> Vec<(String, String)> {
        let assigned = std::mem::take(&mut self.assigned);
        self.agreed(assigned)
    }

    /// Each field once, unless it is given values that differ.
    fn agreed(&self, fields: Vec<(&'t str, Option<Raw>)>) -> Vec<(String, String)> {
        let mut out: Vec<(&str, Option<String>)> = Vec::new();
        for (name, raw) in fields {
            let value = raw.and_then(|r| self.settle(&r, 0));
            match out.iter_mut().find(|(n, _)| *n == name && !name.is_empty()) {
                Some(known) if known.1 != value => known.1 = None,
                Some(_) => {}
                None => out.push((name, value)),
            }
        }
        out.into_iter().filter_map(|(n, v)| Some((n.to_string(), v?))).collect()
    }

    /// Call after `outcome`.
    fn finish(self) -> Vec<Ref> {
        type Key = (String, RefKind, Option<String>, bool);
        let mut out: BTreeMap<Key, u32> = BTreeMap::new();
        for Mention { path, kind, space, on, at } in &self.found {
            let (kind, at) = (*kind, *at);
            let mut parts: Vec<&str> = path.split('.').collect();
            if parts[0].is_empty() {
                let on = on.as_ref().and_then(|on| self.settle(on, 0));
                *out.entry((path.clone(), kind, on, false)).or_default() += 1;
                continue;
            }
            // `T::new()`, `T` being whatever the caller likes.
            if *space != Space::Value && self.types.contains_key(parts[0]) {
                continue;
            }
            if Some(parts[0]) == self.decl.receiver.as_deref()
                || matches!(parts[0], "Self" | "cls") && self.decl.owner.is_some()
            {
                parts[0] = "self";
            }
            let last = parts[parts.len() - 1];
            // What all but the last part comes to.
            let on = || {
                let base = Base::Name(path.rsplit_once('.')?.0.to_string());
                self.settle(&Raw { base, steps: String::new(), at }, 0)
            };
            let own = parts[0] == "self" && self.decl.owner.is_some();
            // `self.x.y` reads a field, though there may be a method `x` as well.
            let reads = self.language == Language::Rust && *space == Space::Value;
            if own && reads && kind != RefKind::Call {
                continue;
            }
            let (resolved, on) = if own && parts.len() == 2 {
                (parts.join("."), None)
            } else if own || *space == Space::Value && self.is_local(parts[0], at) {
                if parts.len() == 1 {
                    continue;
                }
                let on = on();
                // Asking for a property looks like reading a field. Of a value that nothing is
                // known about, it says nothing.
                let properties = self.language == Language::Python || self.language.is_script();
                let property = properties && on.is_some();
                if kind != RefKind::Call && !property {
                    continue;
                }
                (format!(".{last}"), on)
            } else {
                (parts.join("."), None)
            };
            let is_type = *space == Space::Type && self.language.is_script();
            *out.entry((resolved, kind, on, is_type)).or_default() += 1;
        }
        out.into_iter()
            .map(|((path, kind, on, is_type), count)| Ref { path, kind, count, on, is_type })
            .collect()
    }
}

/// Where JavaScript introduces a name.
fn name_binds(up: &str, field: Option<&str>) -> bool {
    matches!(
        (up, field),
        ("required_parameter" | "optional_parameter", Some("pattern"))
            | ("arrow_function" | "catch_clause", Some("parameter"))
            | ("rest_pattern" | "array_pattern", _)
            | ("pair_pattern", Some("value"))
            | ("assignment_pattern" | "object_assignment_pattern", Some("left"))
            | (
                "variable_declarator"
                    | "function_declaration"
                    | "generator_function_declaration"
                    | "function_expression"
                    | "generator_function"
                    | "class_declaration"
                    | "class"
                    | "enum_declaration",
                Some("name")
            )
    )
}

enum Role {
    Binds,
    BindsType,
    /// A name that refers to nothing in scope, such as a keyword argument.
    Label,
    Mention,
}

fn collect_import(
    language: Language,
    node: Node,
    text: &str,
    module: &str,
    imports: &mut Vec<Import>,
) {
    let mut push = |path: String, binds: &str| {
        imports.push(Import {
            path,
            member: None,
            binds: binds.to_string(),
            module: module.to_string(),
            local: None,
            implied: false,
            exported: false,
        });
    };
    let compact = |n: Node| slice(text, n).split_whitespace().collect::<String>();
    match (language, node.kind()) {
        (Language::Go, _) => {
            let Some(path) = node.child_by_field_name("path") else { return };
            let path = slice(text, path).trim_matches(['"', '`']).to_string();
            let name = node.child_by_field_name("name").map(|n| slice(text, n));
            match name {
                Some(".") => push(path, "*"),
                Some("_") => push(path, ""),
                Some(alias) => push(path, alias),
                // The package may be named differently from its directory; the linker
                // corrects this once it can see the package clause.
                None => {
                    let last = go_import_name(&path).to_string();
                    push(path, &last);
                    imports.last_mut().expect("just pushed").implied = true;
                }
            }
        }
        (Language::Python, "import_statement") => {
            for n in named(node) {
                if n.kind() == "aliased_import" {
                    if let (Some(path), Some(alias)) =
                        (n.child_by_field_name("name"), n.child_by_field_name("alias"))
                    {
                        push(compact(path), slice(text, alias));
                    }
                } else {
                    let path = compact(n);
                    // `import a.b` binds `a` but loads `a.b`.
                    if let Some((head, _)) = path.split_once('.') {
                        push(head.to_string(), head);
                        push(path, "");
                    } else {
                        push(path.clone(), &path);
                    }
                }
            }
        }
        (Language::Python, _) => {
            let Some(from) = node.child_by_field_name("module_name") else { return };
            let from = compact(from);
            let member = |name: &str| {
                if from.ends_with('.') { format!("{from}{name}") } else { format!("{from}.{name}") }
            };
            for n in named(node).into_iter().skip(1) {
                match n.kind() {
                    "wildcard_import" => push(from.clone(), "*"),
                    "aliased_import" => {
                        if let (Some(name), Some(alias)) =
                            (n.child_by_field_name("name"), n.child_by_field_name("alias"))
                        {
                            push(member(slice(text, name)), slice(text, alias));
                        }
                    }
                    "dotted_name" => {
                        let name = slice(text, n);
                        push(member(name), name);
                    }
                    _ => {}
                }
            }
        }
        (Language::Rust, _) => {
            if let Some(argument) = node.child_by_field_name("argument") {
                rust_use(argument, "", text, 0, &mut push);
            }
        }
        _ => {}
    }
}

/// `import`, and what `export` makes of other files or of other names.
fn script_import(node: Node, text: &str, imports: &mut Vec<Import>) {
    let field = |n: Node, name| n.child_by_field_name(name).map(|n| slice(text, n).to_string());
    let star = node.kind() == "export_statement";
    let quoted = |n: Node| field(n, "source").map(|s| s.trim_matches(['"', '\'']).to_string());
    let mut push = |path: &str, member: Option<String>, binds: String| {
        imports.push(Import {
            path: path.to_string(),
            member,
            binds,
            module: String::new(),
            local: None,
            implied: false,
            exported: star,
        });
    };
    let path = quoted(node);
    let parts: Vec<Node> = named(node)
        .into_iter()
        .flat_map(|c| if c.kind() == "import_clause" { named(c) } else { vec![c] })
        .collect();
    let from = path.as_deref().unwrap_or_default();
    let mut binds_nothing = true;
    for part in parts {
        match part.kind() {
            "identifier" if node.kind() == "import_statement" => {
                push(from, Some("default".into()), slice(text, part).into());
            }
            // `export default run`
            "identifier" => push("", Some(slice(text, part).into()), "default".into()),
            "function_declaration"
            | "generator_function_declaration"
            | "class_declaration"
            | "abstract_class_declaration"
            | "interface_declaration"
                if node.child(1).is_some_and(|c| c.kind() == "default") =>
            {
                if let Some(name) = field(part, "name") {
                    push("", Some(name), "default".into());
                }
            }
            "namespace_import" | "namespace_export" => {
                let name = part.named_child(0).map_or("", |n| slice(text, n));
                push(from, None, name.into());
            }
            "import_require_clause" => {
                let name = part.named_child(0).map_or("", |n| slice(text, n));
                push(&quoted(part).unwrap_or_default(), None, name.into());
            }
            "named_imports" | "export_clause" => {
                for one in named(part) {
                    let Some(name) = field(one, "name") else { continue };
                    let binds = field(one, "alias").unwrap_or_else(|| name.clone());
                    push(from, Some(name), binds);
                }
            }
            _ => continue,
        }
        binds_nothing = false;
    }
    if !from.is_empty() && binds_nothing {
        push(from, None, if star { "*" } else { "" }.into());
    }
}

/// `require("x")` and `import("x")`, under the names that the result is given.
fn script_require(call: Node, stack: &Stack, text: &str, imports: &mut Vec<Import>) {
    let arguments = call.child_by_field_name("arguments").map(named).unwrap_or_default();
    let [path] = arguments[..] else { return };
    if path.kind() != "string" {
        return;
    }
    let path = slice(text, path).trim_matches(['"', '\'']);
    let mut push = |member: Option<&str>, binds: &str| {
        imports.push(Import {
            path: path.to_string(),
            member: member.map(str::to_string),
            binds: binds.to_string(),
            module: String::new(),
            local: None,
            implied: false,
            exported: false,
        });
    };
    // `const { a, b: c } = require("x")`, possibly with `await` in between.
    let holder = stack
        .iter()
        .rev()
        .find(|(kind, ..)| !matches!(*kind, "await_expression" | "parenthesized_expression"));
    let name = match holder {
        Some(("variable_declarator", _, node)) => node.child_by_field_name("name"),
        _ => None,
    };
    match name.map(|n| (n.kind(), n)) {
        Some(("identifier", n)) => push(None, slice(text, n)),
        Some(("object_pattern", n)) => {
            for part in named(n) {
                let field = |name| part.child_by_field_name(name).map(|n| slice(text, n));
                match part.kind() {
                    "shorthand_property_identifier_pattern" => {
                        push(Some(slice(text, part)), slice(text, part));
                    }
                    "pair_pattern" => {
                        if let (Some(key), Some(value)) = (field("key"), field("value")) {
                            push(Some(key), value);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => push(None, ""),
    }
}

/// A hash of the types of parameters and results. Packages are left out of it, since what is
/// `store.Key` to one file is `Key` to another.
fn go_signature(node: Node, text: &str) -> u32 {
    let mut whole = String::new();
    for list in ["parameters", "result"].iter().filter_map(|f| node.child_by_field_name(f)) {
        whole.push('>');
        if list.kind() != "parameter_list" {
            whole.push_str(&go_type(list, text));
            whole.push(',');
            continue;
        }
        for one in named(list) {
            let Some(ty) = one.child_by_field_name("type") else { continue };
            let mut cursor = one.walk();
            let names = one.children_by_field_name("name", &mut cursor).count().max(1);
            for _ in 0..names {
                whole.push_str(if one.kind().starts_with("variadic") { "..." } else { "" });
                whole.push_str(&go_type(ty, text));
                whole.push(',');
            }
        }
    }
    let hash = blake3::hash(whole.as_bytes());
    u32::from_le_bytes(hash.as_bytes()[..4].try_into().expect("four bytes"))
}

fn go_type(node: Node, text: &str) -> String {
    let mut out = String::new();
    walk(node, |n, _, _| {
        if n.child_count() == 0 && n.kind() != "package_identifier" && n.kind() != "." {
            out.push_str(slice(text, n));
            out.push(' ');
        }
        true
    });
    out.replace("interface { } ", "any ")
}

/// Last path element, skipping a major-version suffix: `x/y/v2` is package `y`.
pub(crate) fn go_import_name(path: &str) -> &str {
    let mut parts = path.rsplit('/');
    let last = parts.next().unwrap_or(path);
    let versioned = last.strip_prefix('v').is_some_and(|d| d.parse::<u32>().is_ok());
    if versioned { parts.next().unwrap_or(last) } else { last }
}

fn rust_use(
    node: Node,
    prefix: &str,
    text: &str,
    depth: usize,
    push: &mut impl FnMut(String, &str),
) {
    if depth > MAX_NESTING {
        return;
    }
    let path_of = |n: Option<Node>| n.and_then(|n| chain(n, text)).unwrap_or_default();
    match node.kind() {
        "use_list" => {
            for n in named(node) {
                rust_use(n, prefix, text, depth + 1, push);
            }
        }
        "scoped_use_list" => {
            let path = path_of(node.child_by_field_name("path"));
            let prefix = if path.is_empty() { prefix.to_string() } else { join(prefix, &path) };
            if let Some(list) = node.child_by_field_name("list") {
                rust_use(list, &prefix, text, depth + 1, push);
            }
        }
        "use_wildcard" => {
            let path = path_of(node.named_child(0));
            push(if path.is_empty() { prefix.to_string() } else { join(prefix, &path) }, "*");
        }
        "use_as_clause" => {
            let path = path_of(node.child_by_field_name("path"));
            let alias = node.child_by_field_name("alias").map_or("", |a| slice(text, a));
            let whole = if path == "self" { prefix.to_string() } else { join(prefix, &path) };
            push(whole, if alias == "_" { "" } else { alias });
        }
        "self" if !prefix.is_empty() => {
            let last = prefix.rsplit('.').next().unwrap_or(prefix);
            push(prefix.to_string(), last);
        }
        _ => {
            if let Some(path) = chain(node, text) {
                let whole = join(prefix, &path);
                let last = path.rsplit('.').next().unwrap_or(&path).to_string();
                push(whole, &last);
            }
        }
    }
}
