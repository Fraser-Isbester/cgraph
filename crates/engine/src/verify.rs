//! Checking a store against git and against itself.

use crate::git;
use crate::index::{self, Options};
use crate::model::Model;
use anyhow::{Result, bail};
use cgraph_core::graph::{EdgeKind, NodeKind};
use cgraph_core::partition::Class;
use cgraph_store::{Repo, Sqlite, Store};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Check {
    pub name: &'static str,
    /// What was found wrong. Empty means the check passed.
    pub problems: Vec<String>,
    pub detail: String,
}

impl Check {
    pub fn passed(&self) -> bool {
        self.problems.is_empty()
    }
}

/// Run every invariant. With `differential`, also rebuild each repository from nothing
/// into a throwaway store and require it to be identical.
pub fn verify(
    store: &mut dyn Store,
    differential: bool,
    progress: index::Progress,
) -> Result<Vec<Check>> {
    let repos = store.repos()?;
    if repos.is_empty() {
        bail!("the index is empty (run `cgraph index` first)");
    }
    let mut stored =
        Check { name: "stored facts are closed", problems: vec![], detail: String::new() };
    let mut same =
        Check { name: "incremental equals rebuild", problems: vec![], detail: String::new() };
    let mut commits = 0;
    let mut snapshots = Vec::new();
    for repo in &repos {
        let Some(snapshot) = store.load(&repo.name)? else { continue };
        commits += snapshot.commits.len();
        stored
            .problems
            .extend(snapshot.violations().into_iter().map(|v| format!("{}: {v}", repo.name)));
        if differential {
            match rebuild(repo, progress)? {
                Rebuild::Digest(d) if d == snapshot.digest() => {
                    same.detail.push_str(&format!("{} {:032x} ", repo.name, d));
                }
                Rebuild::Digest(d) => same.problems.push(format!(
                    "{}: store has {:032x}, a rebuild has {d:032x}",
                    repo.name,
                    snapshot.digest()
                )),
                Rebuild::Moved => same.problems.push(format!(
                    "{}: refs have moved since it was indexed (run `cgraph index`)",
                    repo.name
                )),
            }
        }
        snapshots.push(snapshot);
    }
    stored.detail = format!("{commits} commits, every parent and branch tip present");
    let mut checks = vec![stored];
    if checks[0].passed() {
        checks.extend(derived(&Model::build(snapshots)?));
    }
    if differential {
        same.detail = same.detail.trim_end().to_string();
        checks.push(same);
    }
    Ok(checks)
}

enum Rebuild {
    Digest(u128),
    Moved,
}

fn rebuild(repo: &Repo, progress: index::Progress) -> Result<Rebuild> {
    if index::is_stale(repo).unwrap_or(true) {
        return Ok(Rebuild::Moved);
    }
    let mut fresh = Sqlite::in_memory()?;
    let options = Options {
        name: Some(repo.name.clone()),
        trunk: repo.trunk_pinned.then(|| repo.trunk_name.clone()),
        ..Options::default()
    };
    index::index(&mut fresh, Path::new(&repo.location), &options, progress)?;
    Ok(match fresh.load(&repo.name)? {
        Some(s) => Rebuild::Digest(s.digest()),
        None => Rebuild::Moved,
    })
}

fn derived(m: &Model) -> Vec<Check> {
    let check = |name, problems, detail| Check { name, problems, detail };
    let mut out = Vec::new();

    let mut problems = Vec::new();
    let (mut trunk, mut dev, mut aliased) = (0, 0, 0);
    for r in &m.repos {
        for (i, class) in r.partition.classes.iter().enumerate() {
            let oid = r.commits[i].oid;
            match *class {
                Class::Trunk => trunk += 1,
                Class::Dev => dev += 1,
                Class::Landed { as_commit } => {
                    aliased += 1;
                    if r.partition.class(as_commit) != Class::Trunk {
                        problems.push(format!("{oid} landed as a commit that is not on trunk"));
                    }
                }
                Class::Duplicate { of } => {
                    aliased += 1;
                    if r.partition.class(of) != Class::Dev {
                        problems.push(format!("{oid} duplicates a commit that is not counted"));
                    }
                }
                Class::Unreachable => problems.push(format!("{oid} is reachable from nothing")),
            }
            if (*class == Class::Trunk) != r.partition.trunk.contains(i as u32) {
                problems.push(format!("{oid} is misclassified"));
            }
        }
    }
    out.push(check(
        "ci and dev partition history",
        problems,
        format!("{trunk} on trunk, {dev} only on branches, {aliased} counted once elsewhere"),
    ));

    let mut problems = Vec::new();
    let nodes = &m.graph.nodes;
    for (i, n) in nodes.iter().enumerate() {
        match n.parent {
            Some(p) if p as usize >= i => problems.push(format!("{} precedes its parent", n.id())),
            None if !matches!(n.kind, NodeKind::Repo | NodeKind::External) => {
                problems.push(format!("{} has no parent", n.id()));
            }
            _ => {}
        }
        if m.graph.find(&n.id()) != Some(i as u32) {
            problems.push(format!("{} is not unique", n.id()));
        }
    }
    let mut dependencies = 0;
    for (s, d, kind, _) in m.graph.edges.iter() {
        if s as usize >= nodes.len() || d as usize >= nodes.len() {
            problems.push(format!("edge {s} -> {d} leads nowhere"));
        } else if kind == EdgeKind::Contains && nodes[d as usize].parent != Some(s) {
            problems.push(format!(
                "{} contains a node it is not the parent of",
                nodes[s as usize].id()
            ));
        } else if nodes[s as usize].kind == NodeKind::External
            && nodes[d as usize].kind != NodeKind::External
        {
            problems.push(format!("external {} depends on code here", nodes[s as usize].id()));
        }
        dependencies += usize::from(kind.is_dependency());
    }
    out.push(check(
        "the graph is well formed",
        problems,
        format!("{} nodes, {dependencies} dependency edges", nodes.len()),
    ));

    let mut problems = Vec::new();
    let direct = m.heat(m.latest, 14 * 86_400);
    let total = direct.iter().fold(Default::default(), |a: cgraph_core::heat::Heat, h| a.merge(*h));
    let rolled = m.roll_up(direct);
    let roots = nodes
        .iter()
        .zip(&rolled)
        .filter(|(n, _)| n.parent.is_none())
        .fold(Default::default(), |a: cgraph_core::heat::Heat, (_, h)| a.merge(*h));
    if roots != total {
        problems.push(format!("events add up to {total:?} but the roots hold {roots:?}"));
    }
    for (n, h) in nodes.iter().zip(&rolled) {
        if h.dev() < h.ci {
            problems.push(format!("{} is hotter on trunk than overall", n.id()));
        }
    }
    out.push(check(
        "heat is conserved",
        problems,
        format!("{} events, dev never below ci", m.events.len()),
    ));
    out
}

/// Whether any indexed repository has moved on since it was indexed.
pub fn stale(store: &mut dyn Store) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for repo in store.repos()? {
        if git::open(Path::new(&repo.location)).is_ok() && index::is_stale(&repo)? {
            out.push(repo.name);
        }
    }
    Ok(out)
}
