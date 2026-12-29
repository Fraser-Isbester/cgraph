//! How many of the links that cgraph works out are right, by what a compiler says.
//!
//! `cargo run --release -p cgraph-lang --example links -- <checkout> <index.scip> [show]`

use cgraph_core::graph::{EdgeKind, NodeIx, NodeKind, Provenance};
use cgraph_lang::link::{CodeGraph, EdgeProvider, ProjectFile, SourceFile, link};
use cgraph_lang::outline::{Detail, Language, outline};
use cgraph_lang::{manifest, scip};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [root, index, rest @ ..] = &args[..] else { panic!("checkout and index, please") };
    let show = rest.first().map(String::as_str).unwrap_or("");
    let root = Path::new(root);
    let index = scip::parse(&std::fs::read(index).unwrap()).expect("a SCIP index");
    let listed = std::process::Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .unwrap();
    let paths: Vec<String> = String::from_utf8_lossy(&listed.stdout)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let listing: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let dir = index.directory(|p| listing.contains(p));
    let own = index.own();
    let known: Vec<(String, scip::Names)> = index
        .documents
        .iter()
        .filter_map(|d| {
            let path = scip::within(&dir, &d.path);
            let text = std::fs::read_to_string(root.join(&path)).ok()?;
            Some((path, d.check(&text, &own)?))
        })
        .collect();
    eprintln!("{} of {} documents are as described", known.len(), index.documents.len());

    let (mut files, mut projects) = (Vec::new(), Vec::new());
    let start = std::time::Instant::now();
    for path in &paths {
        let Ok(bytes) = std::fs::read(root.join(path)) else { continue };
        let repo = "r".to_string();
        if manifest::is_manifest(path)
            && let Some(m) = manifest::parse(path, &bytes)
        {
            let manifest = Arc::new(m);
            projects.push(ProjectFile { repo: repo.clone(), path: path.clone(), manifest });
        }
        let outline = Language::of_path(path).and_then(|l| outline(l, &bytes, Detail::Full));
        files.push(SourceFile { repo, path: path.clone(), outline: outline.map(Arc::new) });
    }
    let parsed = start.elapsed();
    let mut graph = link(&files, &projects, &[]);
    eprintln!("{} files, parsed in {parsed:.1?}, linked by {:.1?}", files.len(), start.elapsed());

    let listed = known.iter().map(|(p, n)| (p.as_str(), n)).collect();
    let truth = scip::Provider { repo: "r", files: listed }.edges(&mut graph);
    let covered: HashSet<&str> = known.iter().map(|(p, _)| p.as_str()).collect();
    let mut right: HashSet<(NodeIx, NodeIx)> = HashSet::new();
    let mut exact: HashSet<(NodeIx, NodeIx, bool)> = HashSet::new();
    for (from, to, kind, _) in truth.iter() {
        exact.insert((from, to, kind == EdgeKind::Implements));
        // Settling for what is around the real target is not wrong.
        let mut at = Some(to);
        while let Some(n) = at {
            right.insert((from, n));
            at = graph.node(n).parent;
        }
    }
    // Compilers leave out what the build at hand has no use for, such as tests for another system.
    // Where they name something that the index does not have, there is nothing to compare with.
    let mut said: HashSet<(NodeIx, &str)> = HashSet::new();
    for d in &index.documents {
        let path = scip::within(&dir, &d.path);
        for o in d.occurrences.iter().filter(|o| !o.defines && own.contains(o.symbol.as_str())) {
            said.extend(graph.at_line("r", &path, o.line + 1).map(|n| (n, scip::name(&o.symbol))));
        }
    }
    let mut tally: BTreeMap<String, (u32, u32, u32)> = BTreeMap::new();
    let mut ours: HashSet<(NodeIx, NodeIx)> = HashSet::new();
    let mut wrong = Vec::new();
    for (from, to, kind, evidence) in graph.edges.iter() {
        let (f, t) = (graph.node(from), graph.node(to));
        if matches!(kind, EdgeKind::Contains | EdgeKind::Imports | EdgeKind::DependsOn)
            || t.kind == NodeKind::External
            || !covered.contains(f.path.as_str())
        {
            continue;
        }
        let method = f.kind == NodeKind::Method && kind == EdgeKind::Implements;
        ours.insert((from, to));
        let good = right.contains(&(from, to));
        let how = if evidence.provenance == Provenance::Inferred { "inferred" } else { "certain" };
        let what = if method { "overrides" } else { kind.name() };
        let target = if t.kind == NodeKind::Method { " a method" } else { "" };
        let entry = tally.entry(format!("{what}{target}, {how}")).or_default();
        let silent = !good && kind != EdgeKind::Implements && !said.contains(&(from, &*t.name));
        entry.0 += u32::from(good);
        entry.1 += u32::from(!silent);
        entry.2 += u32::from(silent);
        if !good && !silent {
            wrong.push((what, how, from, to));
        }
    }
    for (what, (good, all, silent)) in &tally {
        println!(
            "{what:38} {good:6} of {all:6} right  {:5.1}%   {silent} the index is silent about",
            100.0 * *good as f64 / *all as f64
        );
    }
    if show == "implements" {
        for (from, to, kind, _) in graph.edges.iter() {
            let (f, t) = (graph.node(from), graph.node(to));
            if kind == EdgeKind::Implements && f.kind == NodeKind::Type {
                println!("{}::{} {}::{}", f.path, f.qual, t.path, t.qual);
            }
        }
        return;
    }
    let id = |g: &CodeGraph, n: NodeIx| format!("{} :{}", g.node(n).id(), g.node(n).start);
    let mut found: HashMap<&str, (u32, u32)> = HashMap::new();
    let mut missed = Vec::new();
    for &(from, to, implements) in &exact {
        let kind = graph.node(to).kind;
        // Indexes place the fields of an object where its constructor sets them.
        let constructor = matches!(graph.node(to).name.as_str(), "constructor" | "__init__");
        // Imports are counted by file.
        let file = graph.node(from).kind == NodeKind::File;
        if implements
            || constructor
            || file
            || !matches!(kind, NodeKind::Function | NodeKind::Method)
        {
            continue;
        }
        let entry = found.entry(kind.name()).or_default();
        entry.1 += 1;
        if ours.contains(&(from, to)) {
            entry.0 += 1;
        } else {
            missed.push((kind.name(), "", from, to));
        }
    }
    for (what, (hit, all)) in found {
        println!(
            "mentions of a {what:24} {hit:6} of {all:6} found  {:5.1}%",
            100.0 * hit as f64 / all as f64
        );
    }
    let mut list = if show == "missed" { missed } else { wrong };
    if let Some(only) = rest.get(1) {
        list.retain(|(what, how, ..)| format!("{what} {how}").contains(only.as_str()));
    }
    list.sort_unstable();
    if !show.is_empty() {
        let step = (list.len() / 25).max(1);
        for (what, how, from, to) in list.iter().step_by(step) {
            println!("{what} {how}: {} -> {}", id(&graph, *from), id(&graph, *to));
        }
    }
}
