//! Where one piece of software ends and the next begins: packages, and programs in them.

use crate::classify::{file_name, parent};
use crate::manifest;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Package {
    /// The manifest's own name for it.
    pub name: Option<String>,
    /// What it says it is.
    pub about: Option<String>,
    /// Programs it installs or starts.
    pub programs: Vec<String>,
}

pub fn is_package_manifest(path: &str) -> bool {
    let name = file_name(path);
    matches!(
        name,
        "go.mod"
            | "Cargo.toml"
            | "pyproject.toml"
            | "setup.py"
            | "setup.cfg"
            | "package.json"
            | "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
            | "composer.json"
            | "mix.exs"
            | "build.sbt"
            | "Package.swift"
    ) || name.ends_with(".csproj")
        || name.ends_with(".gemspec")
}

/// The package that `path` declares for its directory. `None` when the file only configures
/// tools or groups other packages, as many `pyproject.toml` and `Cargo.toml` files do.
pub fn package(path: &str, text: &str) -> Option<Package> {
    let name = file_name(path);
    let named = |name: Option<String>| Some(Package { name, about: None, programs: Vec::new() });
    match name {
        "go.mod" => named(manifest::parse(path, text.as_bytes())?.provides),
        "Cargo.toml" => cargo(text),
        "pyproject.toml" => python(text),
        "setup.cfg" => text.lines().any(|l| l.trim() == "[metadata]").then(|| named(None))?,
        "package.json" => node(text),
        // A Maven parent only lists modules.
        "pom.xml" if text.contains("<packaging>pom</packaging>") => None,
        // Subprojects are the packages; a root script often only configures them.
        "build.gradle" | "build.gradle.kts" => {
            (text.contains("dependencies") && !text.contains("allprojects")).then(|| named(None))?
        }
        _ => named(name.strip_suffix(".csproj").or(name.strip_suffix(".gemspec")).map(Into::into)),
    }
}

fn text_at(value: Option<&toml::Value>, key: &str) -> Option<String> {
    let text = value?.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn keys(value: Option<&toml::Value>) -> Vec<String> {
    value.and_then(|v| v.as_table()).map(|t| t.keys().cloned().collect()).unwrap_or_default()
}

fn cargo(text: &str) -> Option<Package> {
    let doc: toml::Table = text.parse().ok()?;
    let package = Some(doc.get("package")?);
    let bins = doc.get("bin").and_then(|b| b.as_array());
    Some(Package {
        name: text_at(package, "name"),
        about: text_at(package, "description"),
        programs: bins.into_iter().flatten().filter_map(|b| text_at(Some(b), "name")).collect(),
    })
}

fn python(text: &str) -> Option<Package> {
    let doc: toml::Table = text.parse().ok()?;
    let poetry = doc.get("tool").and_then(|t| t.get("poetry"));
    let package = Some(doc.get("project").or(poetry)?);
    Some(Package {
        name: Some(text_at(package, "name")?),
        about: text_at(package, "description"),
        programs: keys(package.and_then(|p| p.get("scripts"))),
    })
}

fn node(text: &str) -> Option<Package> {
    let doc: serde_json::Value = serde_json::from_str(text).ok()?;
    let at = |key: &str| {
        doc.get(key).and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(str::to_string)
    };
    let name = at("name");
    let programs = match doc.get("bin") {
        Some(serde_json::Value::Object(bins)) => bins.keys().cloned().collect(),
        Some(serde_json::Value::String(_)) => name.clone().into_iter().collect(),
        _ => Vec::new(),
    };
    // `{"type": "module"}` alone is a hint to the runtime, not a package.
    if name.is_none() && doc.get("dependencies").is_none() && doc.get("scripts").is_none() {
        return None;
    }
    Some(Package { name, about: at("description"), programs })
}

/// Whether a Go file makes its directory a program.
pub fn is_go_program(path: &str, text: &str) -> bool {
    if !path.ends_with(".go") || path.ends_with("_test.go") {
        return false;
    }
    let mut package = false;
    for line in text.lines() {
        if !package {
            // `go run` scripts that sit in some other package's directory.
            if line.starts_with("//go:build ignore") || line.starts_with("// +build ignore") {
                return false;
            }
            if let Some(name) = line.strip_prefix("package ") {
                if name.split(|c: char| !c.is_alphanumeric()).next() != Some("main") {
                    return false;
                }
                package = true;
            }
        } else if line.starts_with("func main()") {
            return true;
        }
    }
    false
}

const GENERIC: [&str; 14] = [
    "src", "app", "cmd", "server", "main", "backend", "docker", "build", "code", "service",
    "image", "source", "go", "python",
];

/// What people would call the software in `dir`.
pub fn display_name(repo: &str, dir: &str) -> String {
    let parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    match parts.iter().rposition(|p| !GENERIC.contains(p)) {
        Some(i) => parts[i..].join("/"),
        None if parts.is_empty() => repo.to_string(),
        None => format!("{repo}/{}", parts.join("/")),
    }
}

/// What a README says its subject is: the first sentence of the first paragraph that is about
/// that, and not about how to build it.
pub fn readme_summary(text: &str) -> Option<String> {
    let mut fenced = false;
    let mut paragraph = String::new();
    for line in text.lines().take(120).chain([""]) {
        let indented = line.starts_with("    ") || line.starts_with('\t');
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
        }
        let markup = fenced
            || indented && paragraph.is_empty()
            || line.is_empty()
            || line.starts_with(['#', '<', '|', '=', '!', '`', '~', '>', '-', '*', '+', ':'])
                && !line.starts_with("**")
            || line.starts_with("[!")
            || line.starts_with("..")
            || line.chars().next().is_some_and(|c| c.is_ascii_digit());
        if !markup {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(line);
            continue;
        }
        if !paragraph.is_empty() {
            let whole = std::mem::take(&mut paragraph);
            let said = first_sentence(&strip_links(&whole));
            if describes(&said) && !is_menu(&whole) {
                return Some(said);
            }
        }
        // From here on it is about working on it, whatever the words.
        let title = line.trim_start_matches('#');
        if title.len() < line.len() && is_how_to(title) {
            return None;
        }
    }
    None
}

fn is_how_to(title: &str) -> bool {
    let title = title.trim().to_ascii_lowercase();
    let first = title.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty());
    first.is_some_and(|w| {
        matches!(
            w,
            "install"
                | "installing"
                | "installation"
                | "build"
                | "building"
                | "develop"
                | "developing"
                | "development"
                | "prerequisites"
                | "requirements"
                | "setup"
                | "usage"
                | "running"
                | "run"
                | "test"
                | "testing"
                | "tests"
                | "contributing"
                | "license"
                | "local"
                | "quickstart"
                | "getting"
                | "deploy"
                | "deployment"
        )
    })
}

/// Links in a row, as many put under the title.
fn is_menu(paragraph: &str) -> bool {
    let links = paragraph.matches("](").count() + paragraph.matches("<a ").count();
    let mut plain = String::new();
    let mut depth = 0;
    for c in paragraph.replace("&nbsp;", " ").replace("&bull;", " ").chars() {
        match c {
            '[' | '(' | '<' => depth += 1,
            ']' | ')' | '>' => depth -= 1,
            c if depth <= 0 => plain.push(c),
            _ => {}
        }
    }
    let words = plain.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).count();
    links > 1 && words < 2 * links
}

/// Whether a sentence can say what something is. Instructions, pointers to other documents and
/// what introduces a list or a command cannot.
fn describes(said: &str) -> bool {
    let first = said.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
    let lower = said.to_ascii_lowercase();
    said.split_whitespace().count() >= 3
        && !said.ends_with(':')
        && !matches!(
            first.to_ascii_lowercase().as_str(),
            "run"
                | "install"
                | "first"
                | "to"
                | "make"
                | "please"
                | "see"
                | "if"
                | "warning"
                | "note"
                | "use"
                | "before"
                | "you"
                | "copied"
                | "download"
                | "clone"
                | "follow"
                | "when"
                | "after"
                | "once"
                | "ensure"
                | "check"
                | "we"
                | "start"
                | "execute"
        )
        && !["for more ", "for information", "for details", "for documentation"]
            .iter()
            .any(|p| lower.starts_with(p))
        && ![
            "this project uses ",
            "this project was bootstrapped",
            "this website is built",
            "this project was generated",
        ]
        .iter()
        .any(|p| lower.starts_with(p))
}

/// `[text](target)` as `text`, without emphasis marks.
fn strip_links(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some(mid) = rest[open..].find("](").map(|i| open + i) else { break };
        let Some(close) = rest[mid..].find(')').map(|i| mid + i) else { break };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..mid]);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out.replace("**", "").replace('`', "")
}

fn first_sentence(text: &str) -> String {
    const MAX: usize = 200;
    let end = text.match_indices(". ").map(|(i, _)| i + 1).find(|i| *i > 30).unwrap_or(text.len());
    let text = &text[..end];
    match text.char_indices().nth(MAX) {
        Some((i, _)) => format!("{}…", text[..i].trim_end()),
        None => text.to_string(),
    }
}

/// What the comment at the top of a file says about the package or program it is part of, for
/// the files where the language has a place for that.
pub fn doc_summary(path: &str, text: &str) -> Option<String> {
    let name = file_name(path);
    let said = match name.rsplit_once('.')?.1 {
        "go" if !name.ends_with("_test.go") => go_doc(text)?,
        "rs" if matches!(name, "lib.rs" | "main.rs" | "mod.rs") => {
            let lines = text.lines().skip_while(|l| !l.starts_with("//!") && is_comment(l));
            paragraph(lines.map_while(|l| l.strip_prefix("//!")))
        }
        "py" if matches!(name, "__init__.py" | "__main__.py" | "main.py" | "app.py") => {
            python_doc(text)?
        }
        _ => return None,
    };
    let said = first_sentence(&strip_links(&said));
    let lower = said.to_ascii_lowercase();
    let legal = lower.contains("copyright") || lower.contains("licensed under");
    (describes(&said) && !legal).then_some(said)
}

fn is_comment(line: &str) -> bool {
    let line = line.trim();
    line.is_empty() || line.starts_with("//") || line.starts_with('#')
}

/// Up to the first empty line.
fn paragraph<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    let lines = lines.map(str::trim).skip_while(|l| l.is_empty() || l.starts_with('#'));
    lines.take_while(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

/// By convention it starts with "Package x" or "Command x", which tells it from a licence.
fn go_doc(text: &str) -> Option<String> {
    let at = if text.starts_with("package ") { 0 } else { text.find("\npackage ")? + 1 };
    let above = &text[..at];
    let doc = if above.trim_end().ends_with("*/") {
        let open = above.rfind("/*")?;
        paragraph(above[open + 2..].trim_end().trim_end_matches("*/").lines())
    } else {
        let lines: Vec<&str> = above.lines().collect();
        let from = lines.iter().rposition(|l| !l.starts_with("//")).map_or(0, |i| i + 1);
        paragraph(lines[from..].iter().map(|l| l.trim_start_matches('/')))
    };
    ["Package ", "Command ", "Binary ", "Program "]
        .iter()
        .any(|p| doc.starts_with(p))
        .then_some(doc)
}

fn python_doc(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(line) = rest.lines().next().filter(|l| is_comment(l)) {
        rest = rest[line.len()..].trim_start_matches('\r').strip_prefix('\n')?;
    }
    let rest = rest.strip_prefix(['r', 'R']).unwrap_or(rest);
    let quote = ["\"\"\"", "'''"].into_iter().find(|q| rest.starts_with(q))?;
    let inside = &rest[3..];
    Some(paragraph(inside[..inside.find(quote)?].lines()))
}

/// The README that speaks for its directory.
pub fn is_readme(path: &str) -> bool {
    matches!(
        file_name(path).to_ascii_lowercase().as_str(),
        "readme.md" | "readme" | "readme.rst" | "readme.txt"
    ) && parent(path) != ".github"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages() {
        let name = |path: &str, text: &str| package(path, text).map(|p| p.name.unwrap_or_default());
        assert_eq!(name("go.mod", "module a.b/c\n").as_deref(), Some("a.b/c"));
        assert_eq!(name("Cargo.toml", "[package]\nname = \"x\"\n").as_deref(), Some("x"));
        assert_eq!(name("Cargo.toml", "[workspace]\nmembers = []\n"), None);
        assert_eq!(name("pyproject.toml", "[tool.black]\nline-length = 100\n"), None);
        assert_eq!(name("pyproject.toml", "[project]\nname = \"p\"\n").as_deref(), Some("p"));
        assert_eq!(name("package.json", "{\"type\": \"module\"}"), None);
        assert_eq!(name("package.json", "{\"name\": \"ui\"}").as_deref(), Some("ui"));
        assert_eq!(name("package.json", "not json"), None);
        assert_eq!(name("a/Cart.csproj", "<Project/>").as_deref(), Some("Cart"));
        let p = package("pyproject.toml", "[project]\nname='p'\n[project.scripts]\nrun='p:main'\n");
        assert_eq!(p.unwrap().programs, ["run"]);
    }

    #[test]
    fn go_programs() {
        let yes = "// Command x.\npackage main\n\nfunc main() {}\n";
        assert!(is_go_program("cmd/x/main.go", yes));
        assert!(!is_go_program("cmd/x/main_test.go", yes));
        assert!(!is_go_program("x/x.go", "package x\nfunc main() {}\n"));
        assert!(!is_go_program("gen.go", "//go:build ignore\n\npackage main\nfunc main() {}\n"));
        assert!(!is_go_program("cmd/x/flags.go", "package main\nfunc helper() {}\n"));
    }

    #[test]
    fn names() {
        for (dir, name) in [
            ("", "shop"),
            ("services/cart", "cart"),
            ("services/cart/src", "cart/src"),
            ("cmd/server", "shop/cmd/server"),
        ] {
            assert_eq!(display_name("shop", dir), name);
        }
    }

    #[test]
    fn docs_in_code() {
        let go = "// Copyright 2024 X.\n\n// Package pay charges the cards of people. It\n// never refunds.\npackage pay\n";
        assert_eq!(
            doc_summary("pay/pay.go", go).as_deref(),
            Some("Package pay charges the cards of people.")
        );
        assert_eq!(doc_summary("pay/pay.go", "// Copyright 2024 X Inc.\npackage pay\n"), None);
        let go = "/*\nPackage pay charges cards.\n\nMore.\n*/\npackage pay\n";
        assert_eq!(doc_summary("pay/doc.go", go).as_deref(), Some("Package pay charges cards."));
        let rust = "// License.\n\n//! # Pay\n//!\n//! Charges cards, and\n//! refunds them.\n//!\n//! More.\n";
        assert_eq!(
            doc_summary("src/lib.rs", rust).as_deref(),
            Some("Charges cards, and refunds them.")
        );
        assert_eq!(doc_summary("src/pay.rs", rust), None);
        let python =
            "#!/usr/bin/env python\n\n\"\"\"Charges some cards.\n\nMore.\n\"\"\"\nimport x\n";
        assert_eq!(doc_summary("pay/__init__.py", python).as_deref(), Some("Charges some cards."));
        assert_eq!(doc_summary("pay/__init__.py", "import x\n"), None);
        assert_eq!(doc_summary("pay/__init__.py", ""), None);
    }

    #[test]
    fn summaries() {
        let text = "# Shop\n\n[![CI](x)](y)\n\n<p>hi</p>\n\nThe **cart** service keeps [carts](http://x) \
                    in Redis. It is\nwritten in C#.\n\n## Build\n";
        assert_eq!(readme_summary(text).as_deref(), Some("The cart service keeps carts in Redis."));
        assert_eq!(readme_summary("# Only a title\n"), None);
        let text = "# Pay\n\nRun this to restore the dependencies:\n\n```\nmake\n```\n\n    go mod vendor now\n\nPay charges cards.\n";
        assert_eq!(readme_summary(text).as_deref(), Some("Pay charges cards."));
        let text =
            "[Docs](a) &nbsp; • [Getting Started](b) • [Chat about it](c)\n\nPay charges cards.";
        assert_eq!(readme_summary(text).as_deref(), Some("Pay charges cards."));
        assert_eq!(readme_summary("# Pay\n\n## Building\n\nThe image needs Docker.\n"), None);
    }
}
