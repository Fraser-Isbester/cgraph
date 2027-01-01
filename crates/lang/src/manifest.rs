//! Committed manifests, lockfiles and vendor lists.
//!
//! These are the only source of external packages: cgraph never contacts a registry.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ecosystem {
    Crates,
    Go,
    Pypi,
}

impl Ecosystem {
    pub fn name(self) -> &'static str {
        match self {
            Ecosystem::Crates => "crates",
            Ecosystem::Go => "go",
            Ecosystem::Pypi => "pypi",
        }
    }

    /// The spelling under which an import would name this package.
    pub fn normalize(self, name: &str) -> String {
        match self {
            Ecosystem::Go => name.to_string(),
            Ecosystem::Crates => name.replace('-', "_"),
            Ecosystem::Pypi => name.to_ascii_lowercase().replace(['-', '.'], "_"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    /// As written in the file.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Named by the project itself rather than pulled in by another package.
    pub direct: bool,
    /// Its source is committed next to the project.
    #[serde(default)]
    pub vendored: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// Cargo: what this project's code calls it, when that is not its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Cargo: `workspace = true`, so the workspace manifest says what `name` really is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherited: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub ecosystem: Ecosystem,
    /// Name under which other code imports this directory: a Go module path or crate name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provides: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<Package>,
}

pub fn is_manifest(path: &str) -> bool {
    let name = file_name(path);
    matches!(
        name,
        "go.mod" | "Cargo.toml" | "Cargo.lock" | "pyproject.toml" | "uv.lock" | "poetry.lock"
    ) || path.ends_with("vendor/modules.txt")
        || name.starts_with("requirements") && name.ends_with(".txt")
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Parse a file for which [`is_manifest`] holds. Malformed files yield `None`: a broken
/// lockfile in some old branch must not stop indexing.
pub fn parse(path: &str, bytes: &[u8]) -> Option<Manifest> {
    let text = std::str::from_utf8(bytes).ok()?;
    match file_name(path) {
        "go.mod" => Some(go_mod(text)),
        "modules.txt" => Some(go_vendor(text)),
        "Cargo.toml" => cargo_toml(text),
        "Cargo.lock" => lock_tables(text, Ecosystem::Crates),
        "uv.lock" | "poetry.lock" => lock_tables(text, Ecosystem::Pypi),
        "pyproject.toml" => pyproject(text),
        _ => Some(requirements(text)),
    }
}

fn package(name: &str, version: Option<String>, direct: bool) -> Package {
    Package {
        name: name.to_string(),
        version,
        direct,
        vendored: false,
        depends_on: Vec::new(),
        alias: None,
        inherited: false,
    }
}

fn go_mod(text: &str) -> Manifest {
    let mut provides = None;
    let mut packages = Vec::new();
    let mut block = "";
    for line in text.lines() {
        let (code, comment) = line.split_once("//").unwrap_or((line, ""));
        let words: Vec<&str> = code.split_whitespace().collect();
        let (verb, rest) = match (block, words.as_slice()) {
            (_, []) => continue,
            (_, [")", ..]) => {
                block = "";
                continue;
            }
            ("", [verb, "("]) => {
                block = verb;
                continue;
            }
            ("", [verb, rest @ ..]) => (*verb, rest),
            (verb, rest) => (verb, rest),
        };
        match (verb, rest) {
            ("module", [path, ..]) => provides = Some(path.trim_matches('"').to_string()),
            ("require", [name, version, ..]) => {
                let direct = !comment.trim().starts_with("indirect");
                packages.push(package(name, Some(version.to_string()), direct));
            }
            _ => {}
        }
    }
    Manifest { ecosystem: Ecosystem::Go, provides, packages }
}

/// `# module version` headers followed by `## explicit` when the project requires it itself.
fn go_vendor(text: &str) -> Manifest {
    let mut packages: Vec<Package> = Vec::new();
    for line in text.lines() {
        if let Some(note) = line.strip_prefix("## ") {
            if let Some(p) = packages.last_mut() {
                p.direct |= note.split(';').any(|w| w.trim() == "explicit");
            }
        } else if let Some(header) = line.strip_prefix("# ") {
            let mut words = header.split_whitespace();
            if let (Some(name), Some(second)) = (words.next(), words.next()) {
                // A replacement can be listed again without a version: # module => target.
                let version = (second != "=>").then(|| second.to_string());
                let mut p = package(name, version, false);
                p.vendored = true;
                packages.push(p);
            }
        }
    }
    Manifest { ecosystem: Ecosystem::Go, provides: None, packages }
}

fn cargo_toml(text: &str) -> Option<Manifest> {
    let doc: toml::Table = text.parse().ok()?;
    let name = |table: &str| {
        doc.get(table).and_then(|t| t.get("name")).and_then(|n| n.as_str()).map(str::to_string)
    };
    // `(name, alias, inherited)`
    let mut names: BTreeSet<(String, Option<String>, bool)> = BTreeSet::new();
    let mut take = |table: Option<&toml::Value>| {
        for (key, value) in table.and_then(|t| t.as_table()).into_iter().flatten() {
            // `foo = { package = "bar" }` depends on bar.
            let real = value.get("package").and_then(|p| p.as_str()).unwrap_or(key);
            let alias = (real != key).then(|| key.clone());
            let inherited = value.get("workspace").and_then(|w| w.as_bool()).unwrap_or(false);
            names.insert((real.to_string(), alias, inherited));
        }
    };
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        take(doc.get(section));
        for target in doc.get("target").and_then(|t| t.as_table()).into_iter().flatten() {
            take(target.1.get(section));
        }
    }
    take(doc.get("workspace").and_then(|w| w.get("dependencies")));
    let provides = name("lib").or_else(|| name("package"));
    Some(Manifest {
        ecosystem: Ecosystem::Crates,
        provides: provides.map(|n| Ecosystem::Crates.normalize(&n)),
        packages: names
            .into_iter()
            .map(|(n, alias, inherited)| Package { alias, inherited, ..package(&n, None, true) })
            .collect(),
    })
}

/// Cargo, uv and poetry all lock as `[[package]]` tables.
fn lock_tables(text: &str, ecosystem: Ecosystem) -> Option<Manifest> {
    let doc: toml::Table = text.parse().ok()?;
    let mut packages = Vec::new();
    for table in doc.get("package").and_then(|p| p.as_array()).into_iter().flatten() {
        let Some(name) = table.get("name").and_then(|n| n.as_str()) else { continue };
        // Workspace members have no registry source. They are code, not dependencies.
        let member = match ecosystem {
            Ecosystem::Crates => table.get("source").is_none(),
            _ => table.get("source").is_some_and(|s| {
                ["editable", "virtual", "directory"].iter().any(|k| s.get(k).is_some())
            }),
        };
        if member {
            continue;
        }
        let depends_on = match table.get("dependencies") {
            Some(toml::Value::Array(list)) => list
                .iter()
                .filter_map(|d| d.as_str().or_else(|| d.get("name").and_then(|n| n.as_str())))
                // Cargo writes "name version" when a name alone is ambiguous.
                .filter_map(|d| d.split_whitespace().next())
                .map(str::to_string)
                .collect(),
            Some(toml::Value::Table(table)) => table.keys().cloned().collect(),
            _ => Vec::new(),
        };
        let version = table.get("version").and_then(|v| v.as_str()).map(str::to_string);
        packages.push(Package { depends_on, ..package(name, version, false) });
    }
    Some(Manifest { ecosystem, provides: None, packages })
}

fn pyproject(text: &str) -> Option<Manifest> {
    let doc: toml::Table = text.parse().ok()?;
    let mut packages = Vec::new();
    let project = doc.get("project");
    let listed = project.and_then(|p| p.get("dependencies")).and_then(|d| d.as_array());
    for spec in listed.into_iter().flatten().filter_map(|d| d.as_str()) {
        packages.extend(requirement(spec));
    }
    let poetry = doc.get("tool").and_then(|t| t.get("poetry"));
    let table = poetry.and_then(|p| p.get("dependencies")).and_then(|d| d.as_table());
    for name in table.into_iter().flat_map(|t| t.keys()).filter(|k| *k != "python") {
        packages.push(package(name, None, true));
    }
    Some(Manifest { ecosystem: Ecosystem::Pypi, provides: None, packages })
}

fn requirements(text: &str) -> Manifest {
    let packages = text.lines().filter_map(requirement).collect();
    Manifest { ecosystem: Ecosystem::Pypi, provides: None, packages }
}

/// PEP 508, as much of it as names a package and an exact pin.
fn requirement(line: &str) -> Option<Package> {
    let line = line.split(" #").next()?.trim();
    if line.is_empty() || line.starts_with(['#', '-', '.', '/']) || line.contains("://") {
        return None;
    }
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .unwrap_or(line.len());
    let (name, rest) = line.split_at(end);
    if name.is_empty() {
        return None;
    }
    // An environment marker can have its own equality test.
    let spec = rest.split(';').next()?;
    let version = spec.split_once("==").map(|(_, v)| {
        v.trim_start_matches('=')
            .split([',', ' ', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or_default()
            .to_string()
    });
    Some(package(name, version, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(m: &Manifest) -> Vec<String> {
        m.packages
            .iter()
            .map(|p| {
                let v = p.version.as_deref().unwrap_or("?");
                format!(
                    "{}{}@{v}>{}",
                    if p.direct { "*" } else { "" },
                    p.name,
                    p.depends_on.join("+")
                )
            })
            .collect()
    }

    #[test]
    fn go() {
        let m = parse(
            "x/go.mod",
            b"module a.b/c // hi\ngo 1.22\nrequire d.e/f v1.0.0\nrequire (\n\tg.h/i v0.2.0\n\tj.k/l v0.3.0 // indirect\n)\nreplace d.e/f => ../f\n",
        )
        .unwrap();
        assert_eq!(m.provides.as_deref(), Some("a.b/c"));
        assert_eq!(show(&m), ["*d.e/f@v1.0.0>", "*g.h/i@v0.2.0>", "j.k/l@v0.3.0>"]);

        let v = parse(
            "vendor/modules.txt",
            b"# d.e/f v1.0.0\n## explicit; go 1.18\nd.e/f/sub\n# x.y/z v2.0.0\nx.y/z\n",
        )
        .unwrap();
        assert_eq!(show(&v), ["*d.e/f@v1.0.0>", "x.y/z@v2.0.0>"]);
        assert!(v.packages.iter().all(|p| p.vendored));
    }

    #[test]
    fn go_vendor_replacements_keep_only_the_original_version() {
        let v = parse(
            "vendor/modules.txt",
            b"# example.com/lib v1.2.3 => ../lib\n## explicit; go 1.22\nexample.com/lib/pkg\n\
              # example.com/lib => ../lib\n\
              # example.com/alt => example.org/fork v2.0.0\n## explicit\n",
        )
        .unwrap();
        assert_eq!(
            show(&v),
            ["*example.com/lib@v1.2.3>", "example.com/lib@?>", "*example.com/alt@?>"]
        );
        assert!(v.packages.iter().all(|p| p.vendored));
    }

    #[test]
    fn cargo() {
        let m = parse("Cargo.toml", b"[package]\nname = \"my-lib\"\n[dependencies]\nserde = \"1\"\nx = { package = \"real-x\", version = \"1\" }\n[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n").unwrap();
        assert_eq!(m.provides.as_deref(), Some("my_lib"));
        assert_eq!(show(&m), ["*libc@?>", "*real-x@?>", "*serde@?>"]);

        let l = parse("Cargo.lock", b"[[package]]\nname = \"me\"\nversion = \"0.1.0\"\n[[package]]\nname = \"serde\"\nversion = \"1.0.1\"\nsource = \"registry\"\ndependencies = [\"serde_core\", \"syn 2.0.0\"]\n").unwrap();
        assert_eq!(show(&l), ["serde@1.0.1>serde_core+syn"]);
    }

    #[test]
    fn python() {
        let u = parse("uv.lock", b"[[package]]\nname = \"me\"\nversion = \"0\"\nsource = { editable = \".\" }\n[[package]]\nname = \"flask\"\nversion = \"3.0\"\nsource = { registry = \"x\" }\ndependencies = [{ name = \"click\" }]\n").unwrap();
        assert_eq!(show(&u), ["flask@3.0>click"]);
        let r = parse("requirements-dev.txt", b"# x\n-r base.txt\nflask==3.0.1 ; python_version > '3'\nclick[extra]>=8\ngit+https://x/y\nurllib3==2.0 \\\n").unwrap();
        assert_eq!(show(&r), ["*flask@3.0.1>", "*click@?>", "*urllib3@2.0>"]);
        let p = parse("pyproject.toml", b"[project]\nname='x'\ndependencies=['a>=1','b']\n[tool.poetry.dependencies]\npython='3'\nc='1'\n").unwrap();
        assert_eq!(show(&p), ["*a@?>", "*b@?>", "*c@?>"]);
    }

    #[test]
    fn python_environment_markers_are_not_pins() {
        let r = parse(
            "requirements.txt",
            b"requests>=2; python_version == '3.12'\n\
              colorama;sys_platform=='win32'\n\
              httpx[http2] == 0.28.1 ; python_version == '3.11'\n",
        )
        .unwrap();
        assert_eq!(show(&r), ["*requests@?>", "*colorama@?>", "*httpx@0.28.1>"]);
        let p = parse(
            "pyproject.toml",
            b"[project]\ndependencies = [\"requests[security]>=2; python_version == '3.12'\"]\n",
        )
        .unwrap();
        assert_eq!(show(&p), ["*requests@?>"]);
    }

    #[test]
    fn malformed_is_none_not_a_panic() {
        assert!(parse("Cargo.lock", b"[[package").is_none());
        assert!(parse("go.mod", b"\xff").is_none());
    }
}
