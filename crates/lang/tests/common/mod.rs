#![allow(dead_code)]

use cgraph_core::graph::{EdgeKind, Provenance};
use cgraph_lang::link::{CodeGraph, ProjectFile, SourceFile, link};
use cgraph_lang::manifest;
use cgraph_lang::outline::{Detail, Language, outline};
use std::sync::Arc;

/// `("repo:path", source)` pairs.
pub fn sources(tree: &[(&str, &str)]) -> (Vec<SourceFile>, Vec<ProjectFile>) {
    let (mut files, mut projects) = (Vec::new(), Vec::new());
    for (id, text) in tree {
        let (repo, path) = id.split_once(':').unwrap();
        let (repo, path) = (repo.to_string(), path.to_string());
        if manifest::is_manifest(&path) {
            let manifest = Arc::new(manifest::parse(&path, text.as_bytes()).unwrap());
            projects.push(ProjectFile { repo: repo.clone(), path: path.clone(), manifest });
        }
        let outline = Language::of_path(&path)
            .and_then(|l| outline(l, text.as_bytes(), Detail::Full))
            .map(Arc::new);
        files.push(SourceFile { repo, path, outline });
    }
    (files, projects)
}

pub fn graph(tree: &[(&str, &str)]) -> CodeGraph {
    let (files, projects) = sources(tree);
    link(&files, &projects, &[])
}

/// Non-containment edges as text.
pub fn edges(g: &CodeGraph) -> Vec<String> {
    let mut out: Vec<String> = g
        .edges
        .iter()
        .filter(|e| e.2 != EdgeKind::Contains)
        .map(|(s, d, k, e)| {
            let mark = if e.provenance == Provenance::Syntax { "" } else { e.provenance.name() };
            format!(
                "{} -{}{}> {}",
                g.node(s).id(),
                k.name(),
                if mark.is_empty() { String::new() } else { format!("/{mark}") },
                g.node(d).id()
            )
        })
        .collect();
    out.sort();
    out
}

#[track_caller]
pub fn has(g: &CodeGraph, wanted: &[&str]) {
    let all = edges(g);
    for w in wanted {
        assert!(all.iter().any(|e| e == w), "missing {w}\nhave:\n{}", all.join("\n"));
    }
}

#[track_caller]
pub fn lacks(g: &CodeGraph, unwanted: &str) {
    let all = edges(g);
    assert!(!all.iter().any(|e| e.contains(unwanted)), "has {unwanted}:\n{}", all.join("\n"));
}
