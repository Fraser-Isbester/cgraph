//! Stored facts, assembled into something that can answer questions.
//!
//! A [`Model`] is built in one pass from snapshots and is immutable afterwards. It keeps
//! events rather than totals, so heat at any moment, with any half-life, is one linear scan
//! away: that is what makes time travel in the UI possible.

use anyhow::{Context, Result, bail};
use cgraph_core::contention::BranchWork;
use cgraph_core::dag::{Ancestry, CommitSet, Dag};
use cgraph_core::flow::{self, Arrival};
use cgraph_core::graph::{Adjacency, NodeIx, NodeKind};
use cgraph_core::heat::{self, Heat};
use cgraph_core::lineage::{Lineage, Move};
use cgraph_core::partition::{self, Class, Partition};
use cgraph_core::revert::{self, Reverts, Transition};
use cgraph_core::{CommitIx, KeyIx};
use cgraph_lang::link::{self, CodeGraph, ProjectFile, SourceFile, node_id};
use cgraph_lang::outline::Language;
use cgraph_lang::scip;
use cgraph_store::{Commit, Oid, Repo, Snapshot, Store};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

pub const DAY: i64 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Added,
    Modified,
    Removed,
}

/// One symbol changing in one commit that counts.
#[derive(Clone, Copy, Debug)]
pub struct Event {
    pub node: NodeIx,
    pub repo: u32,
    pub commit: CommitIx,
    pub time: i64,
    /// Symbols the commit touched in all.
    pub breadth: u32,
    /// From an unlanded branch rather than trunk.
    pub dev: bool,
    pub verb: Verb,
    /// The symbol no longer exists anywhere, so the event stands with the closest thing
    /// that contained it and still does.
    pub gone: bool,
    /// The change was in a file cgraph parses.
    pub parsed: bool,
}

/// A change to the number of symbols on trunk, when trunk took it in.
#[derive(Clone, Copy, Debug)]
pub struct Birth {
    pub time: i64,
    pub delta: i32,
}

pub struct Branch {
    pub name: String,
    pub tip: CommitIx,
    /// Set when the branch is fully on trunk by content though not by ancestry.
    pub squashed_as: Option<CommitIx>,
    pub on_trunk: bool,
    /// Commits that are still only here.
    pub ahead: u32,
    pub work: BranchWork,
}

pub struct RepoModel {
    pub repo: Repo,
    /// Changes are moved out into events; the rest of each commit stays.
    pub commits: Vec<Commit>,
    pub dag: Dag,
    pub partition: Partition,
    pub reverts: Reverts,
    /// What each of `reverts.partial` put back.
    pub restored: Vec<Vec<NodeIx>>,
    pub arrivals: Vec<Arrival>,
    pub branches: Vec<Branch>,
    pub births: Vec<Birth>,
    /// Counting commits whose changes were all formatting, comments or merges.
    pub quiet_commits: u32,
}

impl RepoModel {
    pub fn trunk(&self) -> Option<CommitIx> {
        self.repo.trunk.and_then(|t| self.find(t))
    }

    pub fn find(&self, oid: Oid) -> Option<CommitIx> {
        self.commits.binary_search_by_key(&oid, |c| c.oid).ok().map(|i| i as CommitIx)
    }
}

pub struct Model {
    pub graph: CodeGraph,
    pub adjacency: Adjacency,
    /// Contained nodes, by container.
    pub children: Vec<Vec<NodeIx>>,
    pub repos: Vec<RepoModel>,
    pub events: Vec<Event>,
    /// Nodes that exist only on unlanded branches.
    pub pending: HashSet<NodeIx>,
    /// Time of the newest commit. The default "now", so that the same history always gives
    /// the same answer whenever it is asked.
    pub latest: i64,
}

impl Model {
    pub fn load(store: &mut dyn Store) -> Result<Model> {
        let mut snapshots = Vec::new();
        for repo in store.repos()? {
            // Gone since we listed it: someone removed it, which is fine.
            snapshots.extend(store.load(&repo.name)?);
        }
        if snapshots.is_empty() {
            bail!("the index is empty (run `cgraph index` first)");
        }
        Model::build(snapshots)
    }

    pub fn build(mut snapshots: Vec<Snapshot>) -> Result<Model> {
        let (mut files, mut projects) = (Vec::new(), Vec::new());
        for s in &mut snapshots {
            for f in std::mem::take(&mut s.files) {
                if let Some(m) = f.manifest {
                    projects.push(ProjectFile {
                        repo: s.repo.name.clone(),
                        path: f.path.clone(),
                        manifest: Arc::new(m),
                    });
                }
                files.push(SourceFile {
                    repo: s.repo.name.clone(),
                    path: f.path,
                    outline: f.outline.map(Arc::new),
                });
            }
        }
        let providers: Vec<scip::Provider> = snapshots
            .iter()
            .map(|s| {
                let own = files.iter().filter(|f| f.repo == s.repo.name);
                let names = own
                    .filter_map(|f| Some((f.path.as_str(), f.outline.as_ref()?.names.as_ref()?)));
                scip::Provider { repo: &s.repo.name, files: names.collect() }
            })
            .filter(|p| !p.files.is_empty())
            .collect();
        let providers: Vec<&dyn link::EdgeProvider> = providers.iter().map(|p| p as _).collect();
        let mut graph = link::link(&files, &projects, &providers);
        let mut events = Vec::new();
        let mut pending = HashSet::new();
        let mut repos = Vec::new();
        for (i, s) in snapshots.into_iter().enumerate() {
            let name = s.repo.name.clone();
            // Whatever is deleted rolls up to it, even when nothing is left.
            graph.pending(&name, "", "", NodeKind::Repo);
            let built = build_repo(i as u32, s, &mut graph, &mut events, &mut pending)
                .with_context(|| format!("repository {name}"))?;
            repos.push(built);
        }
        events.sort_by_key(|e| (e.time, e.repo, e.commit, e.node));
        let latest = repos
            .iter()
            .flat_map(|r| {
                r.commits
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| r.partition.classes[*i] != Class::Unreachable)
                    .map(|(_, c)| c.commit_time)
            })
            .max()
            .unwrap_or(0);
        let adjacency = Adjacency::new(graph.nodes.len(), &graph.edges);
        let mut children = vec![Vec::new(); graph.nodes.len()];
        for (i, n) in graph.nodes.iter().enumerate() {
            if let Some(p) = n.parent {
                children[p as usize].push(i as NodeIx);
            }
        }
        Ok(Model { graph, adjacency, children, repos, events, pending, latest })
    }

    /// Heat of each node by itself, as of a moment. Later events have not happened yet.
    pub fn heat(&self, as_of: i64, half_life: u32) -> Vec<Heat> {
        self.heat_from(as_of, half_life, |_| true)
    }

    /// The same, from the events that `include` picks.
    pub fn heat_from(
        &self,
        as_of: i64,
        half_life: u32,
        include: impl Fn(&Event) -> bool,
    ) -> Vec<Heat> {
        let mut out = vec![Heat::default(); self.graph.nodes.len()];
        for e in &self.events {
            // Events are in time order.
            if e.time > as_of {
                break;
            }
            if !include(e) {
                continue;
            }
            let value = heat::breadth(heat::decay(as_of - e.time, half_life), e.breadth);
            let one =
                if e.dev { Heat { ci: 0, delta: value } } else { Heat { ci: value, delta: 0 } };
            let slot = &mut out[e.node as usize];
            *slot = slot.merge(one);
        }
        out
    }

    /// Add every node's heat to all of its ancestors.
    pub fn roll_up(&self, mut heat: Vec<Heat>) -> Vec<Heat> {
        // Parents always precede children, so one backwards pass is enough.
        for i in (0..heat.len()).rev() {
            if let Some(p) = self.graph.nodes[i].parent {
                debug_assert!((p as usize) < i);
                heat[p as usize] = heat[p as usize].merge(heat[i]);
            }
        }
        heat
    }

    /// Resolve what a person typed: a full id, a path, or the tail of either.
    pub fn find(&self, query: &str) -> Result<NodeIx> {
        if let Some(ix) = self.graph.find(query) {
            return Ok(ix);
        }
        let candidates = self.search(query);
        match candidates.as_slice() {
            [] => bail!("nothing in the index matches {query:?}"),
            [one] => Ok(*one),
            many => {
                let shown: Vec<String> =
                    many.iter().take(12).map(|&n| self.graph.node(n).id()).collect();
                let more = many.len().saturating_sub(shown.len());
                let more =
                    if more > 0 { format!("\n  ... and {more} more") } else { String::new() };
                bail!("{query:?} is ambiguous:\n  {}{more}", shown.join("\n  "))
            }
        }
    }

    /// Nodes matching a query at its best level of precision.
    pub fn search(&self, query: &str) -> Vec<NodeIx> {
        let tail = |id: &str| {
            id.strip_suffix(query)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with([':', '/', '.', '>']))
        };
        let all = || self.graph.nodes.iter().enumerate();
        let exact: Vec<NodeIx> =
            all().filter(|(_, n)| tail(&n.id())).map(|(i, _)| i as NodeIx).collect();
        if !exact.is_empty() {
            return exact;
        }
        let lower = query.to_lowercase();
        all()
            .filter(|(_, n)| n.id().to_lowercase().contains(&lower))
            .map(|(i, _)| i as NodeIx)
            .collect()
    }
}

fn verb(old: Option<u128>, new: Option<u128>) -> Verb {
    match (old, new) {
        (None, _) => Verb::Added,
        (_, None) => Verb::Removed,
        _ => Verb::Modified,
    }
}

fn build_repo(
    repo_ix: u32,
    s: Snapshot,
    graph: &mut CodeGraph,
    events: &mut Vec<Event>,
    pending: &mut HashSet<NodeIx>,
) -> Result<RepoModel> {
    let Snapshot { repo, mut commits, .. } = s;
    let find = |oid: &Oid| -> Result<CommitIx> {
        let at = commits.binary_search_by_key(oid, |c| c.oid);
        at.map(|i| i as CommitIx).ok().with_context(|| {
            format!("commit {oid} is missing from the index (run `cgraph index --rebuild`)")
        })
    };
    let parents: Vec<Vec<CommitIx>> =
        commits.iter().map(|c| c.parents.iter().map(&find).collect()).collect::<Result<_>>()?;
    let commit_times: Vec<i64> = commits.iter().map(|c| c.commit_time).collect();
    let author_times: Vec<i64> = commits.iter().map(|c| c.author_time).collect();
    let patches: Vec<Option<u128>> = commits.iter().map(|c| c.patch).collect();
    let trunk = repo.trunk.as_ref().map(find).transpose()?;
    let heads: Vec<partition::Head> = repo
        .heads
        .iter()
        .map(|h| Ok(partition::Head { tip: find(&h.oid)?, squash_patch: h.squash_patch }))
        .collect::<Result<_>>()?;
    let dag = Dag::new(parents, &commit_times)?;
    let ancestry = Ancestry::new(&dag, trunk);
    let partition = partition::partition(&dag, &ancestry, trunk, &heads, &patches);

    // Intern names. Changes are taken out of the commits; only the summary stays.
    let mut keys: Vec<(String, String)> = Vec::new();
    let mut ids: HashMap<(String, String), KeyIx> = HashMap::new();
    let mut intern = |key: (String, String)| -> KeyIx {
        *ids.entry(key).or_insert_with_key(|k| {
            keys.push(k.clone());
            keys.len() as KeyIx - 1
        })
    };
    struct Change {
        key: KeyIx,
        from: Option<KeyIx>,
        kind: NodeKind,
        old: Option<u128>,
        new: Option<u128>,
    }
    let changes: Vec<Vec<Change>> = commits
        .iter_mut()
        .map(|c| {
            std::mem::take(&mut c.changes)
                .into_iter()
                .map(|ch| Change {
                    key: intern((ch.path, ch.qual)),
                    from: ch.from.map(&mut intern),
                    kind: ch.kind,
                    old: ch.old,
                    new: ch.new,
                })
                .collect()
        })
        .collect();

    let on_trunk = |c: CommitIx| partition.class(c) == Class::Trunk;
    let mut moves: Vec<Move> = Vec::new();
    for (c, list) in changes.iter().enumerate() {
        let commit = c as CommitIx;
        let rank = dag.rank(commit);
        let of = |ch: &Change| ch.from.map(|from| Move { rank, commit, from, to: ch.key });
        moves.extend(list.iter().filter_map(of));
    }
    let lineage = Lineage::new(moves.iter().copied().filter(|m| on_trunk(m.commit)));
    // Branches rename what trunk does not have yet.
    let drafts = Lineage::new(moves);

    let transitions: Vec<Vec<Transition>> = changes
        .iter()
        .map(|list| {
            let mut out = Vec::with_capacity(list.len());
            for ch in list {
                // A move is a disappearance and an appearance.
                match ch.from {
                    Some(from) => {
                        out.push(Transition { key: from, old: ch.old, new: None });
                        out.push(Transition { key: ch.key, old: None, new: ch.new });
                    }
                    None => out.push(Transition { key: ch.key, old: ch.old, new: ch.new }),
                }
            }
            out
        })
        .collect();
    let reverts = revert::detect(&dag, &ancestry, &transitions, on_trunk);

    // Unlanded commits per branch, oldest first, copies of another branch's work included.
    let in_flight: Vec<Vec<CommitIx>> = heads
        .iter()
        .map(|head| {
            let mut own = Vec::new();
            dag.absorb(&mut partition.trunk.clone(), [head.tip], |c| {
                if matches!(partition.class(c), Class::Dev | Class::Duplicate { .. }) {
                    own.push(c);
                }
            });
            own.sort_unstable_by_key(|&c| dag.rank(c));
            own
        })
        .collect();

    // Symbols that branches add: whatever each branch's latest change to them left behind.
    // One branch deleting something does not take it away from another.
    let mut added: BTreeMap<KeyIx, NodeKind> = BTreeMap::new();
    for own in &in_flight {
        let mut state: BTreeMap<KeyIx, Option<NodeKind>> = BTreeMap::new();
        for ch in own.iter().flat_map(|&c| &changes[c as usize]) {
            if let Some(from) = ch.from {
                state.insert(from, None);
            }
            state.insert(ch.key, ch.new.map(|_| ch.kind));
        }
        added.extend(state.into_iter().filter_map(|(k, kind)| Some((k, kind?))));
    }
    let place = |key: KeyIx| {
        let (path, qual) = &keys[key as usize];
        node_id(&repo.name, path, qual)
    };
    let before = graph.nodes.len() as NodeIx;
    // A name sorts after the names it is nested in, so every container is there first.
    let mut added: Vec<(&(String, String), NodeKind)> =
        added.into_iter().map(|(key, kind)| (&keys[key as usize], kind)).collect();
    added.sort_unstable_by_key(|(key, _)| *key);
    for ((path, qual), kind) in added {
        if graph.find(&node_id(&repo.name, path, qual)).is_none() {
            graph.pending(&repo.name, path, qual, kind);
        }
    }
    pending.extend(before..graph.nodes.len() as NodeIx);

    let node_of: HashMap<KeyIx, NodeIx> =
        (0..keys.len() as KeyIx).filter_map(|k| graph.find(&place(k)).map(|n| (k, n))).collect();
    // What a commit called `key`, as it is called now, and whether that still exists.
    let locate = |key: KeyIx, c: CommitIx| -> (KeyIx, Option<NodeIx>) {
        let now = lineage.resolve(key, |m| !ancestry.has_seen(c, m));
        if let Some(&n) = node_of.get(&now) {
            return (now, Some(n));
        }
        let on_branch = (!on_trunk(c)).then(|| {
            drafts.resolve(key, |m| {
                if on_trunk(m) {
                    !ancestry.has_seen(c, m)
                } else {
                    m != c && ancestry.has_seen(m, c)
                }
            })
        });
        (now, on_branch.and_then(|k| node_of.get(&k)).or_else(|| node_of.get(&key)).copied())
    };
    let key_of: HashMap<&(String, String), KeyIx> =
        keys.iter().enumerate().map(|(i, k)| (k, i as KeyIx)).collect();
    // The closest surviving container of something deleted.
    let remains = |key: KeyIx, c: CommitIx| -> Option<NodeIx> {
        let (path, _) = &keys[key as usize];
        let file = match key_of.get(&(path.clone(), String::new())) {
            Some(&file) => locate(file, c).1,
            None => None,
        };
        let mut at = path.as_str();
        file.or_else(|| graph.find(&node_id(&repo.name, at, ""))).or_else(|| {
            loop {
                at = at.rsplit_once('/').map_or("", |(dir, _)| dir);
                let found = graph.find(&node_id(&repo.name, at, ""));
                if found.is_some() || at.is_empty() {
                    return found;
                }
            }
        })
    };

    let restored = reverts
        .partial
        .iter()
        .map(|(c, keys)| {
            let nodes = keys.iter().filter_map(|&key| {
                let (now, found) = locate(key, *c);
                found.or_else(|| remains(now, *c))
            });
            nodes.collect::<BTreeSet<NodeIx>>().into_iter().collect()
        })
        .collect();

    let mut births: Vec<Birth> = Vec::new();
    let mut absorbed = CommitSet::new(dag.len());
    // Per symbol: whether trunk has it by now, and the birth that said so last. Two branches
    // that add the same thing add it once.
    let mut alive: HashMap<KeyIx, (bool, usize)> = HashMap::new();
    for c in trunk.map(|t| dag.first_parents(t)).unwrap_or_default() {
        let mut taken_in = Vec::new();
        dag.absorb(&mut absorbed, [c], |b| taken_in.push(b));
        taken_in.sort_unstable_by_key(|&b| dag.rank(b));
        let mut delta = 0;
        let mut set = |key: KeyIx, was: bool, is: bool| {
            let before = alive.insert(key, (is, births.len())).map_or(was, |(is, _)| is);
            delta += i32::from(is) - i32::from(before);
        };
        let taken_in = taken_in.iter().flat_map(|&b| &changes[b as usize]);
        for ch in taken_in.filter(|ch| ch.kind != NodeKind::File) {
            if let Some(from) = ch.from {
                set(from, true, false);
            }
            set(ch.key, ch.old.is_some() && ch.from.is_none(), ch.new.is_some());
        }
        births.push(Birth { time: commit_times[c as usize], delta });
    }
    // How a merge settled a conflict is not recorded, but what came of it is there to see.
    for (key, (said, last)) in alive {
        let there = node_of.get(&key).is_some_and(|n| !pending.contains(n));
        births[last].delta += i32::from(there) - i32::from(said);
    }
    births.retain(|b| b.delta != 0);

    let mut quiet_commits = 0;
    // Moving code without changing it is not attention to that code.
    let real = |ch: &&Change| ch.from.is_none() || ch.old != ch.new;
    for (c, list) in changes.iter().enumerate() {
        let class = partition.classes[c];
        if !class.counts() {
            continue;
        }
        let (ix, dev) = (c as CommitIx, class == Class::Dev);
        let breadth = list.iter().filter(real).count() as u32;
        quiet_commits += u32::from(breadth == 0);
        for ch in list.iter().filter(real) {
            let (now, found) = locate(ch.key, ix);
            let gone = found.is_none();
            let Some(node) = found.or_else(|| remains(now, ix)) else { continue };
            let time = commits[c].commit_time;
            let verb = verb(ch.old, ch.new);
            let parsed = Language::of_path(&keys[ch.key as usize].0).is_some();
            let commit = ix;
            events.push(Event {
                node,
                repo: repo_ix,
                commit,
                time,
                breadth,
                dev,
                verb,
                gone,
                parsed,
            });
        }
    }
    births.sort_by_key(|b| b.time);

    let branches = heads
        .iter()
        .zip(&repo.heads)
        .zip(&partition.squashed_as)
        .zip(&in_flight)
        .map(|(((head, stored), squashed_as), own)| {
            let mut work = BranchWork { tip: head.tip, ..Default::default() };
            for &c in own {
                // A copy goes by the commit it is a copy of, so that branches which share a
                // cherry-pick are seen to share it.
                let known_as = match partition.class(c) {
                    Class::Duplicate { of } => {
                        work.copies.push(of);
                        of
                    }
                    _ => c,
                };
                for ch in changes[c as usize].iter().filter(real) {
                    if let Some(n) = locate(ch.key, c).1 {
                        work.touched.entry(n).or_default().push(known_as);
                    }
                }
            }
            Branch {
                name: stored.name.clone(),
                tip: head.tip,
                squashed_as: *squashed_as,
                on_trunk: partition.trunk.contains(head.tip),
                ahead: own.len() as u32,
                work,
            }
        })
        .collect();

    let arrivals = flow::arrivals(&dag, trunk, &partition, &author_times, &commit_times);
    Ok(RepoModel {
        repo,
        commits,
        dag,
        partition,
        reverts,
        restored,
        arrivals,
        branches,
        births,
        quiet_commits,
    })
}
