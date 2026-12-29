//! What a source file says it uses, read line by line.
//!
//! [`outline`](crate::outline) reads three languages fully. This reads more of them, only as
//! far as their imports and the names of the services they serve or call: enough to say which
//! part of a codebase needs which other part. [`Index`] turns an import into a file or
//! directory in git, or into nothing when it is somebody else's.

use crate::classify::{file_name, parent};
use crate::deploy::join;
use crate::manifest::Ecosystem;
use crate::outline::Language;
use crate::stdlib;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tongue {
    Go,
    Python,
    Rust,
    /// JavaScript, TypeScript and the formats that embed them.
    Script,
    /// Java, Kotlin and Scala.
    Jvm,
    /// C, C++ and what is written like them.
    C,
}

impl Tongue {
    pub fn of(path: &str) -> Option<Tongue> {
        let name = file_name(path);
        Some(match name.rsplit_once('.')?.1 {
            "go" => Tongue::Go,
            "py" | "pyi" | "pyx" => Tongue::Python,
            "rs" => Tongue::Rust,
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" => {
                Tongue::Script
            }
            "java" | "kt" | "scala" => Tongue::Jvm,
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "cu" | "cuh" => Tongue::C,
            _ => return None,
        })
    }
}

/// `(what is imported, line)`. Python names what it takes from a module as part of the path:
/// `from a import b` is `a.b`, which may be a module or something in one.
pub fn imports(path: &str, text: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    match Tongue::of(path) {
        Some(Tongue::Go) => go(text, &mut out),
        Some(Tongue::Python) => python(text, &mut out),
        Some(Tongue::Rust) => rust(text, &mut out),
        Some(Tongue::Script) => script(text, &mut out),
        Some(Tongue::Jvm) => jvm(text, &mut out),
        Some(Tongue::C) => c(text, &mut out),
        None => {}
    }
    out
}

fn numbered(text: &str) -> impl Iterator<Item = (u32, &str)> {
    text.lines().enumerate().map(|(i, l)| (i as u32 + 1, l))
}

fn go(text: &str, out: &mut Vec<(String, u32)>) {
    let mut block = false;
    for (n, line) in numbered(text) {
        let line = line.trim();
        let spec = match line.strip_prefix("import") {
            Some(rest) if !block && rest.trim_start().starts_with('(') => {
                block = true;
                rest.trim_start().trim_start_matches('(')
            }
            Some(rest) if !block && rest.starts_with([' ', '"', '\t']) => rest,
            _ if block => line,
            // Imports come before everything else.
            _ if ["func ", "type ", "var ", "const "].iter().any(|k| line.starts_with(k)) => break,
            _ => continue,
        };
        if block && spec.starts_with(')') {
            block = false;
            continue;
        }
        if spec.starts_with("//") {
            continue;
        }
        if let Some(path) = quoted(spec) {
            out.push((path.to_string(), n));
        }
    }
}

/// The first text in quotes of any kind.
fn quoted(text: &str) -> Option<&str> {
    let start = text.find(['"', '\'', '`'])?;
    let quote = text[start..].chars().next()?;
    let rest = &text[start + 1..];
    Some(&rest[..rest.find(quote)?])
}

fn python(text: &str, out: &mut Vec<(String, u32)>) {
    let mut doc: Option<&str> = None;
    // `from x import (` goes on until the bracket closes.
    let mut open: Option<(String, u32)> = None;
    let mut taken = |module: &str, names: &str, line: u32| {
        let names = names.split('#').next().unwrap_or_default();
        for name in names.split(',') {
            let name = name.split_whitespace().next().unwrap_or_default();
            let name = name.trim_matches(['(', ')', '\\']);
            if name.is_empty() {
                continue;
            }
            let dot = if module.ends_with('.') { "" } else { "." };
            out.push(match name {
                "*" => (module.to_string(), line),
                _ => (format!("{module}{dot}{name}"), line),
            });
        }
    };
    for (n, line) in numbered(text) {
        if let Some(quote) = doc {
            if line.contains(quote) {
                doc = None;
            }
            continue;
        }
        if let Some((module, _)) = &open {
            taken(module, line, n);
            if line.contains(')') {
                open = None;
            }
            continue;
        }
        let trimmed = line.trim();
        for quote in ["\"\"\"", "'''"] {
            if line.matches(quote).count() % 2 == 1 && doc.is_none() {
                doc = Some(quote);
            }
        }
        if let Some(rest) = trimmed.strip_prefix("import ") {
            for part in rest.split('#').next().unwrap_or_default().split(',') {
                let module = part.split_whitespace().next().unwrap_or_default();
                if is_path(module, '.') {
                    taken(module, "*", n);
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("from ") {
            let Some((module, names)) = rest.split_once(" import") else { continue };
            let module = module.trim();
            if !is_path(module.trim_start_matches('.'), '.') && !module.starts_with('.') {
                continue;
            }
            taken(module, names, n);
            if names.contains('(') && !names.contains(')') {
                open = Some((module.to_string(), n));
            }
        }
    }
}

fn last_word(text: &str, word: impl Fn(char) -> bool) -> &str {
    &text[text.trim_end_matches(word).len()..]
}

/// Words joined by `separator`.
fn is_path(text: &str, separator: char) -> bool {
    !text.is_empty()
        && text.split(separator).all(|w| {
            w.starts_with(|c: char| c.is_alphabetic() || c == '_')
                && w.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
}

fn rust(text: &str, out: &mut Vec<(String, u32)>) {
    for (n, line) in numbered(text) {
        let line = line.trim_start();
        let line = line.strip_prefix("pub ").unwrap_or(line);
        let line = line.strip_prefix("pub(crate) ").unwrap_or(line);
        if let Some(rest) = line.strip_prefix("use ") {
            let rest = rest.trim_start_matches("::");
            // `use a::{b::c, d}` as far as one line goes.
            let (head, group) = match rest.split_once('{') {
                Some((head, group)) => (head, Some(group)),
                None => (rest, None),
            };
            let clean = |p: &str| {
                let p = p.split([';', ',', ' ', '}', '*']).next().unwrap_or_default();
                p.trim_end_matches("::").to_string()
            };
            match group {
                Some(group) if head.trim_end_matches("::") == "crate" => {
                    let names = group.split(',').map(|g| clean(g.trim()));
                    out.extend(names.filter(|g| !g.is_empty()).map(|g| (format!("crate::{g}"), n)));
                }
                _ => out.push((clean(head), n)),
            }
            continue;
        }
        // Paths written out in the middle of code. A crate is used without any `use`.
        for (at, _) in line.match_indices("::") {
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            let head = last_word(&line[..at], word);
            let start = at - head.len();
            let path_goes_on = line[..start].ends_with("::");
            if !path_goes_on && head.starts_with(|c: char| c.is_ascii_lowercase()) {
                let tail: String = line[at + 2..].chars().take_while(|c| word(*c)).collect();
                match head {
                    "std" | "core" | "alloc" | "self" | "super" => {}
                    "crate" if !tail.is_empty() => out.push((format!("crate::{tail}"), n)),
                    "crate" => {}
                    _ => out.push((head.to_string(), n)),
                }
            }
        }
    }
    out.sort();
    out.dedup_by(|a, b| a.0 == b.0);
    out.sort_by_key(|(_, n)| *n);
}

fn script(text: &str, out: &mut Vec<(String, u32)>) {
    // `import {` may be lines above its `from`.
    for (n, line) in numbered(text) {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with('*') {
            continue;
        }
        let from = if let Some(rest) = trimmed.strip_prefix("import ") {
            match rest.rfind(" from ") {
                Some(i) => Some(&rest[i + 6..]),
                None if rest.trim_start().starts_with(['"', '\'']) => Some(rest),
                None => None,
            }
        } else if trimmed.starts_with('}') || trimmed.starts_with("export ") {
            trimmed
                .rfind("} from ")
                .map(|i| &trimmed[i + 7..])
                .or_else(|| trimmed.strip_prefix("export * from "))
        } else {
            None
        };
        let calls = ["require(", "import("].iter().filter_map(|c| {
            let at = line.find(c)?;
            let word = line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.');
            (!word).then(|| &line[at + c.len()..])
        });
        for rest in from.into_iter().chain(calls) {
            let rest = rest.trim_start();
            if rest.starts_with(['"', '\''])
                && let Some(path) = quoted(rest)
                && !path.is_empty()
            {
                out.push((path.to_string(), n));
            }
        }
    }
}

fn jvm(text: &str, out: &mut Vec<(String, u32)>) {
    for (n, line) in numbered(text) {
        let Some(rest) = line.trim_start().strip_prefix("import ") else { continue };
        let rest = rest.trim_start().strip_prefix("static ").unwrap_or(rest);
        // Scala: `import a.b.{C, D}`.
        if let Some((head, group)) = rest.split_once(".{") {
            for name in group.split(['}', ',']).map(str::trim).filter(|g| is_path(g, '.')) {
                out.push((format!("{}.{name}", head.trim()), n));
            }
            continue;
        }
        let name = rest.split([';', ' ']).next().unwrap_or_default();
        out.push((name.trim_end_matches(".*").trim_end_matches("._").to_string(), n));
    }
}

fn c(text: &str, out: &mut Vec<(String, u32)>) {
    for (n, line) in numbered(text) {
        let Some(rest) = line.trim_start().strip_prefix('#') else { continue };
        let Some(rest) = rest.trim_start().strip_prefix("include") else { continue };
        let rest = rest.trim_start();
        let path = match rest.strip_prefix('<') {
            Some(system) => system.split('>').next(),
            None => quoted(rest),
        };
        out.extend(path.map(|p| (p.to_string(), n)));
    }
}

/// Files of all repositories by the names under which code imports them.
#[derive(Default)]
pub struct Index {
    files: Vec<HashSet<String>>,
    dirs: Vec<HashSet<String>>,
    /// Go module path, repository, directory. Longest path first.
    modules: Vec<(String, usize, String)>,
    /// Python: dotted name to where it is, and the directory it is imported from.
    python: HashMap<String, Vec<(usize, String, String)>>,
    /// Python: directories that install as packages, by repository.
    installed: HashSet<(usize, String)>,
    jvm: HashMap<String, Vec<(usize, String)>>,
    /// C: what follows `include/`, which build files put on the search path.
    headers: HashMap<String, Vec<(usize, String)>>,
    crates: HashMap<String, Vec<(usize, String)>>,
    /// By the directory of a `Cargo.toml`: what its code calls each crate it depends on.
    cargo: HashMap<(usize, String), HashMap<String, Dependency>>,
    workspaces: HashMap<(usize, String), HashMap<String, Dependency>>,
    /// npm package name to directory.
    npm: HashMap<String, Vec<(usize, String)>>,
    /// `compilerOptions.paths`: repository, directory it holds for, prefix, targets.
    aliases: Vec<(usize, String, String, Vec<String>)>,
}

#[derive(Clone, Debug, Default)]
struct Dependency {
    /// The crate's own name, normalized.
    name: String,
    /// Outer `None`: it comes from a registry. Inner `None`: from a directory not in git.
    path: Option<Option<String>>,
    inherited: bool,
}

/// Dependencies of every kind, for every platform.
fn dependencies(dir: &str, doc: &toml::Table) -> HashMap<String, Dependency> {
    let mut out = HashMap::new();
    let mut take = |table: Option<&toml::Value>| {
        for (key, value) in table.and_then(|t| t.as_table()).into_iter().flatten() {
            let text = |k: &str| value.get(k).and_then(|v| v.as_str());
            let dependency = Dependency {
                name: Ecosystem::Crates.normalize(text("package").unwrap_or(key)),
                path: text("path").map(|p| join(dir, p)),
                inherited: value.get("workspace").is_some(),
            };
            out.insert(Ecosystem::Crates.normalize(key), dependency);
        }
    };
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        take(doc.get(section));
        for target in doc.get("target").and_then(|t| t.as_table()).into_iter().flatten() {
            take(target.1.get(section));
        }
    }
    out
}

impl Index {
    /// Repositories have to be added in order, each with all of its own paths.
    pub fn add_repository<'a>(&mut self, paths: impl Iterator<Item = &'a str> + Clone) {
        let repo = self.files.len();
        let files: HashSet<String> = paths.clone().map(str::to_string).collect();
        let mut dirs: HashSet<String> = HashSet::from([String::new()]);
        for path in paths.clone() {
            let mut dir = parent(path);
            while !dir.is_empty() && dirs.insert(dir.to_string()) {
                dir = parent(dir);
            }
        }
        for path in paths {
            match Tongue::of(path) {
                Some(Tongue::Python) => self.add_python(repo, path, &files),
                Some(Tongue::Jvm) => {
                    let stem = path.rsplit_once('.').map_or(path, |(s, _)| s);
                    for root in ["java/", "kotlin/", "scala/"] {
                        if let Some(i) = stem.rfind(root) {
                            let name = stem[i + root.len()..].replace('/', ".");
                            self.jvm.entry(name).or_default().push((repo, path.to_string()));
                            break;
                        }
                    }
                }
                Some(Tongue::C) => {
                    if let Some(i) = path.rfind("include/") {
                        let name = path[i + 8..].to_string();
                        self.headers.entry(name).or_default().push((repo, path.to_string()));
                    }
                }
                _ => {}
            }
        }
        self.files.push(files);
        self.dirs.push(dirs);
    }

    fn add_python(&mut self, repo: usize, path: &str, files: &HashSet<String>) {
        let dir = parent(path);
        // The package goes as far up as there are `__init__.py` files.
        let mut root = dir;
        while !root.is_empty() && files.contains(&format!("{root}/__init__.py")) {
            root = parent(root);
        }
        let stem = path.rsplit_once('.').map_or(path, |(s, _)| s);
        let mut add = |root: &str| {
            let name = stem[root.len()..].trim_start_matches('/');
            let (name, at) = match name.strip_suffix("__init__") {
                Some(package) => (package.trim_end_matches('/'), dir),
                None => (name, path),
            };
            if !name.is_empty() {
                let found = (repo, at.to_string(), root.to_string());
                self.python.entry(name.replace('/', ".")).or_default().push(found);
            }
        };
        add(root);
        // Packages need no `__init__.py` since Python 3.3, so the way down from a usual root
        // is a name as well.
        let mut above = root;
        while !above.is_empty() {
            above = parent(above);
            let usual = above.is_empty() || matches!(file_name(above), "src" | "lib" | "python");
            if usual {
                add(above);
            }
        }
    }

    pub fn add_go_module(&mut self, module: &str, repo: usize, dir: &str) {
        self.modules.push((module.to_string(), repo, dir.to_string()));
        self.modules.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.cmp(b)));
    }

    /// A `Cargo.toml`.
    pub fn add_cargo(&mut self, repo: usize, dir: &str, text: &str) {
        let Ok(doc) = text.parse::<toml::Table>() else { return };
        let at = (repo, dir.to_string());
        if let Some(workspace) = doc.get("workspace").and_then(|w| w.as_table()) {
            self.workspaces.insert(at.clone(), dependencies(dir, workspace));
        }
        let name = |table: &str| doc.get(table)?.get("name")?.as_str();
        if let Some(name) = name("package").map(|package| name("lib").unwrap_or(package)) {
            let name = Ecosystem::Crates.normalize(name);
            self.crates.entry(name).or_default().push(at.clone());
            self.cargo.insert(at, dependencies(dir, &doc));
        }
    }

    pub fn add_npm(&mut self, name: &str, repo: usize, dir: &str) {
        self.npm.entry(name.to_string()).or_default().push((repo, dir.to_string()));
    }

    pub fn add_python_project(&mut self, repo: usize, dir: &str) {
        self.installed.insert((repo, dir.to_string()));
    }

    /// The `paths` of a `tsconfig.json`.
    pub fn add_tsconfig(&mut self, repo: usize, path: &str, text: &str) {
        self.add_aliases(repo, parent(path), tsconfig(path, text));
    }

    /// Beginnings of imports, for the files in `dir`.
    pub fn add_aliases(&mut self, repo: usize, dir: &str, aliases: Vec<(String, Vec<String>)>) {
        let aliases = aliases.into_iter().map(|(p, targets)| (repo, dir.to_string(), p, targets));
        self.aliases.extend(aliases);
        // The configuration nearest to a file decides, and in it the longest prefix.
        self.aliases.sort_by_key(|(_, d, p, _)| std::cmp::Reverse((d.len(), p.len())));
    }

    /// The file or directory that `import` in the file `from` refers to.
    pub fn resolve(&self, repo: usize, from: &str, import: &str) -> Option<(usize, String)> {
        let found = match Tongue::of(from)? {
            Tongue::Go => self.go(import),
            Tongue::Python => self.python(repo, from, import),
            Tongue::Rust => self.rust(repo, from, import),
            Tongue::Script => self.script(repo, from, import),
            Tongue::Jvm => self.jvm(repo, from, import),
            Tongue::C => self.c(repo, from, import),
        }?;
        (found.0 != repo || found.1 != from).then_some(found)
    }

    fn go(&self, import: &str) -> Option<(usize, String)> {
        let (repo, dir) = self.modules.iter().find_map(|(m, repo, dir)| {
            let rest = import.strip_prefix(m.as_str())?;
            let whole = rest.is_empty() || rest.starts_with('/');
            let found = (*repo, join(dir, rest.trim_start_matches('/'))?);
            whole.then_some(found)
        })?;
        self.dirs[repo].contains(&dir).then_some((repo, dir))
    }

    fn python(&self, repo: usize, from: &str, import: &str) -> Option<(usize, String)> {
        let dots = import.chars().take_while(|c| *c == '.').count();
        if dots > 0 {
            let mut dir = parent(from);
            for _ in 1..dots {
                dir = (!dir.is_empty()).then(|| parent(dir))?;
            }
            let rest = import[dots..].replace('.', "/");
            let mut path = join(dir, &rest)?;
            loop {
                for ext in ["py", "pyi", "pyx"] {
                    let file = format!("{path}.{ext}");
                    if self.files[repo].contains(&file) {
                        return Some((repo, file));
                    }
                }
                if path == dir || self.files[repo].contains(&format!("{path}/__init__.py")) {
                    return Some((repo, path));
                }
                // The last part may be a name in the module.
                path = parent(&path).to_string();
                if path.len() < dir.len() {
                    return None;
                }
            }
        }
        let head = import.split('.').next()?;
        if stdlib::contains(Language::Python, head) {
            return None;
        }
        let mut name = import;
        loop {
            if let Some(found) = self.python.get(name) {
                return self.nearest_python(repo, from, found);
            }
            name = name.rsplit_once('.')?.0;
        }
    }

    /// Several services in one repository each have a `config.py`. What is importable is what
    /// lies below a directory above the file, and what is installed.
    fn nearest_python(
        &self,
        repo: usize,
        from: &str,
        found: &[(usize, String, String)],
    ) -> Option<(usize, String)> {
        let near = |(r, _, root): &&(usize, String, String)| *r == repo && is_within(from, root);
        let close = found.iter().filter(near).max_by_key(|(_, _, root)| root.len());
        if let Some((r, path, _)) = close {
            return Some((*r, path.clone()));
        }
        let mut installed = found.iter().filter(|(r, _, root)| {
            let project = match file_name(root) {
                "src" | "lib" | "python" => parent(root),
                _ => root,
            };
            self.installed.contains(&(*r, root.clone()))
                || self.installed.contains(&(*r, project.to_string()))
        });
        let (r, path, _) = installed.next()?;
        installed.next().is_none().then(|| (*r, path.clone()))
    }

    fn rust(&self, repo: usize, from: &str, import: &str) -> Option<(usize, String)> {
        let mut parts = import.split("::");
        let head = parts.next()?;
        if head == "crate" {
            let src = from.rfind("src/").map(|i| &from[..i + 3])?;
            let module = join(src, parts.next()?)?;
            let candidates = [format!("{module}.rs"), format!("{module}/mod.rs")];
            let file = candidates.into_iter().find(|f| self.files[repo].contains(f))?;
            // A directory module is all of its files.
            let whole = self.dirs[repo].contains(&module);
            return Some((repo, if whole { module } else { file }));
        }
        // A path may start with a module of the crate itself, so the manifest has to agree.
        let mut dir = parent(from);
        let known = loop {
            if let Some(known) = self.cargo.get(&(repo, dir.to_string())) {
                break known;
            }
            dir = (!dir.is_empty()).then(|| parent(dir))?;
        };
        let mut dependency = known.get(head)?;
        while dependency.inherited {
            if let Some(shared) = self.workspaces.get(&(repo, dir.to_string())) {
                dependency = shared.get(head)?;
                break;
            }
            dir = (!dir.is_empty()).then(|| parent(dir))?;
        }
        let found = self.crates.get(&dependency.name)?;
        let (r, dir) = match &dependency.path {
            Some(path) => found.iter().find(|(r, d)| *r == repo && Some(d) == path.as_ref())?,
            // Published, and also here.
            None => found.iter().find(|(r, _)| *r == repo).or(found.first())?,
        };
        let src = join(dir, "src")?;
        Some((*r, if self.dirs[*r].contains(&src) { src } else { dir.clone() }))
    }

    fn script(&self, repo: usize, from: &str, import: &str) -> Option<(usize, String)> {
        // Bundlers take options after the path.
        let import = import.split('?').next().unwrap_or(import);
        if import.starts_with('.') {
            return self.script_at(repo, &join(parent(from), import)?);
        }
        for (r, dir, prefix, targets) in &self.aliases {
            let whole = !prefix.ends_with('/') && import != prefix;
            if *r != repo || !is_within(from, dir) || whole {
                continue;
            }
            if let Some(rest) = import.strip_prefix(prefix.as_str())
                && let Some(found) =
                    targets.iter().find_map(|t| self.script_at(repo, &join(t, rest)?))
            {
                return Some(found);
            }
        }
        // `@scope/name/path` and `name/path`.
        let slashes = if import.starts_with('@') { 2 } else { 1 };
        let end = import.match_indices('/').nth(slashes - 1).map_or(import.len(), |(i, _)| i);
        let found = self.npm.get(&import[..end])?;
        // The root of a workspace often has the name of what is published from it, and is
        // itself not published.
        let among = |r: usize| self.npm.values().flatten().any(|(o, d)| *o == r && !d.is_empty());
        let found: Vec<&(usize, String)> =
            found.iter().filter(|(r, d)| !d.is_empty() || !among(*r)).collect();
        let (r, dir) = found.iter().find(|(r, _)| *r == repo).or(found.first())?;
        let rest = import[end..].trim_start_matches('/');
        let below = |sub: &str| self.script_at(*r, &join(&join(dir, sub)?, rest)?);
        (!rest.is_empty()).then(|| below("").or_else(|| below("src"))).flatten().or_else(|| {
            let src = join(dir, "src")?;
            let whole = if self.dirs[*r].contains(&src) { src } else { dir.clone() };
            Some((*r, whole))
        })
    }

    fn script_at(&self, repo: usize, path: &str) -> Option<(usize, String)> {
        let files = &self.files[repo];
        if files.contains(path) {
            return Some((repo, path.to_string()));
        }
        const ENDS: [&str; 9] = ["ts", "tsx", "js", "jsx", "mts", "mjs", "vue", "svelte", "d.ts"];
        // TypeScript names the file that will be there once it is compiled.
        let stem = ["js", "jsx", "mjs"]
            .iter()
            .find_map(|e| path.strip_suffix(e)?.strip_suffix('.'))
            .unwrap_or(path);
        let file = ENDS.iter().map(|e| format!("{stem}.{e}")).find(|f| files.contains(f));
        file.map(|f| (repo, f)).or_else(|| {
            let index = ENDS.iter().any(|e| files.contains(&format!("{path}/index.{e}")));
            index.then(|| (repo, path.to_string()))
        })
    }

    fn jvm(&self, repo: usize, from: &str, import: &str) -> Option<(usize, String)> {
        let mut name = import;
        // Outer classes hold inner ones, and `static` imports name a member.
        for _ in 0..3 {
            if let Some(found) = self.jvm.get(name) {
                return nearest(repo, from, found);
            }
            name = name.rsplit_once('.')?.0;
        }
        None
    }

    fn c(&self, repo: usize, from: &str, import: &str) -> Option<(usize, String)> {
        for base in [parent(from), "", "src"] {
            if let Some(path) = join(base, import).filter(|p| self.files[repo].contains(p)) {
                return Some((repo, path));
            }
        }
        nearest(repo, from, self.headers.get(import)?)
    }
}

fn is_within(path: &str, dir: &str) -> bool {
    dir.is_empty() || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

fn nearest(repo: usize, from: &str, found: &[(usize, String)]) -> Option<(usize, String)> {
    let shared = |p: &str| p.split('/').zip(from.split('/')).take_while(|(a, b)| a == b).count();
    found.iter().max_by_key(|(r, p)| (*r == repo, shared(p))).cloned()
}

/// The `paths` of a `tsconfig.json`: beginnings of imports and what they stand for.
pub(crate) fn tsconfig(path: &str, text: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&without_comments(text)) else {
        return out;
    };
    let Some(options) = doc.get("compilerOptions") else { return out };
    let base = options.get("baseUrl").and_then(|b| b.as_str()).unwrap_or(".");
    let Some(base) = join(parent(path), base) else { return out };
    for (key, targets) in options.get("paths").and_then(|p| p.as_object()).into_iter().flatten() {
        let targets = targets.as_array().into_iter().flatten().filter_map(|t| t.as_str());
        let targets = targets.filter_map(|t| join(&base, t.trim_end_matches('*')));
        let prefix = key.trim_end_matches('*');
        // `*` alone stands for every package there is.
        if !prefix.is_empty() {
            out.push((prefix.to_string(), targets.collect()));
        }
    }
    out
}

/// JSON as TypeScript reads it: with comments and trailing commas.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let (mut quoted, mut escaped) = (false, false);
    while let Some(c) = chars.next() {
        if quoted {
            quoted = c != '"' || escaped;
            escaped = c == '\\' && !escaped;
            out.push(c);
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                quoted = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                let mut last = ' ';
                chars.next();
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            (']' | '}', _) => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.truncate(end - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Serves,
    Calls,
}

/// Services that a `.proto` file defines, with their line. The infrastructure that every gRPC
/// server carries says nothing about who talks to whom.
pub fn services(text: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    for (n, line) in numbered(text) {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("package")
                if words.next().is_some_and(|p| {
                    p.starts_with("grpc.") || p.starts_with("google.") || p.starts_with("envoy.")
                }) =>
            {
                return Vec::new();
            }
            Some("service") => {
                let name = words.next().unwrap_or_default();
                let name = name.split('{').next().unwrap_or_default();
                if is_path(name, '.') {
                    out.push((name.to_string(), n));
                }
            }
            _ => {}
        }
    }
    out
}

/// Names that look like a gRPC service being served or called through generated code. Most
/// are something else, so they count only when a `.proto` file defines a service by that name.
pub fn roles(path: &str, text: &str) -> Vec<(String, Role, u32)> {
    use Role::{Calls, Serves};
    // What comes before and after the name of the service.
    let shapes: &[(&str, &str, Role)] = match file_name(path).rsplit_once('.').map(|(_, e)| e) {
        Some("go") => &[
            ("New", "Client(", Calls),
            ("Register", "Server(", Serves),
            ("New", "Handler(", Serves),
        ],
        Some("py") => &[("", "Stub(", Calls), ("add_", "Servicer_to_server(", Serves)],
        Some("java" | "kt" | "scala") => &[
            ("", "Grpc.newBlockingStub(", Calls),
            ("", "Grpc.newFutureStub(", Calls),
            ("", "Grpc.newStub(", Calls),
            ("", "CoroutineStub(", Calls),
            ("", "ImplBase", Serves),
        ],
        Some("cs") => &[
            ("new ", "Client(", Calls),
            ("AddGrpcClient<", "Client>", Calls),
            (": ", "Base", Serves),
        ],
        Some("rs") => &[
            ("", "Client::new(", Calls),
            ("", "Client::connect(", Calls),
            ("", "Client::with_interceptor(", Calls),
            ("", "Server::new(", Serves),
            ("", "Server::with_interceptor(", Serves),
        ],
        Some("ts" | "tsx" | "js" | "mjs" | "cjs" | "jsx") => &[
            ("new ", "Client(", Calls),
            ("new ", "(", Calls),
            ("createClient(", ",", Calls),
            ("createPromiseClient(", ",", Calls),
            ("addService(", ".service", Serves),
            ("addService(", "Service,", Serves),
            (".service(", ",", Serves),
        ],
        Some("cc" | "cpp" | "cxx") => {
            &[("", "::NewStub(", Calls), ("public ", "::Service", Serves)]
        }
        Some("rb") => &[("", "::Stub.new(", Calls), ("< ", "::Service", Serves)],
        Some("php") => &[("new ", "Client(", Calls)],
        _ => return Vec::new(),
    };
    let mut out: Vec<(String, Role, u32)> = Vec::new();
    for (n, line) in numbered(text) {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with('#') || trimmed.starts_with("func ") {
            continue;
        }
        for (before, after, role) in shapes {
            for (end, _) in line.match_indices(after) {
                let word = |c: char| c.is_alphanumeric() || c == '_';
                let name = last_word(&line[..end], word);
                let start = end - name.len();
                // A generated name may be qualified: `pb.NewCartClient(`, `new shop.Cart(`.
                let glued = !before.is_empty() && !before.ends_with([' ', '(', '<']);
                let name = if glued {
                    name.strip_prefix(before)
                } else {
                    let qualified = |c: char| word(c) || matches!(c, '.' | ':');
                    let head = line[..start].trim_end_matches(qualified);
                    (before.is_empty() || head.ends_with(before)).then_some(name)
                };
                let Some(name) = name.filter(|n| !n.is_empty()) else { continue };
                let found = (name.to_string(), *role, n);
                if !out.iter().any(|(m, r, _)| m == name && r == role) {
                    out.push(found);
                }
            }
        }
    }
    out
}

/// Words written like environment variables: `CART_ADDR`.
pub fn variables(text: &str) -> HashSet<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| w.contains('_') && w.len() > 3 && !w.contains(|c: char| c.is_lowercase()))
        .filter(|w| w.starts_with(|c: char| c.is_ascii_uppercase()))
        .map(str::to_string)
        .collect()
}

/// Directories of other projects that a build file says this one is built with. For languages
/// whose imports name no project.
pub fn projects(path: &str, text: &str) -> Vec<(String, u32)> {
    let (name, dir) = (file_name(path), parent(path));
    let mut out = Vec::new();
    for (n, line) in numbered(text) {
        if name.ends_with(".csproj") || name.ends_with(".fsproj") {
            let Some(rest) = line.split_once("<ProjectReference").map(|(_, r)| r) else { continue };
            let file = quoted(rest).map(|p| p.replace('\\', "/")).and_then(|p| join(dir, &p));
            out.extend(file.map(|f| (parent(&f).to_string(), n)));
        }
    }
    out
}

/// Languages whose imports are not read, for saying so.
pub fn is_read(language: &str) -> bool {
    matches!(
        language,
        "Go" | "Python"
            | "Rust"
            | "TypeScript"
            | "JavaScript"
            | "Vue"
            | "Svelte"
            | "Java"
            | "Kotlin"
            | "Scala"
            | "C"
            | "C++"
            | "CUDA"
            // Its projects say what they are built with.
            | "C#"
            | "F#"
    )
}

/// Imports of one file, by what they resolve to: how often, and the first line.
pub fn resolved(
    index: &Index,
    repo: usize,
    from: &str,
    imports: &[(String, u32)],
) -> BTreeMap<(usize, String), (u32, u32)> {
    let mut out: BTreeMap<(usize, String), (u32, u32)> = BTreeMap::new();
    for (import, line) in imports {
        if let Some(to) = index.resolve(repo, from, import) {
            let at = out.entry(to).or_insert((0, *line));
            at.0 += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str, text: &str) -> Vec<String> {
        imports(path, text).into_iter().map(|(i, n)| format!("{i}@{n}")).collect()
    }

    #[test]
    fn imports_in_every_language() {
        assert_eq!(
            read(
                "a.go",
                "package a\nimport \"x\"\nimport (\n\t// \"no\"\n\ty \"a.b/c\"\n)\nvar s = \"z\"\n"
            ),
            ["x@2", "a.b/c@5"]
        );
        assert_eq!(
            read(
                "a.py",
                "\"\"\"\nimport doc\n\"\"\"\nimport a.b as c, d\nfrom .x import y as z, w\nfrom m import (\n  n,  # why\n  o\n)\nfrom q import *\nfrom . import r\nimport-like\n"
            ),
            ["a.b@4", "d@4", ".x.y@5", ".x.w@5", "m.n@7", "m.o@8", "q@10", ".r@11"]
        );
        assert_eq!(
            read(
                "a.rs",
                "use crate::{b, c::D};\npub use serde::Serialize;\nlet x = other::y(std::z);\ncrate::q::r();\n"
            ),
            ["crate::b@1", "crate::c::D@1", "serde::Serialize@2", "other@3", "crate::q@4"]
        );
        assert_eq!(
            read(
                "a.tsx",
                "import a from 'a';\nimport './b.css';\nimport {\n  c,\n} from \"@x/c\";\nexport * from './d';\nconst e = require('e'), f = await import(`f`);\n// import g from 'g'\nexport { h } from '../h';\n"
            ),
            ["a@1", "./b.css@2", "@x/c@5", "./d@6", "e@7", "../h@9"]
        );
        assert_eq!(
            read("a.java", "import com.a.B;\nimport static com.a.C.d;\nimport com.e.*;\n"),
            ["com.a.B@1", "com.a.C.d@2", "com.e@3"]
        );
        assert_eq!(read("a.cc", "#include <a/b.h>\n# include \"c.h\"\n"), ["a/b.h@1", "c.h@2"]);
    }

    #[test]
    fn imports_lead_to_files() {
        let mut index = Index::default();
        let first = [
            "go/pkg/cart/cart.go",
            "py/app/__init__.py",
            "py/app/db.py",
            "py/app/api/views.py",
            "one/config.py",
            "one/main.py",
            "two/config.py",
            "two/main.py",
            "web/src/lib/time.ts",
            "web/src/page/index.tsx",
            "web/src/app.tsx",
            "ui/src/button.tsx",
            "core/src/lib.rs",
            "core/src/heat.rs",
            "cli/src/main.rs",
            "j/src/main/java/com/a/B.java",
            "j/src/main/java/com/a/C.java",
        ];
        index.add_repository(first.into_iter());
        index.add_go_module("ex.com/shop", 0, "go");
        index.add_python_project(0, "py");
        index.add_npm("@x/ui", 0, "ui");
        index.add_cargo(0, "core", "[package]\nname = \"my-core\"\n[dependencies]\nx = \"1\"\n");
        let cli = "[package]\nname = \"cli\"\n[dependencies]\ncore = {package = \"my-core\", path = \"../core\"}\n";
        index.add_cargo(0, "cli", cli);
        index.add_tsconfig(
            0,
            "web/tsconfig.json",
            "{\n// hi\n\"compilerOptions\": {\"paths\": {\"@/*\": [\"./src/*\"],}}}",
        );
        let find = |from: &str, import: &str| index.resolve(0, from, import).map(|f| f.1);
        let is = |from, import, to: &str| assert_eq!(find(from, import).as_deref(), Some(to));
        is("x/main.go", "ex.com/shop/pkg/cart", "go/pkg/cart");
        assert_eq!(find("x/main.go", "ex.com/shopping/pkg/cart"), None);
        is("one/main.py", "config.PORT", "one/config.py");
        is("two/main.py", "config", "two/config.py");
        is("one/main.py", "app.db.connect", "py/app/db.py");
        assert_eq!(find("py/app/db.py", "config"), None, "not importable from there");
        assert_eq!(find("one/main.py", "logging"), None);
        is("py/app/api/views.py", "..db.connect", "py/app/db.py");
        is("py/app/api/views.py", "app.db", "py/app/db.py");
        is("web/src/app.tsx", "./page", "web/src/page");
        is("web/src/app.tsx", "@/lib/time", "web/src/lib/time.ts");
        is("web/src/app.tsx", "./lib/time.js", "web/src/lib/time.ts");
        is("web/src/app.tsx", "@x/ui", "ui/src");
        is("web/src/app.tsx", "@x/ui/button", "ui/src/button.tsx");
        assert_eq!(find("web/src/app.tsx", "react"), None);
        is("cli/src/main.rs", "core", "core/src");
        assert_eq!(find("cli/src/main.rs", "my_core"), None, "not what it calls it");
        is("core/src/lib.rs", "crate::heat::Heat", "core/src/heat.rs");
        assert_eq!(find("core/src/heat.rs", "my_core"), None);
        is("j/src/main/java/com/a/B.java", "com.a.C.inner", "j/src/main/java/com/a/C.java");
    }

    #[test]
    fn projects_that_build_files_name() {
        let text =
            "<Project>\n<ProjectReference Include=\"..\\Core\\Core.csproj\" />\n</Project>\n";
        assert_eq!(projects("src/Api/Api.csproj", text), [("src/Core".to_string(), 2)]);
    }

    #[test]
    fn services_and_their_two_sides() {
        assert_eq!(
            services("package shop;\nservice Cart {\n}\nservice Pay{}\n"),
            [("Cart".to_string(), 2), ("Pay".to_string(), 4)]
        );
        assert!(services("package grpc.health.v1;\nservice Health {\n").is_empty());
        let one = |path: &str, line: &str, name: &str, role: Role| {
            let found = roles(path, line);
            assert!(found.iter().any(|(n, r, _)| n == name && *r == role), "{line}: {found:?}");
        };
        use Role::{Calls, Serves};
        one("a.go", "c := pb.NewCartServiceClient(conn)", "CartService", Calls);
        one("a.go", "\tpb.RegisterCartServiceServer(s, x)", "CartService", Serves);
        one("a.py", "stub = pb2_grpc.CartServiceStub(channel)", "CartService", Calls);
        one("a.py", "pb2_grpc.add_CartServicer_to_server(X(), s)", "Cart", Serves);
        one("a.java", "stub = CartServiceGrpc.newBlockingStub(c);", "CartService", Calls);
        one(
            "a.java",
            "class A extends CartServiceGrpc.CartServiceImplBase {",
            "CartService",
            Serves,
        );
        one("a.cs", "class A : CartService.CartServiceBase", "CartService", Serves);
        one("a.rs", "let c = CartServiceClient::new(ch);", "CartService", Calls);
        one("a.js", "const c = new shop.CartService(addr, creds);", "CartService", Calls);
        one("a.js", "server.addService(shop.CartService.service, {", "CartService", Serves);
        assert!(roles("a.go", "func NewCartServiceClient(cc x) y {").is_empty());
    }

    /// Anything may be in a repository.
    #[test]
    fn mangled_files_are_survived() {
        let samples = [
            "from a import (b, \n# é\n) import é.é, ..\nfrom .. import\n'''\"\"\"",
            "import (\n\"a\n)\nimport\"",
            "use é::{a::{b}, crate::};\ncrate::::x é::",
            "} from 'é\nimport x from \"\nrequire('",
            "#include <\n# include \"é",
            "import static ;import a.{é, b}",
            "service é{ service \"New é Client(\" NewéClient( : éBase new é.(",
        ];
        let paths = ["a.go", "a.py", "a.rs", "a.ts", "a.java", "a.c", "a.cs", "a.rb", "a.php"];
        let mut index = Index::default();
        index.add_repository(paths.into_iter());
        for text in samples {
            services(text);
            index.add_tsconfig(0, "tsconfig.json", text);
            for path in paths {
                roles(path, text);
                resolved(&index, 0, path, &imports(path, text));
            }
        }
    }
}
