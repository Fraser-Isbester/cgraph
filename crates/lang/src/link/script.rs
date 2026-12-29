//! JavaScript and TypeScript, where a file is a module and an import quotes a path.

use super::{Hit, Linker, MAX_HOPS, ModIx, Module, ProjectFile, SourceFile, parent_dir};
use crate::manifest::Ecosystem;
use crate::outline::{Import, Language, Outline, RefKind};
use crate::uses;
use cgraph_core::graph::{NodeIx, NodeKind};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Scripts {
    index: uses::Index,
    repos: HashMap<String, usize>,
    names: Vec<String>,
}

impl Linker {
    pub(super) fn index_scripts(&mut self, files: &[&SourceFile], projects: &[&ProjectFile]) {
        let is_script = |f: &&&SourceFile| {
            f.outline.as_ref().is_some_and(|o| o.language.is_script()) || {
                let end = f.path.rsplit('.').next();
                matches!(end, Some("vue" | "svelte"))
            }
        };
        let scripts: Vec<&&SourceFile> = files.iter().filter(is_script).collect();
        let mut at = 0;
        while at < scripts.len() {
            let repo = &scripts[at].repo;
            let end = at + scripts[at..].partition_point(|f| f.repo == *repo);
            self.scripts.repos.insert(repo.clone(), self.scripts.names.len());
            self.scripts.names.push(repo.clone());
            self.scripts.index.add_repository(scripts[at..end].iter().map(|f| f.path.as_str()));
            at = end;
        }
        let npm = || projects.iter().filter(|p| p.manifest.ecosystem == Ecosystem::Npm);
        let locks: Vec<(&str, &str, HashSet<&str>)> = npm()
            .filter(|p| !p.path.ends_with(".json") || p.path.ends_with("package-lock.json"))
            .map(|p| {
                let packages = p.manifest.packages.iter().map(|k| k.name.as_str());
                (p.repo.as_str(), parent_dir(&p.path), packages.collect())
            })
            .collect();
        // An example called `fastify` is not what the code around it means by `fastify`.
        let is_another = |repo: &str, dir: &str, name: &str| {
            locks.iter().any(|(r, above, packages)| {
                *r == repo && within(dir, above) && packages.contains(name)
            })
        };
        for p in npm() {
            let Some(&repo) = self.scripts.repos.get(&p.repo) else { continue };
            if self.is_vendored(&p.repo, &p.path) {
                continue;
            }
            let dir = parent_dir(&p.path);
            if let Some(name) = &p.manifest.provides
                && !is_another(&p.repo, dir, name)
            {
                self.scripts.index.add_npm(name, repo, dir);
            }
            if !p.manifest.aliases.is_empty() {
                self.scripts.index.add_aliases(repo, dir, p.manifest.aliases.clone());
            }
        }
    }

    pub(super) fn script_module(&mut self, f: &SourceFile, o: &Outline, file: NodeIx) {
        let mut names = HashMap::new();
        for (i, s) in o.symbols.iter().enumerate().skip(1) {
            if s.parent != 0 || s.owner.is_some() {
                continue;
            }
            let ix = file + i as u32;
            // `type User` and `const User` are two things. The value goes by the name.
            let is_type = |k| matches!(k, NodeKind::Interface | NodeKind::Alias);
            match names.get(&s.name) {
                Some(&first) if is_type(s.kind) && !is_type(self.graph.node(first).kind) => {
                    self.twins.insert(first, ix);
                }
                Some(&first) if is_type(self.graph.node(first).kind) && !is_type(s.kind) => {
                    self.twins.insert(ix, first);
                    names.insert(s.name.clone(), ix);
                }
                Some(_) => {}
                None => {
                    names.insert(s.name.clone(), ix);
                }
            }
        }
        let declared = o.symbols.iter().filter(|s| s.exported).map(|s| s.name.clone());
        let passed_on = o.imports.iter().filter(|i| i.exported).map(|i| i.binds.clone());
        let exports = declared.chain(passed_on).filter(|n| n != "default").collect();
        let ix = self.module(
            f,
            "",
            Module {
                node: file,
                language: Some(o.language),
                repo: f.repo.clone(),
                names,
                exports,
                ..Module::default()
            },
        );
        self.take_imports(ix, o, "");
        for (i, s) in o.symbols.iter().enumerate() {
            if matches!(s.kind, NodeKind::Type | NodeKind::Interface) {
                let bases = s.refs.iter().filter(|r| r.kind == RefKind::Implements);
                self.bases.insert(file + i as u32, (ix, bases.map(|r| r.path.clone()).collect()));
            }
        }
    }

    /// What `import` in module `m` leads to, going on into `rest`.
    pub(super) fn follow_script(
        &self,
        m: ModIx,
        import: &Import,
        rest: &[&str],
        hops: u32,
    ) -> Option<Hit> {
        let member = import.member.as_deref();
        if import.path.is_empty() {
            // `export { a as b }`
            let member = member.filter(|&n| n != import.binds)?;
            let parts: Vec<&str> = std::iter::once(member).chain(rest.iter().copied()).collect();
            return self.lookup(m, &parts, hops + 1);
        }
        let module = &self.modules[m];
        let from = &self.graph.node(module.node).path;
        let repo = *self.scripts.repos.get(&module.repo)?;
        let (repo, path) = self.scripts.index.resolve(repo, from, &import.path)?;
        let repo = &self.scripts.names[repo];
        let file = |path: String| self.module_of.get(&(repo.clone(), path, String::new())).copied();
        let target = file(path.clone()).or_else(|| {
            let dir = if path.is_empty() { String::new() } else { format!("{path}/") };
            ["", "src/", "lib/"].iter().find_map(|sub| {
                ["ts", "tsx", "js", "jsx", "mts", "mjs", "d.ts"]
                    .iter()
                    .find_map(|end| file(format!("{dir}{sub}index.{end}")))
            })
        });
        let Some(target) = target.filter(|&t| t != m) else {
            // A package that says elsewhere where its code starts.
            return self.graph.find(&super::node_id(repo, &path, "")).map(Hit::Node);
        };
        let parts: Vec<&str> = member.into_iter().chain(rest.iter().copied()).collect();
        let found = self.lookup(target, &parts, hops + 1).or_else(|| {
            // `require` and `default` both can stand for all that a file exports.
            match member {
                Some("default") => self.lookup(target, rest, hops + 1),
                None => {
                    let of_default: Vec<&str> =
                        std::iter::once("default").chain(rest.iter().copied()).collect();
                    self.lookup(target, &of_default, hops + 1)
                }
                _ => None,
            }
        });
        // It comes from there, even if nothing there says what it is.
        Some(found.unwrap_or(Hit::Module(target)))
    }

    /// What `export * from` finds in `m`. That passes over what `m` keeps to itself, and over what
    /// it only imports.
    pub(super) fn exported(&self, m: ModIx, parts: &[&str], hops: u32) -> Option<Hit> {
        let module = &self.modules[m];
        let says_what = !module.exports.is_empty() || !module.globs.is_empty();
        if hops > MAX_HOPS {
            return None;
        }
        if !says_what || module.exports.contains(*parts.first()?) {
            return self.lookup(m, parts, hops + 1);
        }
        module.globs.iter().find_map(|glob| match self.follow(m, glob, &[], hops + 1)? {
            Hit::Module(target) if target != m => self.exported(target, parts, hops + 1),
            _ => None,
        })
    }

    /// `@scope/name/path` and `name/path`, when some `package.json` lists the package.
    pub(super) fn script_package(&self, path: &str) -> Option<NodeIx> {
        let slashes = if path.starts_with('@') { 2 } else { 1 };
        let end = path.match_indices('/').nth(slashes - 1).map_or(path.len(), |(i, _)| i);
        self.graph.find(&super::node_id("ext/npm", &path[..end], ""))
    }
}

/// npm locks list everything that a package pulls in, a thousand packages for a small site. Only
/// what a `package.json` names is worth a node.
pub(super) fn named_packages(projects: &[&ProjectFile]) -> HashSet<(String, String)> {
    projects
        .iter()
        .filter(|p| p.manifest.ecosystem == Ecosystem::Npm)
        .flat_map(|p| {
            let direct = p.manifest.packages.iter().filter(|k| k.direct);
            direct.map(|k| (p.repo.clone(), k.name.clone()))
        })
        .collect()
}

/// One language, as far as methods are concerned.
pub(super) fn family(language: Language) -> Language {
    if language.is_script() { Language::TypeScript } else { language }
}

fn within(dir: &str, above: &str) -> bool {
    above.is_empty() || dir.strip_prefix(above).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}
