//! What a value is, as far as the text around it says: `x := store.New()` makes `x` whatever
//! `store.New` returns. Finding out what that is takes other files, so an outline only keeps the
//! question, as a short expression, and the linker answers it.
//!
//! ```text
//! expression = base step*
//! base       = ":" type          a value of this type
//!            | "=" name          what this name stands for
//!            | "!"               something that belongs to the language, such as a string
//! type       = "[]"* name        "[]" for each list, map or channel around it
//! step       = "/" name          a field
//!            | "()"              what calling it returns
//!            | "[]"              an element
//! ```
//!
//! Pointers, `Option`, `Result`, `Arc`, promises and the like are left out: a method called on
//! one ends up at the value inside.

use crate::outline::{Language, chain, named, slice};
use tree_sitter::Node;

/// Longer ones are given up on.
pub(crate) const MAX_EXPRESSION: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Base {
    Type(String),
    Name(String),
    Builtin,
}

/// An expression whose names still mean what they mean at one place in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Raw {
    pub base: Base,
    pub steps: String,
    pub at: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wrapper {
    /// Methods called on it end up at the argument with this index.
    Through(usize),
    /// Holds many of the argument with this index.
    Many(usize),
    No,
}

fn wrapper(language: Language, name: &str) -> Wrapper {
    use Wrapper::{Many, No, Through};
    match language {
        Language::Go => No,
        Language::Rust => match name {
            "Box" | "Rc" | "Arc" | "Option" | "Result" | "Mutex" | "RwLock" | "RefCell"
            | "Cell" | "Pin" | "Weak" | "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard"
            | "OnceCell" | "OnceLock" | "LazyLock" | "Lazy" | "ManuallyDrop" => Through(0),
            "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "BinaryHeap" => Many(0),
            "HashMap" | "BTreeMap" => Many(1),
            _ => No,
        },
        Language::Python => match name {
            "Optional" | "Annotated" | "Final" | "ClassVar" | "Awaitable" | "Union" => Through(0),
            "Coroutine" => Through(2),
            "List" | "list" | "Sequence" | "Iterable" | "Iterator" | "Set" | "set"
            | "FrozenSet" | "frozenset" | "Collection" | "Generator" | "AsyncIterator"
            | "AsyncIterable" | "AsyncGenerator" | "Deque" | "deque" => Many(0),
            "Dict" | "dict" | "Mapping" | "MutableMapping" | "DefaultDict" | "defaultdict"
            | "OrderedDict" => Many(1),
            _ => No,
        },
        Language::TypeScript | Language::Tsx | Language::JavaScript => match name {
            "Promise" | "Readonly" | "Partial" | "Required" | "NonNullable" | "Awaited" => {
                Through(0)
            }
            "Array" | "ReadonlyArray" | "Set" | "ReadonlySet" | "AsyncIterable" | "Iterable"
            | "AsyncGenerator" | "Generator" => Many(0),
            "Map" | "ReadonlyMap" | "Record" | "WeakMap" => Many(1),
            _ => No,
        },
    }
}

pub(crate) struct Reader<'t> {
    pub language: Language,
    pub text: &'t str,
}

impl<'t> Reader<'t> {
    fn slice(&self, node: Node<'t>) -> &'t str {
        slice(self.text, node)
    }

    /// A value of the type that is written at `node`.
    pub fn of_type(&self, node: Node<'t>) -> Option<Raw> {
        let base = self.type_path(node, 0)?;
        let base = if base == "!" { Base::Builtin } else { Base::Type(base) };
        Some(Raw { base, steps: String::new(), at: node.start_byte() })
    }

    /// The name of a type, or `!` for one that comes with the language.
    fn type_path(&self, node: Node<'t>, depth: usize) -> Option<String> {
        if depth > 16 {
            return None;
        }
        let into = |n: Option<Node<'t>>| self.type_path(n?, depth + 1);
        let many = |n: Option<Node<'t>>| Some(format!("[]{}", into(n)?));
        let field = |name| node.child_by_field_name(name);
        match (self.language, node.kind()) {
            (_, "type_identifier" | "identifier" | "nested_type_identifier" | "qualified_type")
            | (_, "scoped_type_identifier" | "attribute" | "member_expression") => {
                chain(node, self.text)
            }
            (Language::Go, "pointer_type" | "parenthesized_type") => into(node.named_child(0)),
            (Language::Go, "slice_type" | "array_type" | "implicit_length_array_type") => {
                many(field("element"))
            }
            (Language::Go, "map_type" | "channel_type") => many(field("value")),
            (Language::Go, "generic_type") => into(field("type")),
            // The first of several results.
            (Language::Go, "parameter_list") => {
                into(node.named_child(0)?.child_by_field_name("type"))
            }

            (Language::Rust, "primitive_type") => Some("!".into()),
            (Language::Rust, "reference_type" | "pointer_type") => into(field("type")),
            (Language::Rust, "array_type" | "slice_type") => many(field("element")),
            (Language::Rust, "dynamic_type" | "abstract_type") => into(field("trait")),
            (Language::Rust, "bounded_type") => into(node.named_child(0)),
            (Language::Rust, "generic_type") => {
                let arguments = field("type_arguments").map(named).unwrap_or_default();
                let arguments: Vec<Node> =
                    arguments.into_iter().filter(|a| a.kind() != "lifetime").collect();
                self.generic(field("type")?, &arguments, depth)
            }

            (Language::Python, "type" | "parenthesized_expression") => into(node.named_child(0)),
            (Language::Python, "string") => {
                // `"Client"`, before `Client` is defined.
                let name = self.slice(node).trim_matches(['"', '\'']);
                let plain = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
                (!name.is_empty() && name.chars().all(plain)).then(|| name.to_string())
            }
            (Language::Python, "generic_type") => {
                let arguments = named(node.named_child(1)?);
                self.generic(node.named_child(0)?, &arguments, depth)
            }
            (Language::Python, "subscript") => {
                let mut cursor = node.walk();
                let arguments: Vec<Node> =
                    node.children_by_field_name("subscript", &mut cursor).collect();
                self.generic(field("value")?, &arguments, depth)
            }
            (Language::Python, "binary_operator") => {
                self.either(&[field("left")?, field("right")?], depth)
            }
            (Language::Python, "union_type") => self.either(&named(node), depth),

            (_, "predefined_type" | "literal_type" | "template_literal_type") => Some("!".into()),
            (_, "type_annotation" | "readonly_type" | "parenthesized_type") => {
                into(node.named_child(0))
            }
            (_, "array_type") => many(node.named_child(0)),
            (_, "union_type" | "intersection_type") => self.either(&named(node), depth),
            (_, "generic_type") => {
                let arguments = field("type_arguments").map(named).unwrap_or_default();
                self.generic(field("name")?, &arguments, depth)
            }
            _ => None,
        }
    }

    fn generic(&self, name: Node<'t>, arguments: &[Node<'t>], depth: usize) -> Option<String> {
        let path = self.type_path(name, depth + 1)?;
        let last = path.rsplit('.').next().unwrap_or(&path);
        let argument = |i: usize| self.type_path(*arguments.get(i)?, depth + 1);
        match wrapper(self.language, last) {
            Wrapper::Through(_) if last == "Union" => self.either(arguments, depth),
            Wrapper::Through(i) => argument(i),
            Wrapper::Many(i) => argument(i).map(|a| format!("[]{a}")),
            Wrapper::No => Some(path),
        }
    }

    /// `T | None`. More than one real type is as good as none.
    fn either(&self, types: &[Node<'t>], depth: usize) -> Option<String> {
        let mut real =
            types.iter().filter(|t| !matches!(self.slice(**t), "None" | "null" | "undefined"));
        match (real.next(), real.next()) {
            (Some(one), None) => self.type_path(*one, depth + 1),
            _ => None,
        }
    }

    pub fn is_nothing(&self, node: Node<'t>) -> bool {
        matches!(node.kind(), "none" | "nil" | "null" | "undefined")
    }

    /// What an expression evaluates to.
    pub fn of(&self, node: Node<'t>) -> Option<Raw> {
        self.value(node, 0)
    }

    fn value(&self, node: Node<'t>, depth: usize) -> Option<Raw> {
        if depth > 24 {
            return None;
        }
        let into = |n: Option<Node<'t>>| self.value(n?, depth + 1);
        let field = |name| node.child_by_field_name(name);
        let then = |raw: Option<Raw>, step: &str| {
            raw.map(|mut r| {
                r.steps.push_str(step);
                r
            })
        };
        match node.kind() {
            "string"
            | "template_string"
            | "concatenated_string"
            | "interpreted_string_literal"
            | "raw_string_literal"
            | "string_literal"
            | "number"
            | "integer"
            | "float"
            | "int_literal"
            | "integer_literal"
            | "float_literal"
            | "true"
            | "false"
            | "regex"
            | "list"
            | "dictionary"
            | "set"
            | "tuple"
            | "list_comprehension"
            | "dictionary_comprehension"
            | "set_comprehension"
            | "generator_expression"
            | "array"
            | "object"
            | "array_expression"
            | "tuple_expression" => {
                Some(Raw { base: Base::Builtin, steps: String::new(), at: node.start_byte() })
            }
            "call" | "call_expression" => self.call(node, depth),
            "new_expression" => {
                let constructor = field("constructor")?;
                let base = Base::Type(chain(constructor, self.text)?);
                Some(Raw { base, steps: String::new(), at: node.start_byte() })
            }
            "composite_literal" => self.of_type(field("type")?),
            "struct_expression" => self.of_type(field("name")?),
            "type_assertion_expression" => self.of_type(field("type")?),
            "type_cast_expression" => self.of_type(field("type")?),
            "as_expression" | "satisfies_expression" => match node.named_child(1) {
                Some(t) => self.of_type(t),
                // `as const`
                None => into(node.named_child(0)),
            },
            "unary_expression" if self.language == Language::Go => {
                // `<-c` is one of what comes through `c`.
                let received = self.slice(node).starts_with("<-");
                let inner = into(field("operand"));
                if received { then(inner, "[]") } else { inner }
            }
            "unary_expression" if self.language == Language::Rust => into(node.named_child(0)),
            "reference_expression" => into(field("value")),
            "await"
            | "await_expression"
            | "try_expression"
            | "parenthesized_expression"
            | "non_null_expression" => into(node.named_child(0)),
            "index_expression" if self.language == Language::Go => {
                then(into(field("operand")), "[]")
            }
            "index_expression" => then(into(node.named_child(0)), "[]"),
            "subscript" => then(into(field("value")), "[]"),
            "subscript_expression" => then(into(field("object")), "[]"),
            "generic_function" | "type_instantiation_expression" => {
                into(field("function").or_else(|| node.named_child(0)))
            }
            kind => {
                if let Some(path) = chain(node, self.text) {
                    let base = Base::Name(path);
                    return Some(Raw { base, steps: String::new(), at: node.start_byte() });
                }
                let (on, last) = member(node, kind)?;
                then(into(Some(on)), &format!("/{}", self.slice(last)))
            }
        }
    }

    fn call(&self, node: Node<'t>, depth: usize) -> Option<Raw> {
        let function = node.child_by_field_name("function")?;
        let argument = |i: usize| named(node.child_by_field_name("arguments")?).get(i).copied();
        match (self.language, self.slice(function)) {
            (Language::Go, "new" | "make") => return self.of_type(argument(0)?),
            (Language::Python, "cast" | "typing.cast") => return self.of_type(argument(0)?),
            (Language::Rust, "Some" | "Ok" | "Box::new" | "Arc::new" | "Rc::new")
            | (Language::Rust, "Mutex::new" | "RwLock::new" | "RefCell::new") => {
                return self.value(argument(0)?, depth + 1);
            }
            _ => {}
        }
        // `(*Client)(x)`
        if self.language == Language::Go && function.kind() == "parenthesized_expression" {
            return None;
        }
        let mut raw = self.value(function, depth + 1)?;
        raw.steps.push_str("()");
        Some(raw)
    }

    /// The fields that a type declares with what they hold. An empty name is a Go type that is
    /// embedded, whose fields and methods count as the type's own.
    pub fn fields(&self, node: Node<'t>) -> Vec<(&'t str, Option<Raw>)> {
        let mut out = Vec::new();
        let field = |n: Node<'t>, name| n.child_by_field_name(name);
        match self.language {
            Language::Go => {
                let Some(ty) = field(node, "type") else { return out };
                let list = match ty.kind() {
                    "struct_type" => ty.named_child(0).map(named).unwrap_or_default(),
                    "interface_type" => named(ty),
                    _ => return out,
                };
                for f in list {
                    match f.kind() {
                        "field_declaration" => {
                            let raw = field(f, "type").and_then(|t| self.of_type(t));
                            let mut cursor = f.walk();
                            let mut any = false;
                            for name in f.children_by_field_name("name", &mut cursor) {
                                any = true;
                                out.push((self.slice(name), raw.clone()));
                            }
                            if !any {
                                if let Some(Base::Type(path)) = raw.as_ref().map(|r| &r.base) {
                                    let name =
                                        path.len() - path.rsplit('.').next().map_or(0, str::len);
                                    // The embedded type is a field under its own name, too.
                                    let written = self.slice(field(f, "type").expect("has one"));
                                    if let Some(i) = written.rfind(&path[name..]) {
                                        out.push((&written[i..i + path.len() - name], raw.clone()));
                                    }
                                }
                                out.push(("", raw));
                            }
                        }
                        "type_elem" if f.named_child_count() == 1 => {
                            out.push(("", f.named_child(0).and_then(|t| self.of_type(t))));
                        }
                        _ => {}
                    }
                }
            }
            Language::Rust => {
                for f in field(node, "body").map(named).unwrap_or_default() {
                    if let (Some(name), Some(ty)) = (field(f, "name"), field(f, "type")) {
                        out.push((self.slice(name), self.of_type(ty)));
                    }
                }
            }
            Language::Python => {
                let body = if node.kind() == "module" { Some(node) } else { field(node, "body") };
                for s in body.map(named).unwrap_or_default() {
                    let Some(a) = s.named_child(0).filter(|a| a.kind() == "assignment") else {
                        continue;
                    };
                    let Some(left) = field(a, "left").filter(|l| l.kind() == "identifier") else {
                        continue;
                    };
                    out.push((self.slice(left), self.declared(a)));
                }
            }
            Language::TypeScript | Language::Tsx | Language::JavaScript => {
                let body = field(node, "body").or_else(|| {
                    let value = field(node, "value")?;
                    if value.kind() == "class" { field(value, "body") } else { Some(value) }
                });
                for f in body.map(named).unwrap_or_default() {
                    match f.kind() {
                        "public_field_definition" | "property_signature" => {
                            if let Some(name) = field(f, "name") {
                                out.push((self.slice(name), self.declared(f)));
                            }
                        }
                        "method_definition" => {
                            // `constructor(private store: Store)` declares a field as well.
                            for p in field(f, "parameters").map(named).unwrap_or_default() {
                                let text = self.slice(p);
                                let kept = ["private ", "public ", "protected ", "readonly "]
                                    .iter()
                                    .any(|m| text.starts_with(m))
                                    || p.kind() == "required_parameter"
                                        && named(p)
                                            .iter()
                                            .any(|c| c.kind() == "accessibility_modifier");
                                if let (true, Some(name)) = (kept, field(p, "pattern")) {
                                    out.push((self.slice(name), self.declared(p)));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        out
    }

    /// `x: T = value`: the type if there is one, or else the value.
    pub fn declared(&self, node: Node<'t>) -> Option<Raw> {
        match node.child_by_field_name("type") {
            Some(ty) => self.of_type(ty),
            None => {
                let value = node
                    .child_by_field_name("value")
                    .or_else(|| node.child_by_field_name("right"))?;
                self.of(value)
            }
        }
    }
}

/// The two halves of `value.name`.
pub(crate) fn member<'t>(node: Node<'t>, kind: &str) -> Option<(Node<'t>, Node<'t>)> {
    let (on, last) = match kind {
        "attribute" => ("object", "attribute"),
        "selector_expression" => ("operand", "field"),
        "field_expression" => ("value", "field"),
        "member_expression" => ("object", "property"),
        _ => return None,
    };
    Some((node.child_by_field_name(on)?, node.child_by_field_name(last)?))
}
