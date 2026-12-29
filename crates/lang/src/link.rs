//! Resolving mentions to symbols across every indexed repository.
//!
//! Resolution follows each language's scoping and import rules as far as syntax allows.
//! What it cannot resolve it leaves out; what it guesses it marks
//! [`Provenance::Inferred`]. There is no type inference, and v1 does not pretend otherwise.
//!
//! Better sources can be added through [`EdgeProvider`]. Their edges are joined with
//! [`EdgeSet::union`], which can strengthen what is here but never remove it.

mod script;
mod value;

use crate::manifest::{Ecosystem, Manifest};
use crate::outline::{Import, Language, Outline, Ref, RefKind};
use crate::stdlib;
use cgraph_core::graph::{EdgeKind, EdgeSet, NodeIx, NodeKind, Provenance};
use script::{Scripts, family};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use value::{Scope, Values};

/// One file at the tip of trunk.
#[derive(Clone, Debug)]
pub struct SourceFile {
    pub repo: String,
    pub path: String,
    /// Absent for languages cgraph does not parse.
    pub outline: Option<Arc<Outline>>,
}

#[derive(Clone, Debug)]
pub struct ProjectFile {
    pub repo: String,
    pub path: String,
    pub manifest: Arc<Manifest>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub repo: String,
    /// Empty for repository roots; the package name for externals.
    pub path: String,
    /// Empty for anything that is not a symbol.
    pub qual: String,
    pub name: String,
    pub kind: NodeKind,
    pub parent: Option<NodeIx>,
    pub language: Option<Language>,
    pub start: u32,
    pub end: u32,
    /// Tokens in this symbol, excluding nested symbols.
    pub tokens: u32,
    pub generated: bool,
    /// Third-party source committed to the repository.
    pub vendored: bool,
    /// Locked versions, for externals.
    pub versions: BTreeSet<String>,
}

impl Node {
    /// Stable, human-readable identity: `repo:path::symbol`.
    pub fn id(&self) -> String {
        node_id(&self.repo, &self.path, &self.qual)
    }
}

pub fn node_id(repo: &str, path: &str, qual: &str) -> String {
    // Git allows a file called `a.py::f`, which must not pass for `f` in `a.py`.
    let escaped = path.contains([':', '%']).then(|| path.replace('%', "%25").replace(':', "%3A"));
    let path = escaped.as_deref().unwrap_or(path);
    if qual.is_empty() { format!("{repo}:{path}") } else { format!("{repo}:{path}::{qual}") }
}

/// Repository name given to external packages, followed by the ecosystem.
pub const EXTERNAL: &str = "ext";

#[derive(Clone, Debug, Default)]
pub struct CodeGraph {
    pub nodes: Vec<Node>,
    pub edges: EdgeSet,
    ids: HashMap<String, NodeIx>,
}

impl CodeGraph {
    pub fn find(&self, id: &str) -> Option<NodeIx> {
        self.ids.get(id).copied()
    }

    pub fn node(&self, ix: NodeIx) -> &Node {
        &self.nodes[ix as usize]
    }

    /// Innermost symbol covering a line, which is how range-based indexes address code.
    pub fn at_line(&self, repo: &str, path: &str, line: u32) -> Option<NodeIx> {
        let file = self.find(&node_id(repo, path, ""))?;
        // Symbols of a file directly follow it.
        self.nodes[file as usize..]
            .iter()
            .enumerate()
            .take_while(|(_, n)| n.repo == repo && n.path == path)
            .filter(|(_, n)| n.start <= line && line <= n.end)
            // A symbol that takes up the whole file is still inside it.
            .min_by_key(|(i, n)| (n.end - n.start, std::cmp::Reverse(*i)))
            .map(|(i, _)| file + i as u32)
    }

    fn add(&mut self, node: Node) -> NodeIx {
        let id = node.id();
        if let Some(&ix) = self.ids.get(&id) {
            return ix;
        }
        let ix = self.nodes.len() as NodeIx;
        self.nodes.push(node);
        self.ids.insert(id, ix);
        ix
    }

    /// A symbol that is not on trunk yet, along with whatever contains it.
    ///
    /// Added after linking: it has a place in the tree but no resolved references.
    pub fn pending(&mut self, repo: &str, path: &str, qual: &str, kind: NodeKind) -> NodeIx {
        if let Some(ix) = self.find(&node_id(repo, path, qual)) {
            return ix;
        }
        let (parent, name) = if qual.is_empty() {
            let dir = parent_dir(path);
            let parent =
                (!path.is_empty()).then(|| self.pending(repo, dir, "", NodeKind::Directory));
            (parent, if path.is_empty() { repo } else { base_name(path) })
        } else {
            let (outer, name) = qual.rsplit_once('.').unwrap_or(("", qual));
            let outer = self
                .find(&node_id(repo, path, outer))
                .unwrap_or_else(|| self.pending(repo, path, "", NodeKind::File));
            (Some(outer), name)
        };
        let kind = if path.is_empty() { NodeKind::Repo } else { kind };
        let ix = self.add(Node {
            repo: repo.to_string(),
            path: path.to_string(),
            qual: qual.to_string(),
            name: name.to_string(),
            kind,
            parent,
            language: Language::of_path(path),
            start: 0,
            end: 0,
            tokens: 0,
            generated: false,
            vendored: false,
            versions: BTreeSet::new(),
        });
        if let Some(parent) = parent {
            self.edges.observe(parent, ix, EdgeKind::Contains, Provenance::Syntax);
        }
        ix
    }

    /// The boundary node for a package whose source is not here.
    pub fn external(&mut self, ecosystem: Ecosystem, name: &str) -> NodeIx {
        self.add(Node {
            repo: format!("{EXTERNAL}/{}", ecosystem.name()),
            path: ecosystem.normalize(name),
            qual: String::new(),
            name: name.to_string(),
            kind: NodeKind::External,
            parent: None,
            language: None,
            start: 0,
            end: 0,
            tokens: 0,
            generated: false,
            vendored: false,
            versions: BTreeSet::new(),
        })
    }
}

/// An additional source of edges, such as a SCIP or LSIF index.
pub trait EdgeProvider {
    /// Edges between nodes of `graph`. Implementations may add external nodes, and should
    /// tag what they return with [`Provenance::Index`].
    fn edges(&self, graph: &mut CodeGraph) -> EdgeSet;

    /// Whether it has everything that this file mentions, which leaves nothing to guess.
    fn knows(&self, _repo: &str, _path: &str) -> bool {
        false
    }
}

/// Build the graph of everything in `files`.
pub fn link(
    files: &[SourceFile],
    projects: &[ProjectFile],
    providers: &[&dyn EdgeProvider],
) -> CodeGraph {
    let mut files: Vec<&SourceFile> = files.iter().collect();
    files.sort_by(|a, b| (&a.repo, &a.path).cmp(&(&b.repo, &b.path)));
    let mut projects: Vec<&ProjectFile> = projects.iter().collect();
    projects.sort_by(|a, b| (&a.repo, &a.path).cmp(&(&b.repo, &b.path)));

    let mut linker = Linker::default();
    linker.place(&files, &projects);
    linker.name_dependencies(&projects);
    linker.packages(&projects);
    linker.index_modules(&files, &projects);
    linker.adopt_go_methods(&files);
    linker.name_go_imports();
    linker.find_globs();
    linker.note_values(&files);
    linker.find_parents();
    linker.implement(&files);
    linker.resolve_all(&files);
    let mut graph = linker.graph;
    for p in providers {
        let edges = p.edges(&mut graph);
        let mut known: HashMap<(&str, &str), bool> = HashMap::new();
        let nodes = &graph.nodes;
        graph.edges.retain(|from, _, kind, evidence| {
            let n = &nodes[from as usize];
            let guess = evidence.provenance == Provenance::Inferred && kind == EdgeKind::Calls;
            !guess || !*known.entry((&n.repo, &n.path)).or_insert_with(|| p.knows(&n.repo, &n.path))
        });
        graph.edges.union(&edges);
    }
    graph
}

type ModIx = usize;

/// A namespace: a Python file, a Go package, a Rust module.
#[derive(Default)]
struct Module {
    node: NodeIx,
    language: Option<Language>,
    repo: String,
    /// Go: the package a file's scope falls back to.
    package: Option<ModIx>,
    /// Go: what the package clause calls it.
    clause: Option<String>,
    /// Rust: the crate.
    krate: usize,
    /// Rust: module path within the crate. Python: dotted name of the enclosing package.
    path: String,
    /// Rust: module path that `crate` means here.
    root: String,
    names: HashMap<String, NodeIx>,
    imports: HashMap<String, Import>,
    /// Rust: names imported twice, once for each kind of thing that they are.
    rivals: HashMap<String, Import>,
    /// Go: imports without an alias, until `name_go_imports` can tell what they bind.
    unnamed: Vec<Import>,
    globs: Vec<Import>,
    /// The modules that they lead to.
    through: Vec<ModIx>,
    /// TypeScript: what `export *` passes on.
    exports: HashSet<String>,
}

#[derive(Clone, Copy, Debug)]
enum Hit {
    Node(NodeIx),
    Module(ModIx),
}

#[derive(Default)]
struct Linker {
    graph: CodeGraph,
    vendor_roots: HashSet<(String, String)>,
    modules: Vec<Module>,
    /// `(repo, path, inline module)` to namespace.
    module_of: HashMap<(String, String, String), ModIx>,
    python: HashMap<String, Vec<ModIx>>,
    /// `(repo, import path)` to package, for a repository's own and vendored packages.
    go: HashMap<(String, String), ModIx>,
    /// The same for everybody, or `None` once a second repository claims the path.
    go_shared: HashMap<String, Option<ModIx>>,
    rust: HashMap<(usize, String), ModIx>,
    crates: HashMap<String, Vec<(String, usize)>>,
    /// Per Cargo manifest, `(repo, directory)`: what its code calls each dependency, and
    /// the name that dependency has everywhere else.
    dependencies: HashMap<(String, String), HashMap<String, String>>,
    /// The manifest directory of each crate.
    crate_home: Vec<(String, String)>,
    /// `(type node, member)`.
    members: HashMap<(NodeIx, String), NodeIx>,
    /// Rust types whose impls live in another file: `(crate, type, member)`.
    crate_members: HashMap<(usize, String, String), Option<NodeIx>>,
    /// Class to the names of its bases, with the namespace to resolve them in.
    bases: HashMap<NodeIx, (ModIx, Vec<String>)>,
    /// The same, resolved.
    parents: HashMap<NodeIx, Vec<NodeIx>>,
    /// `(repo, language, method)`, or `None` once a second definition is seen.
    methods: HashMap<(String, Language, String), Option<NodeIx>>,
    values: Values,
    scripts: Scripts,
    /// TypeScript: values, and the types of the same name.
    twins: HashMap<NodeIx, NodeIx>,
    known_go_modules: BTreeSet<String>,
}

const MAX_HOPS: u32 = 16;

fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn dotted(prefix: &str, rest: &str) -> String {
    match (prefix.is_empty(), rest.is_empty()) {
        (true, _) => rest.to_string(),
        (_, true) => prefix.to_string(),
        _ => format!("{prefix}.{rest}"),
    }
}

impl Linker {
    fn is_vendored(&self, repo: &str, path: &str) -> bool {
        let mut at = parent_dir(path);
        while !at.is_empty() {
            if matches!(base_name(at), "node_modules" | "_vendor")
                || self.vendor_roots.contains(&(repo.to_string(), at.to_string()))
            {
                return true;
            }
            at = parent_dir(at);
        }
        false
    }

    /// Create every containment node.
    fn place(&mut self, files: &[&SourceFile], projects: &[&ProjectFile]) {
        for p in projects.iter().filter(|p| p.path.ends_with("vendor/modules.txt")) {
            self.vendor_roots.insert((p.repo.clone(), parent_dir(&p.path).to_string()));
        }
        // `cargo vendor` drops a checksum file into each package.
        for f in files.iter().filter(|f| base_name(&f.path) == ".cargo-checksum.json") {
            let root = parent_dir(parent_dir(&f.path));
            self.vendor_roots.insert((f.repo.clone(), root.to_string()));
        }
        for f in files {
            let dir = self.directory(&f.repo, parent_dir(&f.path));
            let vendored = self.is_vendored(&f.repo, &f.path);
            let outline = f.outline.as_deref();
            let blank = Node {
                repo: f.repo.clone(),
                path: f.path.clone(),
                qual: String::new(),
                name: base_name(&f.path).to_string(),
                kind: NodeKind::File,
                parent: Some(dir),
                language: outline.map(|o| o.language),
                start: 1,
                end: 1,
                tokens: 0,
                generated: outline.is_some_and(|o| o.generated),
                vendored,
                versions: BTreeSet::new(),
            };
            let base = self.graph.nodes.len() as NodeIx;
            let Some(o) = outline else {
                self.graph.add(blank);
                self.contain(dir, base);
                continue;
            };
            for (i, s) in o.symbols.iter().enumerate() {
                let parent = if i == 0 { dir } else { base + s.parent };
                self.graph.add(Node {
                    qual: s.qual.clone(),
                    name: if i == 0 { blank.name.clone() } else { s.name.clone() },
                    kind: s.kind,
                    parent: Some(parent),
                    start: s.start,
                    end: s.end,
                    tokens: s.tokens,
                    ..blank.clone()
                });
                self.contain(parent, base + i as u32);
            }
        }
    }

    fn contain(&mut self, parent: NodeIx, child: NodeIx) {
        self.graph.edges.observe(parent, child, EdgeKind::Contains, Provenance::Syntax);
    }

    fn directory(&mut self, repo: &str, path: &str) -> NodeIx {
        if let Some(ix) = self.graph.find(&node_id(repo, path, "")) {
            return ix;
        }
        let parent = (!path.is_empty()).then(|| self.directory(repo, parent_dir(path)));
        let vendored = self.is_vendored(repo, &format!("{path}/x"));
        let ix = self.graph.add(Node {
            repo: repo.to_string(),
            path: path.to_string(),
            qual: String::new(),
            name: if path.is_empty() { repo.to_string() } else { base_name(path).to_string() },
            kind: if path.is_empty() { NodeKind::Repo } else { NodeKind::Directory },
            parent,
            language: None,
            start: 0,
            end: 0,
            tokens: 0,
            generated: false,
            vendored,
            versions: BTreeSet::new(),
        });
        if let Some(parent) = parent {
            self.contain(parent, ix);
        }
        ix
    }

    /// What every crate calls its dependencies, workspace inheritance included.
    fn name_dependencies(&mut self, projects: &[&ProjectFile]) {
        let normal = |n: &str| Ecosystem::Crates.normalize(n);
        let manifests = || projects.iter().filter(|p| base_name(&p.path) == "Cargo.toml").copied();
        let mut renamed: HashMap<(&str, &str), &str> = HashMap::new();
        for p in manifests() {
            for package in &p.manifest.packages {
                if let Some(alias) = &package.alias {
                    renamed.entry((&p.repo, alias)).or_insert(&package.name);
                }
            }
        }
        for p in manifests() {
            let names = p.manifest.packages.iter().map(|package| {
                let known_as = package.alias.as_ref().unwrap_or(&package.name);
                let real = match renamed.get(&(p.repo.as_str(), package.name.as_str())) {
                    Some(real) if package.inherited => real,
                    _ => package.name.as_str(),
                };
                (normal(known_as), normal(real))
            });
            let home = (p.repo.clone(), parent_dir(&p.path).to_string());
            self.dependencies.insert(home, names.collect());
        }
    }

    /// External nodes and the dependency edges that manifests and lockfiles state.
    fn packages(&mut self, projects: &[&ProjectFile]) {
        // A package some indexed repository provides is code here, not an external.
        let provided: HashSet<(Ecosystem, String)> = projects
            .iter()
            .filter_map(|p| p.manifest.provides.clone().map(|n| (p.manifest.ecosystem, n)))
            .collect();
        let npm = script::named_packages(projects);
        for p in projects {
            let eco = p.manifest.ecosystem;
            if self.is_vendored(&p.repo, &p.path) && !p.path.ends_with("vendor/modules.txt") {
                continue;
            }
            let dir = parent_dir(&p.path);
            let dir = if p.path.ends_with("vendor/modules.txt") { parent_dir(dir) } else { dir };
            let from = self.directory(&p.repo, dir);
            for package in &p.manifest.packages {
                let mut package = package.clone();
                if package.inherited
                    && let Some(real) = self
                        .dependencies
                        .get(&(p.repo.clone(), dir.to_string()))
                        .and_then(|names| names.get(&eco.normalize(&package.name)))
                    && *real != eco.normalize(&package.name)
                {
                    package.name.clone_from(real);
                }
                if provided.contains(&(eco, eco.normalize(&package.name)))
                    || eco == Ecosystem::Npm
                        && !npm.contains(&(p.repo.clone(), package.name.clone()))
                {
                    continue;
                }
                if eco == Ecosystem::Go {
                    self.known_go_modules.insert(package.name.clone());
                }
                let ix = self.graph.external(eco, &package.name);
                if let Some(v) = &package.version {
                    self.graph.nodes[ix as usize].versions.insert(v.clone());
                }
                let provenance =
                    if package.vendored { Provenance::Vendor } else { Provenance::Lockfile };
                if package.direct {
                    self.graph.edges.observe(from, ix, EdgeKind::DependsOn, provenance);
                }
                for dep in &package.depends_on {
                    if !provided.contains(&(eco, eco.normalize(dep))) {
                        let to = self.graph.external(eco, dep);
                        self.graph.edges.observe(ix, to, EdgeKind::DependsOn, provenance);
                    }
                }
            }
        }
    }

    fn index_modules(&mut self, files: &[&SourceFile], projects: &[&ProjectFile]) {
        let packages: HashSet<(&str, &str)> = files
            .iter()
            .filter(|f| matches!(base_name(&f.path), "__init__.py" | "__init__.pyi"))
            .map(|f| (f.repo.as_str(), parent_dir(&f.path)))
            .collect();
        let mut go_mods: Vec<(&str, &str, &str)> = Vec::new();
        let mut crate_dirs: HashMap<(&str, &str), usize> = HashMap::new();
        for p in projects {
            let Some(name) = p.manifest.provides.as_deref() else { continue };
            let dir = parent_dir(&p.path);
            match p.manifest.ecosystem {
                Ecosystem::Go => go_mods.push((&p.repo, dir, name)),
                Ecosystem::Crates => {
                    let ix = crate_dirs.len();
                    crate_dirs.insert((&p.repo, dir), ix);
                    self.crate_home.push((p.repo.clone(), dir.to_string()));
                    self.crates.entry(name.to_string()).or_default().push((p.repo.clone(), ix));
                }
                Ecosystem::Pypi | Ecosystem::Npm => {}
            }
        }
        self.index_scripts(files, projects);
        let has_lib: HashSet<(&str, &str)> = files
            .iter()
            .filter_map(|f| f.path.strip_suffix("src/lib.rs").map(|d| (f.repo.as_str(), d)))
            .collect();

        // A directory can hold several Go packages, of which an import means one: not the
        // external tests in `x_test`, and `main` (say, a generator script) only if alone.
        let mut importable: HashMap<(&str, &str), (u8, &str)> = HashMap::new();
        for f in files {
            let Some(o) = f.outline.as_deref().filter(|o| o.language == Language::Go) else {
                continue;
            };
            let clause = o.package.as_deref().unwrap_or_default();
            let rank = match clause {
                _ if is_external_test(&f.path, clause) => continue,
                "" => 0,
                "main" => 1,
                _ => 2,
            };
            let best = importable.entry((&f.repo, parent_dir(&f.path))).or_insert((rank, clause));
            if rank > best.0 {
                *best = (rank, clause);
            }
        }

        for f in files {
            let Some(o) = f.outline.as_deref() else { continue };
            let file = self.graph.find(&node_id(&f.repo, &f.path, "")).expect("file was placed");
            match o.language {
                Language::Python => self.python_module(f, o, file, &packages),
                Language::Go => {
                    let clause = o.package.as_deref().unwrap_or_default();
                    let target = importable.get(&(f.repo.as_str(), parent_dir(&f.path)));
                    let is_target = target.is_some_and(|(_, name)| *name == clause);
                    self.go_module(f, o, file, &go_mods, is_target);
                }
                Language::Rust => self.rust_modules(f, o, file, &crate_dirs, &has_lib),
                _ => self.script_module(f, o, file),
            }
            for (i, s) in o.symbols.iter().enumerate().skip(1) {
                let ix = file + i as u32;
                let parent = o.symbols[s.parent as usize].kind;
                // `namespace x { function f() {} }`
                let nested = o.language.is_script() && parent == NodeKind::Module;
                if s.kind != NodeKind::Method && !nested {
                    continue;
                }
                self.members.entry((file + s.parent, s.name.clone())).or_insert(ix);
                // What an interface asks for is not one more method to choose from.
                if nested || parent == NodeKind::Interface {
                    continue;
                }
                self.methods
                    .entry((f.repo.clone(), family(o.language), s.name.clone()))
                    .and_modify(|m| *m = None)
                    .or_insert(Some(ix));
            }
        }
    }

    /// Go lets a type's methods live in any file of its package. Attach the ones declared
    /// away from their type once every file has been seen.
    fn adopt_go_methods(&mut self, files: &[&SourceFile]) {
        for f in files {
            let Some(o) = f.outline.as_deref().filter(|o| o.language == Language::Go) else {
                continue;
            };
            let key = (f.repo.clone(), f.path.clone(), String::new());
            let package = self.modules[self.module_of[&key]].package.expect("file scopes have one");
            let file = self.graph.find(&node_id(&f.repo, &f.path, "")).expect("file was placed");
            for (i, s) in o.symbols.iter().enumerate().filter(|(_, s)| s.parent == 0) {
                if let Some(owner) = &s.owner
                    && let Some(&ty) = self.modules[package].names.get(owner)
                {
                    self.members.entry((ty, s.name.clone())).or_insert(file + i as u32);
                }
            }
        }
    }

    /// An import without an alias binds the name in the package clause, which need not be
    /// the last part of the path.
    fn name_go_imports(&mut self) {
        for m in 0..self.modules.len() {
            let unnamed = std::mem::take(&mut self.modules[m].unnamed);
            let (known, guessed): (Vec<_>, Vec<_>) = unnamed
                .into_iter()
                .map(|i| {
                    let package = self.go_package(&self.modules[m].repo, &i.path);
                    (package.and_then(|p| self.modules[p].clause.clone()), i)
                })
                .partition(|(clause, _)| clause.is_some());
            // A guess never takes a name from a package that is known to have it.
            for (clause, import) in known.into_iter().chain(guessed) {
                let name = clause.unwrap_or_else(|| import.binds.clone());
                self.modules[m].imports.entry(name).or_insert(import);
            }
        }
    }

    fn go_package(&self, repo: &str, path: &str) -> Option<ModIx> {
        match self.go.get(&(repo.to_string(), path.to_string())) {
            Some(&own) => Some(own),
            None => *self.go_shared.get(path)?,
        }
    }

    fn module(&mut self, f: &SourceFile, inline: &str, module: Module) -> ModIx {
        let ix = self.modules.len();
        self.module_of.insert((f.repo.clone(), f.path.clone(), inline.to_string()), ix);
        self.modules.push(module);
        ix
    }

    fn take_imports(&mut self, module: ModIx, o: &Outline, inline: &str) {
        for i in o.imports.iter().filter(|i| i.module == inline && i.local.is_none()) {
            match i.binds.as_str() {
                "" => {}
                // `export { a }`
                name if i.path.is_empty() && i.member.as_deref() == Some(name) => {}
                "*" => self.modules[module].globs.push(i.clone()),
                _ if i.implied => self.modules[module].unnamed.push(i.clone()),
                name => {
                    let before = self.modules[module].imports.insert(name.to_string(), i.clone());
                    if let Some(before) = before.filter(|_| o.language == Language::Rust) {
                        self.modules[module].rivals.insert(name.to_string(), before);
                    }
                }
            }
        }
    }

    fn python_module(
        &mut self,
        f: &SourceFile,
        o: &Outline,
        file: NodeIx,
        packages: &HashSet<(&str, &str)>,
    ) {
        let stem = f.path.rsplit_once('.').map_or(f.path.as_str(), |(s, _)| s);
        let is_init = base_name(stem) == "__init__";
        let whole = if is_init { parent_dir(stem) } else { stem };
        // The import root is the first directory above that is not itself a package.
        let mut root = if is_init { parent_dir(whole) } else { parent_dir(stem) };
        while packages.contains(&(f.repo.as_str(), root)) && !root.is_empty() {
            root = parent_dir(root);
        }
        let name = whole.strip_prefix(root).unwrap_or(whole).trim_matches('/').replace('/', ".");
        let from_repo_root = whole.replace('/', ".");
        let package = if is_init {
            name.clone()
        } else {
            name.rsplit_once('.').map_or("", |(p, _)| p).to_string()
        };
        let mut names = HashMap::new();
        for (i, s) in o.symbols.iter().enumerate().skip(1).filter(|(_, s)| s.parent == 0) {
            names.entry(s.name.clone()).or_insert(file + i as u32);
        }
        let ix = self.module(
            f,
            "",
            Module {
                node: file,
                language: Some(Language::Python),
                repo: f.repo.clone(),
                path: package,
                names,
                ..Module::default()
            },
        );
        self.take_imports(ix, o, "");
        for (i, s) in o.symbols.iter().enumerate().filter(|(_, s)| s.kind == NodeKind::Type) {
            let bases: Vec<String> = s
                .refs
                .iter()
                .filter(|r| r.kind == RefKind::Implements)
                .map(|r| r.path.clone())
                .collect();
            self.bases.insert(file + i as u32, (ix, bases));
        }
        // A stub beside its implementation describes the same module.
        let stub = f.path.strip_suffix(".pyi").is_some_and(|stem| {
            self.module_of.contains_key(&(f.repo.clone(), format!("{stem}.py"), String::new()))
        });
        for n in BTreeSet::from([name, from_repo_root]) {
            if !n.is_empty() && !stub {
                self.python.entry(n).or_default().push(ix);
            }
        }
    }

    fn go_module(
        &mut self,
        f: &SourceFile,
        o: &Outline,
        file: NodeIx,
        mods: &[(&str, &str, &str)],
        importable: bool,
    ) {
        let dir = parent_dir(&f.path);
        let node = self.directory(&f.repo, dir);
        let clause = o.package.clone().unwrap_or_default();
        let key = (f.repo.clone(), format!("{dir}/"), clause);
        let ix = match self.module_of.get(&key) {
            Some(&ix) => ix,
            None => {
                let ix = self.modules.len();
                self.modules.push(Module {
                    node,
                    language: Some(Language::Go),
                    repo: f.repo.clone(),
                    clause: o.package.clone(),
                    ..Module::default()
                });
                self.module_of.insert(key, ix);
                let vendored = self.vendor_roots.iter().find_map(|(r, root)| {
                    (r == &f.repo)
                        .then(|| dir.strip_prefix(root.as_str())?.strip_prefix('/'))
                        .flatten()
                });
                if !importable {
                    // Nothing outside can refer to it.
                } else if let Some(path) = vendored {
                    self.go.insert((f.repo.clone(), path.to_string()), ix);
                } else {
                    let owner = mods
                        .iter()
                        .filter(|(r, d, _)| {
                            *r == f.repo
                                && (d.is_empty() || dir == *d || dir.starts_with(&format!("{d}/")))
                        })
                        .max_by_key(|(_, d, _)| d.len());
                    if let Some((_, d, name)) = owner {
                        let rest = dir[d.len()..].trim_start_matches('/');
                        let path = if rest.is_empty() {
                            name.to_string()
                        } else {
                            format!("{name}/{rest}")
                        };
                        self.go_shared
                            .entry(path.clone())
                            .and_modify(|claimed| *claimed = None)
                            .or_insert(Some(ix));
                        self.go.entry((f.repo.clone(), path)).or_insert(ix);
                    }
                }
                ix
            }
        };
        for (i, s) in o.symbols.iter().enumerate().skip(1) {
            if s.owner.is_none() {
                self.modules[ix].names.entry(s.name.clone()).or_insert(file + i as u32);
            }
        }
        // Imports are per file in Go, so each file gets a scope that falls back to its package.
        let scope = self.module(
            f,
            "",
            Module {
                node: file,
                language: Some(Language::Go),
                repo: f.repo.clone(),
                package: Some(ix),
                ..Module::default()
            },
        );
        self.take_imports(scope, o, "");
    }

    fn rust_modules<'a>(
        &mut self,
        f: &'a SourceFile,
        o: &Outline,
        file: NodeIx,
        crate_dirs: &HashMap<(&'a str, &'a str), usize>,
        has_lib: &HashSet<(&str, &str)>,
    ) {
        // Nearest manifest, or a private crate for loose files.
        let mut dir = parent_dir(&f.path);
        let krate = loop {
            if let Some(&k) = crate_dirs.get(&(f.repo.as_str(), dir)) {
                break k;
            }
            if dir.is_empty() {
                break usize::MAX;
            }
            dir = parent_dir(dir);
        };
        let inside = f.path[dir.len()..].trim_start_matches('/');
        let stem = inside.strip_suffix(".rs").unwrap_or(inside);
        let (root, path, registered) = match stem.split_once('/') {
            Some(("src", "lib")) => (String::new(), String::new(), true),
            Some(("src", "main")) => {
                let prefix = &f.path[..f.path.len() - "src/main.rs".len()];
                (String::new(), String::new(), !has_lib.contains(&(f.repo.as_str(), prefix)))
            }
            Some(("src", rest)) => {
                let rest = rest.strip_suffix("/mod").unwrap_or(rest).replace('/', ".");
                match rest.strip_prefix("bin.") {
                    Some(bin) if !bin.contains('.') => ("bin".into(), "bin".into(), false),
                    _ => (String::new(), rest, true),
                }
            }
            Some((top, rest)) => {
                // Each file in `tests` is a crate, and what is below it are their modules.
                let inside = rest.strip_suffix("/mod").or(rest.contains('/').then_some(rest));
                match inside {
                    Some(r) => (top.into(), dotted(top, &r.replace('/', ".")), true),
                    None => (top.into(), top.into(), false),
                }
            }
            None => (String::new(), String::new(), false),
        };

        // One namespace for the file and one per inline module.
        let inline: Vec<(usize, &str)> = std::iter::once((0, ""))
            .chain(
                o.symbols
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.kind == NodeKind::Module)
                    .map(|(i, s)| (i, s.qual.as_str())),
            )
            .collect();
        for (at, qual) in inline {
            let mut names = HashMap::new();
            for (i, s) in o.symbols.iter().enumerate().skip(1) {
                if s.parent as usize == at && s.owner.is_none() {
                    names.entry(s.name.clone()).or_insert(file + i as u32);
                }
            }
            let path = dotted(&path, qual);
            let ix = self.module(
                f,
                qual,
                Module {
                    node: file + at as u32,
                    language: Some(Language::Rust),
                    repo: f.repo.clone(),
                    krate,
                    path: path.clone(),
                    root: root.clone(),
                    names,
                    ..Module::default()
                },
            );
            self.take_imports(ix, o, qual);
            if registered && krate != usize::MAX {
                self.rust.entry((krate, path)).or_insert(ix);
            }
        }
        for (i, s) in o.symbols.iter().enumerate() {
            // Traits lend their default methods to what implements them.
            let bases: Vec<String> = s
                .refs
                .iter()
                .filter(|r| r.kind == RefKind::Implements)
                .map(|r| r.path.clone())
                .collect();
            let scope = (f.repo.clone(), f.path.clone(), enclosing_module(o, i).to_string());
            if let (false, Some(&m)) = (bases.is_empty(), self.module_of.get(&scope)) {
                self.bases.insert(file + i as u32, (m, bases));
            }
            if let (Some(owner), true) = (&s.owner, krate != usize::MAX) {
                self.crate_members
                    .entry((krate, owner.clone(), s.name.clone()))
                    .and_modify(|m| *m = None)
                    .or_insert(Some(file + i as u32));
            }
        }
    }

    // ---- resolution ----

    fn resolve_all(&mut self, files: &[&SourceFile]) {
        for f in files {
            let Some(o) = f.outline.as_deref() else { continue };
            let file = self.graph.find(&node_id(&f.repo, &f.path, "")).expect("file was placed");
            let scope = |inline: &str| (f.repo.clone(), f.path.clone(), inline.to_string());

            for import in &o.imports {
                let Some(&m) = self.module_of.get(&scope(&import.module)) else { continue };
                let target = match self.follow(m, import, &[], 0) {
                    Some(Hit::Module(t)) => self.modules[t].node,
                    Some(Hit::Node(n)) => self.file_of(n),
                    None => match self.package_of(o.language, &import.path, m) {
                        Some(ext) => ext,
                        None => continue,
                    },
                };
                if target != file {
                    self.edge(file, target, EdgeKind::Imports, false);
                }
            }

            for (i, s) in o.symbols.iter().enumerate() {
                let from = file + i as u32;
                let in_module = if s.kind == NodeKind::Module {
                    s.qual.as_str()
                } else {
                    enclosing_module(o, i)
                };
                let Some(&m) = self.module_of.get(&scope(in_module)) else { continue };
                for r in &s.refs {
                    let Some((mut to, inferred)) = self.resolve_ref(m, o, file, i, r) else {
                        continue;
                    };
                    if r.is_type {
                        to = self.twins.get(&to).copied().unwrap_or(to);
                    }
                    if to == from || to == file && i == 0 {
                        continue;
                    }
                    let kind = match r.kind {
                        RefKind::Use => EdgeKind::References,
                        RefKind::Call => EdgeKind::Calls,
                        RefKind::Implements => EdgeKind::Implements,
                    };
                    for _ in 0..r.count.min(1000) {
                        self.edge(from, to, kind, inferred);
                    }
                }
            }
        }
    }

    fn edge(&mut self, from: NodeIx, to: NodeIx, kind: EdgeKind, inferred: bool) {
        let target = self.graph.node(to);
        let provenance = match () {
            _ if inferred => Provenance::Inferred,
            _ if target.vendored => Provenance::Vendor,
            _ if target.kind == NodeKind::External && !target.versions.is_empty() => {
                Provenance::Lockfile
            }
            _ => Provenance::Syntax,
        };
        self.graph.edges.observe(from, to, kind, provenance);
    }

    fn file_of(&self, mut n: NodeIx) -> NodeIx {
        while !matches!(
            self.graph.node(n).kind,
            NodeKind::File | NodeKind::Directory | NodeKind::Repo | NodeKind::External
        ) {
            n = self.graph.node(n).parent.expect("symbols have parents");
        }
        n
    }

    /// The target of one mention, and whether it is a guess.
    fn resolve_ref(
        &mut self,
        m: ModIx,
        o: &Outline,
        file: NodeIx,
        symbol: usize,
        r: &Ref,
    ) -> Option<(NodeIx, bool)> {
        let language = o.language;
        let path = r.path.as_str();
        let scope = Scope { module: m, symbol: file + symbol as u32 };
        if let Some(method) = path.strip_prefix('.') {
            let known = r.on.as_ref().and_then(|on| self.method_on(scope, on, method));
            return match known {
                Some(found) => found.map(|n| (n, false)),
                None if r.kind != RefKind::Call => None,
                None => self.guess(m, language, method).map(|n| (n, true)),
            };
        }
        let s = &o.symbols[symbol];
        if let (Some(member), Some(owner)) = (path.strip_prefix("self."), &s.owner) {
            let home = self.owner_type(m, file + s.parent, owner);
            let found = home.and_then(|t| self.method(t, member)).or_else(|| {
                let key = (self.modules[m].krate, owner.clone(), member.to_string());
                (language == Language::Rust)
                    .then(|| self.crate_members.get(&key).copied().flatten())
                    .flatten()
            });
            if let Some(n) = found {
                return Some((n, false));
            }
            // A mixin can call what only the class it is mixed into has.
            return (r.kind == RefKind::Call)
                .then(|| self.guess(m, language, member))?
                .map(|n| (n, true));
        }
        if let (Some(member), Some(ty)) = (path.strip_prefix("super."), self.own_type(scope.symbol))
            && language != Language::Rust
        {
            return self.inherited(ty, member).map(|n| (n, false));
        }
        let parts: Vec<&str> = path.split('.').collect();
        // `config.client.get()`, through what `client` holds.
        if let Some((value, name)) = path.rsplit_once('.')
            && let Some(thing) = self.named(scope, value, 0)
            && let Some(Some(n)) = self.member_of(thing, name)
        {
            return Some((n, false));
        }
        // An import inside this very function comes before anything outside it.
        let mut local = o.imports.iter().filter(|i| i.local == Some(symbol as u32));
        if let Some(import) = local.clone().rfind(|i| i.binds == parts[0]) {
            let node = match self.follow(m, import, &parts[1..], 0) {
                Some(Hit::Node(n)) => Some(n),
                Some(Hit::Module(t)) => Some(self.modules[t].node),
                None => self.package_of(language, &import.path, m),
            };
            return node.map(|n| (n, false));
        }
        let hit = self.lookup(m, &parts, 0).or_else(|| {
            local.find_map(|glob| {
                let inside = glob.binds == "*";
                match inside.then(|| self.follow(m, glob, &[], 0))?? {
                    Hit::Module(t) if t != m => self.lookup(t, &parts, 1),
                    _ => None,
                }
            })
        });
        match hit.or_else(|| self.undeclared_crate(m, &parts)) {
            Some(Hit::Node(n)) => Some((n, false)),
            Some(Hit::Module(t)) => Some((self.modules[t].node, false)),
            None => {
                // `requests.get()`: the head is imported from outside.
                let head = parts[0];
                let scope = &self.modules[m];
                let from = match scope.imports.get(head) {
                    Some(i) => i.path.clone(),
                    // Rust paths may name a crate without importing it.
                    None if language == Language::Rust && parts.len() > 1 => {
                        self.dependency(m, head).unwrap_or(head).to_string()
                    }
                    None => return None,
                };
                self.package_of(language, &from, m).map(|n| (n, false))
            }
        }
    }

    /// `dep::work()` with no `use` in sight. Taken only when the manifest lists `dep`, or it
    /// is this package's own library: a dotted path could also start with a value.
    fn undeclared_crate(&self, m: ModIx, parts: &[&str]) -> Option<Hit> {
        let module = &self.modules[m];
        if module.language != Some(Language::Rust) || parts.len() < 2 {
            return None;
        }
        let krate = match self.dependency(m, parts[0]) {
            Some(real) => self.crate_named(real, &module.repo)?,
            None => self.crate_named(parts[0], &module.repo).filter(|&k| k == module.krate)?,
        };
        let root = *self.rust.get(&(krate, String::new()))?;
        self.lookup(root, &parts[1..], 1)
    }

    /// The real name of what a module's crate calls `name`, if its manifest lists it.
    fn dependency(&self, m: ModIx, name: &str) -> Option<&str> {
        let home = self.crate_home.get(self.modules[m].krate)?;
        self.dependencies.get(home)?.get(name).map(String::as_str)
    }

    fn owner_type(&self, m: ModIx, parent: NodeIx, owner: &str) -> Option<NodeIx> {
        if self.graph.node(parent).name == owner {
            return Some(parent);
        }
        match self.lookup(m, &[owner], 0) {
            Some(Hit::Node(n)) => Some(n),
            _ => None,
        }
    }

    /// Resolve a path starting from the names visible in a namespace. Globs come last, and each
    /// module is asked once, however many of them lead to it.
    fn lookup(&self, m: ModIx, parts: &[&str], hops: u32) -> Option<Hit> {
        let found = self.without_globs(m, parts, hops);
        if found.is_some() || parts.is_empty() || self.modules[m].through.is_empty() {
            return found;
        }
        if self.modules[m].language.is_some_and(Language::is_script) {
            return self.modules[m].through.iter().find_map(|&t| self.exported(t, parts, hops + 1));
        }
        // Anchored paths say themselves where to look.
        if matches!(parts[0], "crate" | "self" | "super") {
            return None;
        }
        self.beyond(m, |t| self.without_globs(t, parts, hops + 1))
    }

    /// The first answer from the modules that the globs of `m` lead to, near ones first.
    fn beyond<T>(&self, m: ModIx, ask: impl Fn(ModIx) -> Option<T>) -> Option<T> {
        let mut asked: HashSet<ModIx> = HashSet::from([m]);
        let mut next: Vec<ModIx> = self.modules[m].through.iter().rev().copied().collect();
        while let Some(m) = next.pop() {
            if !asked.insert(m) {
                continue;
            }
            if let Some(found) = ask(m) {
                return Some(found);
            }
            next.extend(self.modules[m].through.iter().rev());
        }
        None
    }

    fn without_globs(&self, m: ModIx, parts: &[&str], hops: u32) -> Option<Hit> {
        if hops > MAX_HOPS {
            return None;
        }
        let Some((&head, rest)) = parts.split_first() else { return Some(Hit::Module(m)) };
        let module = &self.modules[m];
        if module.language == Some(Language::Rust)
            && let Some(hit) = self.rust_anchor(m, parts, hops)
        {
            return hit;
        }
        // An inline `mod x { .. }` is both a symbol and a namespace to go on into, and a function
        // can have the name of a module.
        let inline = |n: NodeIx| {
            use NodeKind::{Constant, Function, Macro, Module};
            let kind = self.graph.node(n).kind;
            let within = !rest.is_empty() && matches!(kind, Module | Function | Macro | Constant);
            within.then(|| self.child(m, head)).flatten()
        };
        if let Some(&n) = module.names.get(head)
            && inline(n).is_none()
        {
            return Some(Hit::Node(self.descend(n, rest)));
        }
        if let Some(child) = self.child(m, head) {
            return self.lookup(child, rest, hops + 1);
        }
        if let Some(import) = module.imports.get(head)
            && let Some(hit) = self.follow(m, import, rest, hops + 1)
        {
            // `use a::Load` for a trait and `use a_macros::Load` for what derives it.
            let settled = |hit| match hit {
                Hit::Node(n) => self.graph.node(n).name != *parts.last().unwrap_or(&head),
                Hit::Module(_) => false,
            };
            let rival = module.rivals.get(head).filter(|_| settled(hit));
            let rival = rival.and_then(|r| self.follow(m, r, rest, hops + 1));
            return Some(rival.filter(|&r| !settled(r)).unwrap_or(hit));
        }
        if let Some(package) = module.package
            && let Some(&n) = self.modules[package].names.get(head)
        {
            return Some(Hit::Node(self.descend(n, rest)));
        }
        None
    }

    /// Where the globs of every module lead. What one brings in can be what the next one's path
    /// begins with, so this goes on until nothing new turns up.
    fn find_globs(&mut self) {
        let with: Vec<ModIx> =
            (0..self.modules.len()).filter(|&m| !self.modules[m].globs.is_empty()).collect();
        for _ in 0..MAX_HOPS {
            let lead = |&m: &ModIx| -> Vec<ModIx> {
                let globs = self.modules[m].globs.iter();
                globs
                    .filter_map(|glob| match self.follow(m, glob, &[], 0)? {
                        Hit::Module(target) => Some(target).filter(|&t| t != m),
                        Hit::Node(_) => None,
                    })
                    .collect()
            };
            let found: Vec<Vec<ModIx>> = with.iter().map(lead).collect();
            let mut changed = false;
            for (&m, targets) in with.iter().zip(found) {
                changed |= self.modules[m].through != targets;
                self.modules[m].through = targets;
            }
            if !changed {
                break;
            }
        }
    }

    /// `Type::member`; settles for the type when the member is not a symbol (a variant, an
    /// inherited or derived method).
    fn descend(&self, n: NodeIx, rest: &[&str]) -> NodeIx {
        match rest.first() {
            Some(member) => self.method(n, member).unwrap_or(n),
            None => n,
        }
    }

    /// Rust: a method in an `impl` that is not in the file of its type.
    fn elsewhere(&self, ty: NodeIx, member: &str) -> Option<NodeIx> {
        let node = self.graph.node(ty);
        if node.language != Some(Language::Rust) {
            return None;
        }
        let file = (node.repo.clone(), node.path.clone(), String::new());
        let krate = self.modules[*self.module_of.get(&file)?].krate;
        *self.crate_members.get(&(krate, node.name.clone(), member.to_string()))?
    }

    /// Paths beginning `crate`, `self` or `super`. `None` when the path is not anchored.
    fn rust_anchor(&self, m: ModIx, parts: &[&str], hops: u32) -> Option<Option<Hit>> {
        let module = &self.modules[m];
        let mut path = module.path.clone();
        let mut rest = parts;
        match parts[0] {
            "crate" => {
                path = module.root.clone();
                rest = &parts[1..];
            }
            "self" => rest = &parts[1..],
            "super" => {
                while rest.first() == Some(&"super") {
                    path = path.rsplit_once('.').map_or(String::new(), |(p, _)| p.to_string());
                    rest = &rest[1..];
                }
            }
            _ => return None,
        }
        let target = if path == module.path {
            Some(m)
        } else {
            self.rust.get(&(module.krate, path.clone())).copied().or_else(|| {
                // An inline module inside a file that is not registered under its path,
                // such as `mod tests` in main.rs.
                let node = self.graph.node(module.node);
                let file = (node.repo.clone(), node.path.clone(), String::new());
                self.module_of.get(&file).copied().filter(|&f| self.modules[f].path == path)
            })
        };
        Some(target.and_then(|t| self.lookup(t, rest, hops + 1)))
    }

    /// `mod name { .. }` in the very file that `m` is in.
    fn inline(&self, m: ModIx, name: &str) -> Option<ModIx> {
        let node = self.graph.node(self.modules[m].node);
        let key = (node.repo.clone(), node.path.clone(), dotted(&node.qual, name));
        self.module_of.get(&key).copied()
    }

    fn child(&self, m: ModIx, name: &str) -> Option<ModIx> {
        let module = &self.modules[m];
        match module.language? {
            Language::Rust => self
                .inline(m, name)
                .or_else(|| self.rust.get(&(module.krate, dotted(&module.path, name))).copied()),
            // Submodules are attributes of a package.
            Language::Python if self.graph.node(module.node).name.starts_with("__init__.") => {
                self.python_named(&dotted(&module.path, name), &module.repo)
            }
            _ => None,
        }
    }

    /// Where an import leads, continuing into `rest`.
    fn follow(&self, m: ModIx, import: &Import, rest: &[&str], hops: u32) -> Option<Hit> {
        if hops > MAX_HOPS {
            return None;
        }
        let module = &self.modules[m];
        match module.language? {
            Language::Go => {
                let package = self.go_package(&module.repo, &import.path)?;
                self.lookup(package, rest, hops + 1)
            }
            Language::Python => {
                let level = import.path.len() - import.path.trim_start_matches('.').len();
                let tail = &import.path[level..];
                let full = if level == 0 {
                    tail.to_string()
                } else {
                    let mut base = module.path.as_str();
                    for _ in 1..level {
                        base = base.rsplit_once('.').map_or("", |(p, _)| p);
                    }
                    dotted(base, tail)
                };
                let parts: Vec<&str> =
                    full.split('.').filter(|p| !p.is_empty()).chain(rest.iter().copied()).collect();
                // The longest prefix that is a module wins; what follows is looked up in it.
                for cut in (1..=parts.len()).rev() {
                    if let Some(t) = self.python_named(&parts[..cut].join("."), &module.repo) {
                        if t == m && cut == parts.len() && !rest.is_empty() {
                            return None;
                        }
                        return self.lookup(t, &parts[cut..], hops + 1);
                    }
                }
                None
            }
            Language::Rust => {
                let parts: Vec<&str> = import.path.split('.').chain(rest.iter().copied()).collect();
                if let Some(hit) = self.rust_anchor(m, &parts, hops) {
                    return hit;
                }
                if let Some(child) = self.child(m, parts[0]) {
                    return self.lookup(child, &parts[1..], hops + 1);
                }
                let same_as_bound = import.binds == parts[0];
                if let Some(&n) = module.names.get(parts[0])
                    && !same_as_bound
                {
                    return Some(Hit::Node(self.descend(n, &parts[1..])));
                }
                let real = self.dependency(m, parts[0]).unwrap_or(parts[0]);
                let krate = self.crate_named(real, &module.repo)?;
                let root = *self.rust.get(&(krate, String::new()))?;
                self.lookup(root, &parts[1..], hops + 1)
            }
            _ => self.follow_script(m, import, rest, hops),
        }
    }

    fn python_named(&self, name: &str, repo: &str) -> Option<ModIx> {
        prefer(self.python.get(name)?, |&m| self.modules[m].repo == repo).copied()
    }

    fn crate_named(&self, name: &str, repo: &str) -> Option<usize> {
        prefer(self.crates.get(name)?, |(r, _)| r == repo).map(|&(_, k)| k)
    }

    /// The external package an unresolved import must come from.
    fn package_of(&mut self, language: Language, path: &str, m: ModIx) -> Option<NodeIx> {
        if language.is_script() {
            return self.script_package(path);
        }
        let head = match language {
            Language::Go => path,
            _ => path.split('.').next().unwrap_or(path),
        };
        if head.is_empty() || stdlib::contains(language, head) {
            return None;
        }
        match language {
            Language::Go => {
                // Longest locked module that contains the package.
                let known = self
                    .known_go_modules
                    .iter()
                    .filter(|k| {
                        path == k.as_str()
                            || path.strip_prefix(k.as_str()).is_some_and(|r| r.starts_with('/'))
                    })
                    .max_by_key(|k| k.len())
                    .cloned();
                Some(self.graph.external(Ecosystem::Go, known.as_deref().unwrap_or(path)))
            }
            Language::Python => {
                // Local modules that failed to resolve further are not packages.
                if self.python.contains_key(head) {
                    return None;
                }
                Some(self.graph.external(Ecosystem::Pypi, head))
            }
            Language::Rust => {
                let local = matches!(head, "crate" | "self" | "super" | "Self")
                    || self.crates.contains_key(head)
                    || self.child(m, head).is_some()
                    || self.modules[m].names.contains_key(head);
                if local {
                    return None;
                }
                // Without a `use`, only a name some manifest lists is known to be a crate.
                let real = self.dependency(m, head).unwrap_or(head);
                let id = node_id("ext/crates", real, "");
                self.graph.find(&id)
            }
            _ => None,
        }
    }
}

fn enclosing_module(o: &Outline, mut i: usize) -> &str {
    while i != 0 {
        i = o.symbols[i].parent as usize;
        if o.symbols[i].kind == NodeKind::Module {
            return &o.symbols[i].qual;
        }
    }
    ""
}

/// Method names that say too little to be matched without knowing the receiver's type.
pub fn too_common(name: &str) -> bool {
    name.len() < 3 || stdlib::COMMON_METHODS.contains(&name)
}

/// The only candidate in the same repository, or failing any there, the only one at all.
/// Ambiguity resolves to nothing rather than to a coin toss.
fn prefer<T>(all: &[T], local: impl Fn(&T) -> bool) -> Option<&T> {
    let mut near = all.iter().filter(|t| local(t));
    match (near.next(), near.next(), all) {
        (Some(one), None, _) => Some(one),
        (None, _, [one]) => Some(one),
        _ => None,
    }
}

/// Go: `package x_test` beside `package x` is a package of its own that nobody can import.
fn is_external_test(path: &str, clause: &str) -> bool {
    clause.ends_with("_test") && path.ends_with("_test.go")
}
