//! The questions cgraph answers, as plain serialisable data.
//!
//! The CLI, the HTTP server and the agent interface all render these same types, so they
//! cannot disagree. Author email addresses never leave this module.

use crate::model::{DAY, Event, Model, RepoModel, Verb};
use anyhow::{Result, bail};
use cgraph_core::contention;
use cgraph_core::coupling;
use cgraph_core::flow::{How, percentile};
use cgraph_core::graph::{Direction, EdgeKind, Evidence, NodeIx, NodeKind};
use cgraph_core::heat::{Heat, momentum, to_f64};
use cgraph_core::partition::Class;
use cgraph_core::revert::UndoKind;
use cgraph_lang::highlight::{Class as TextClass, highlight};
use cgraph_lang::link::too_common;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const DEFAULT_HALF_LIFE: u32 = 14 * DAY as u32;

/// Which side of the partition to rank by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lens {
    /// Trunk only.
    Ci,
    /// Every branch.
    #[default]
    Dev,
    /// Only what has not reached trunk: `dev - ci`.
    Delta,
    /// Every branch, weighted by how much code depends on it.
    Risk,
}

impl Lens {
    pub fn parse(name: &str) -> Result<Lens> {
        Ok(match name {
            "ci" => Lens::Ci,
            "dev" => Lens::Dev,
            "delta" => Lens::Delta,
            "risk" => Lens::Risk,
            _ => bail!("unknown view {name:?} (expected ci, dev, delta or risk)"),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Level {
    #[default]
    Symbol,
    File,
    Directory,
}

impl Level {
    pub fn parse(name: &str) -> Result<Level> {
        Ok(match name {
            "symbol" => Level::Symbol,
            "file" => Level::File,
            "dir" | "directory" => Level::Directory,
            _ => bail!("unknown level {name:?} (expected symbol, file or dir)"),
        })
    }
}

#[derive(Clone, Debug)]
pub struct HotQuery {
    pub lens: Lens,
    pub level: Level,
    pub limit: usize,
    pub half_life: u32,
    pub as_of: Option<i64>,
    /// Keep only ids containing this, ignoring case.
    pub filter: String,
    /// Include files cgraph does not parse, generated code and vendored code.
    pub everything: bool,
}

impl Default for HotQuery {
    fn default() -> Self {
        HotQuery {
            lens: Lens::default(),
            level: Level::default(),
            limit: 20,
            half_life: DEFAULT_HALF_LIFE,
            as_of: None,
            filter: String::new(),
            everything: false,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct HotRow {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub repo: String,
    pub path: String,
    pub line: u32,
    pub ci: f64,
    pub delta: f64,
    pub dev: f64,
    /// What the row was ranked by.
    pub score: f64,
    /// 1 is steady, more is heating up, less is cooling down.
    pub momentum: Option<f64>,
    pub commits: u32,
    pub authors: u32,
    pub last_touched: Option<i64>,
    /// Symbols and files that use this directly.
    pub dependents: u32,
    /// Exists only on branches so far.
    pub pending: bool,
}

/// `(repository, commit)` pairs.
type Commits = HashSet<(u32, u32)>;

/// Commits and authors behind a set of events.
#[derive(Default)]
struct Activity<'a> {
    commits: Commits,
    authors: HashSet<&'a str>,
    last: Option<i64>,
}

fn round(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

impl Model {
    fn author(&self, e: &Event) -> &str {
        &self.repos[e.repo as usize].commits[e.commit as usize].email
    }

    pub fn as_of(&self, requested: Option<i64>) -> i64 {
        requested.unwrap_or(self.latest)
    }

    fn is_code(&self, n: NodeIx) -> bool {
        let node = self.graph.node(n);
        !node.generated && !node.vendored
    }

    /// The ancestor of a node at the level being ranked.
    fn at_level(&self, mut n: NodeIx, level: Level) -> Option<NodeIx> {
        if level == Level::Symbol {
            return Some(n);
        }
        loop {
            let node = self.graph.node(n);
            match (level, node.kind) {
                (Level::File, NodeKind::File) => return Some(n),
                (Level::Directory, NodeKind::Directory | NodeKind::Repo) => return Some(n),
                _ => n = node.parent?,
            }
        }
    }

    /// Distinct users of a node. For files and directories, users outside of it.
    fn dependents(&self, n: NodeIx, level: Level) -> u32 {
        self.adjacency
            .neighbors(n, Direction::Dependents)
            .iter()
            .filter(|&&d| level == Level::Symbol || self.at_level(d, level) != Some(n))
            .count() as u32
    }

    pub fn hot(&self, q: &HotQuery) -> Vec<HotRow> {
        let as_of = self.as_of(q.as_of);
        // What is left of deleted code counts towards the file and directory it was in, but
        // it is not a symbol to rank.
        let include = |e: &Event| {
            (q.level != Level::Symbol || !e.gone)
                && (q.everything || (self.is_code(e.node) && e.parsed))
        };
        // Exclusions apply to events, so that a directory's rank is not carried by the
        // lockfile inside it.
        let gather = |half_life: u32| {
            let mut out: HashMap<NodeIx, Heat> = HashMap::new();
            for (n, h) in self.heat_from(as_of, half_life, include).into_iter().enumerate() {
                let n = n as NodeIx;
                if h != Heat::default()
                    && let Some(at) = self.at_level(n, q.level)
                {
                    let slot = out.entry(at).or_default();
                    *slot = slot.merge(h);
                }
            }
            out
        };
        let short = gather(q.half_life);
        let long = gather(q.half_life.saturating_mul(4));

        let mut fan_in: HashMap<NodeIx, u32> = HashMap::new();
        if q.level != Level::Symbol && q.lens == Lens::Risk {
            fan_in = self.fan_in(q.level);
        }
        let users = |n: NodeIx| match q.level {
            Level::Symbol => self.dependents(n, q.level),
            _ => fan_in.get(&n).copied().unwrap_or(0),
        };
        let filter = q.filter.to_lowercase();
        let mut ranked: Vec<(f64, NodeIx)> = short
            .iter()
            .filter(|(n, _)| {
                filter.is_empty() || self.graph.node(**n).id().to_lowercase().contains(&filter)
            })
            .map(|(&n, h)| {
                let score = match q.lens {
                    Lens::Ci => to_f64(h.ci),
                    Lens::Dev => to_f64(h.dev()),
                    Lens::Delta => to_f64(h.delta),
                    Lens::Risk => to_f64(h.dev()) * f64::from(1 + users(n)).log2(),
                };
                (score, n)
            })
            .filter(|(s, _)| *s >= 0.0005)
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        ranked.truncate(q.limit);

        let mut activity: HashMap<NodeIx, Activity> =
            ranked.iter().map(|(_, n)| (*n, Activity::default())).collect();
        for e in self.events.iter().take_while(|e| e.time <= as_of).filter(|e| include(e)) {
            if let Some(a) = self.at_level(e.node, q.level).and_then(|n| activity.get_mut(&n)) {
                a.commits.insert((e.repo, e.commit));
                a.authors.insert(self.author(e));
                a.last = Some(e.time);
            }
        }
        if q.level != Level::Symbol && fan_in.is_empty() {
            fan_in = self.fan_in(q.level);
        }
        ranked
            .into_iter()
            .map(|(score, n)| {
                let (node, a, h) = (self.graph.node(n), &activity[&n], short[&n]);
                HotRow {
                    id: node.id(),
                    name: self.label(n),
                    kind: node.kind.name(),
                    repo: node.repo.clone(),
                    path: node.path.clone(),
                    line: node.start,
                    ci: round(to_f64(h.ci)),
                    delta: round(to_f64(h.delta)),
                    dev: round(to_f64(h.dev())),
                    score: round(score),
                    momentum: momentum(h.dev(), long[&n].dev()).map(round),
                    commits: a.commits.len() as u32,
                    authors: a.authors.len() as u32,
                    last_touched: a.last,
                    dependents: match q.level {
                        Level::Symbol => self.dependents(n, q.level),
                        _ => fan_in.get(&n).copied().unwrap_or(0),
                    },
                    pending: self.pending.contains(&n),
                }
            })
            .collect()
    }

    /// Distinct outside users per file or directory.
    fn fan_in(&self, level: Level) -> HashMap<NodeIx, u32> {
        let mut pairs: HashSet<(NodeIx, NodeIx)> = HashSet::new();
        for (s, d, _, _) in self.graph.edges.iter().filter(|e| e.2.is_dependency()) {
            if let (Some(a), Some(b)) = (self.at_level(s, level), self.at_level(d, level))
                && a != b
            {
                pairs.insert((a, b));
            }
        }
        let mut out = HashMap::new();
        for (_, d) in pairs {
            *out.entry(d).or_default() += 1;
        }
        out
    }

    /// Short name that still makes sense out of context.
    pub fn label(&self, n: NodeIx) -> String {
        let node = self.graph.node(n);
        match node.kind {
            NodeKind::File if node.language.is_some() => format!("{} (top level)", node.name),
            NodeKind::File | NodeKind::Repo | NodeKind::External => node.name.clone(),
            NodeKind::Directory => format!("{}/", node.path),
            _ => node.qual.clone(),
        }
    }
}

// ---- overview ----

#[derive(Clone, Debug, Serialize)]
pub struct Overview {
    pub generated_from: Vec<RepoSummary>,
    pub latest: i64,
    pub half_life_days: f64,
    pub nodes: BTreeMap<&'static str, usize>,
    pub edges: BTreeMap<&'static str, usize>,
    pub provenance: BTreeMap<&'static str, usize>,
    pub focus: Focus,
    pub flow: Flow,
    pub reverts: RevertSummary,
    pub branches: BranchSummary,
}

#[derive(Clone, Debug, Serialize)]
pub struct RepoSummary {
    pub name: String,
    pub trunk: String,
    pub commit: Option<String>,
    pub commits: usize,
    pub commits_on_trunk: usize,
    pub commits_in_flight: usize,
    pub authors: usize,
    pub branches: usize,
    pub first: Option<i64>,
    pub last: Option<i64>,
}

/// How attention is spread.
#[derive(Clone, Debug, Serialize)]
pub struct Focus {
    pub symbols: usize,
    /// Symbols that hold half of all heat.
    pub half_of_heat_in: usize,
    /// Symbols nobody has changed in the last eight half-lives.
    pub cold: usize,
    pub ci: f64,
    pub delta: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Flow {
    /// Arrivals on trunk's first-parent chain in the last 90 days, per week.
    pub arrivals_per_week: f64,
    pub merges: usize,
    /// Squashes, rebases and cherry-picks recognised by content.
    pub by_content: usize,
    pub direct: usize,
    /// Seconds from first authored commit to arrival, where git holds the evidence.
    pub cycle_p50: Option<i64>,
    pub cycle_p90: Option<i64>,
    /// Share of arrivals the cycle time is based on.
    pub cycle_coverage: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RevertSummary {
    pub exact: usize,
    pub reapplied: usize,
    pub partial: usize,
    /// Exact reverts as a share of trunk commits that changed something.
    pub rate: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct BranchSummary {
    pub active: usize,
    pub stale: usize,
    pub landed: usize,
}

/// A branch untouched this long no longer counts as work in progress.
pub const STALE_AFTER: i64 = 90 * DAY;

const RECENT: i64 = 90 * DAY;

impl RepoModel {
    /// Every branch but trunk itself, along with any others at exactly the same commit.
    fn side_branches(&self) -> impl Iterator<Item = &crate::model::Branch> {
        self.branches.iter().filter(|b| Some(self.commits[b.tip as usize].oid) != self.repo.trunk)
    }

    fn state(&self, branch: &crate::model::Branch, latest: i64) -> &'static str {
        if branch.on_trunk || branch.squashed_as.is_some() || branch.ahead == 0 {
            "landed"
        } else if self.commits[branch.tip as usize].commit_time < latest - STALE_AFTER {
            "stale"
        } else {
            "active"
        }
    }
}

impl Model {
    pub fn overview(&self, half_life: u32) -> Overview {
        let mut nodes = BTreeMap::new();
        self.graph.nodes.iter().for_each(|n| *nodes.entry(n.kind.name()).or_default() += 1);
        let (mut edges, mut provenance) = (BTreeMap::new(), BTreeMap::new());
        for (_, _, kind, e) in self.graph.edges.iter() {
            *edges.entry(kind.name()).or_default() += 1;
            if kind.is_dependency() {
                *provenance.entry(e.provenance.name()).or_default() += 1;
            }
        }
        let generated_from = self
            .repos
            .iter()
            .map(|r| {
                let of = |class: fn(Class) -> bool| {
                    r.partition.classes.iter().filter(|c| class(**c)).count()
                };
                RepoSummary {
                    name: r.repo.name.clone(),
                    trunk: r.repo.trunk_name.clone(),
                    commit: r.repo.trunk.map(|t| t.short()),
                    commits: r.commits.len(),
                    commits_on_trunk: of(|c| c == Class::Trunk),
                    commits_in_flight: of(|c| c == Class::Dev),
                    authors: r.commits.iter().map(|c| &c.email).collect::<HashSet<_>>().len(),
                    branches: r.side_branches().count(),
                    first: r.commits.iter().map(|c| c.commit_time).min(),
                    last: r.commits.iter().map(|c| c.commit_time).max(),
                }
            })
            .collect();
        let mut branches = BranchSummary::default();
        for (r, b) in self.repos.iter().flat_map(|r| r.side_branches().map(move |b| (r, b))) {
            match r.state(b, self.latest) {
                "active" => branches.active += 1,
                "stale" => branches.stale += 1,
                _ => branches.landed += 1,
            }
        }
        Overview {
            generated_from,
            latest: self.latest,
            half_life_days: f64::from(half_life) / DAY as f64,
            nodes,
            edges,
            provenance,
            focus: self.focus(half_life),
            flow: self.flow(),
            reverts: self.revert_summary(),
            branches,
        }
    }

    fn focus(&self, half_life: u32) -> Focus {
        let heat = self.heat(self.latest, half_life);
        let mut touched_at: Vec<i64> = vec![i64::MIN; self.graph.nodes.len()];
        self.events.iter().for_each(|e| touched_at[e.node as usize] = e.time);
        let symbols: Vec<usize> = (0..self.graph.nodes.len())
            .filter(|&i| {
                let n = &self.graph.nodes[i];
                !n.qual.is_empty() && self.is_code(i as NodeIx)
            })
            .collect();
        let mut values: Vec<u64> = symbols.iter().map(|&i| heat[i].dev()).collect();
        values.sort_unstable_by(|a, b| b.cmp(a));
        let total: u64 = values.iter().sum();
        let mut running = 0;
        let half_of_heat_in = values
            .iter()
            .take_while(|v| {
                let more = running * 2 < total;
                running += **v;
                more
            })
            .count();
        let horizon = self.latest - 8 * i64::from(half_life);
        let sum = symbols.iter().fold(Heat::default(), |a, &i| a.merge(heat[i]));
        Focus {
            symbols: symbols.len(),
            half_of_heat_in,
            cold: symbols.iter().filter(|&&i| touched_at[i] < horizon).count(),
            ci: round(to_f64(sum.ci)),
            delta: round(to_f64(sum.delta)),
        }
    }

    fn flow(&self) -> Flow {
        let mut out = Flow::default();
        let (mut cycles, mut recent, mut all) = (Vec::new(), 0, 0);
        let mut first = i64::MAX;
        for r in &self.repos {
            for a in &r.arrivals {
                let time = r.commits[a.commit as usize].commit_time;
                first = first.min(time);
                all += 1;
                recent += usize::from(time > self.latest - RECENT);
                match a.how {
                    How::Merge => out.merges += 1,
                    How::Content => out.by_content += 1,
                    How::Direct => out.direct += 1,
                }
                cycles.extend(a.cycle_time);
            }
        }
        if all > 0 {
            // A young project is measured over its life, not over 90 days it did not have.
            let weeks = (self.latest - first).clamp(7 * DAY, RECENT) as f64 / (7 * DAY) as f64;
            out.arrivals_per_week = round(recent as f64 / weeks);
            out.cycle_coverage = round(cycles.len() as f64 / all as f64);
        }
        out.cycle_p50 = percentile(&mut cycles, 50);
        out.cycle_p90 = percentile(&mut cycles, 90);
        out
    }

    fn revert_summary(&self) -> RevertSummary {
        let mut out = RevertSummary::default();
        let mut changed = 0;
        for r in &self.repos {
            let exact = r.reverts.exact.iter().filter(|u| u.kind == UndoKind::Revert).count();
            out.exact += exact;
            out.reapplied += r.reverts.exact.len() - exact;
            out.partial += r.reverts.partial.len();
            changed += r.reverts.changed;
        }
        if changed > 0 {
            out.rate = round(out.exact as f64 / changed as f64);
        }
        out
    }
}

// ---- commits, reverts, timeline ----

#[derive(Clone, Debug, Serialize)]
pub struct CommitRef {
    pub repo: String,
    pub oid: String,
    pub subject: String,
    pub author: String,
    pub time: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct RevertRow {
    pub kind: &'static str,
    pub by: CommitRef,
    /// The undone commit, for exact reverts.
    pub of: Option<CommitRef>,
    /// Seconds between the two.
    pub after: Option<i64>,
    pub symbols: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Timeline {
    /// Seconds per bucket.
    pub step: i64,
    pub buckets: Vec<Bucket>,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Bucket {
    pub start: i64,
    /// Symbol changes on trunk, and on branches that have not landed.
    pub ci: u32,
    pub delta: u32,
    pub added: u32,
    pub removed: u32,
    /// Symbols alive on trunk at the end of the bucket.
    pub symbols: i64,
    pub arrivals: u32,
}

impl Model {
    fn commit_ref(&self, r: &RepoModel, c: u32) -> CommitRef {
        let commit = &r.commits[c as usize];
        CommitRef {
            repo: r.repo.name.clone(),
            oid: commit.oid.short(),
            subject: commit.subject.clone(),
            author: commit.author.clone(),
            time: commit.commit_time,
        }
    }

    /// Newest first.
    pub fn reverts(&self, limit: usize) -> Vec<RevertRow> {
        let mut out = Vec::new();
        for (i, r) in self.repos.iter().enumerate() {
            for u in &r.reverts.exact {
                let (by, of) = (self.commit_ref(r, u.by), self.commit_ref(r, u.of));
                let kind = if u.kind == UndoKind::Revert { "revert" } else { "reapply" };
                let after = Some((by.time - of.time).max(0));
                let symbols = self.symbols_of(i as u32, u.by);
                out.push(RevertRow { kind, by, of: Some(of), after, symbols });
            }
            for ((c, _), nodes) in r.reverts.partial.iter().zip(&r.restored) {
                out.push(RevertRow {
                    kind: "partial",
                    by: self.commit_ref(r, *c),
                    of: None,
                    after: None,
                    symbols: nodes.iter().take(20).map(|&n| self.graph.node(n).id()).collect(),
                });
            }
        }
        out.sort_by(|a, b| b.by.time.cmp(&a.by.time).then_with(|| a.by.oid.cmp(&b.by.oid)));
        out.truncate(limit);
        out
    }

    fn symbols_of(&self, repo: u32, commit: u32) -> Vec<String> {
        let time = self.repos[repo as usize].commits[commit as usize].commit_time;
        let from = self.events.partition_point(|e| e.time < time);
        self.events[from..]
            .iter()
            .take_while(|e| e.time == time)
            .filter(|e| (e.repo, e.commit) == (repo, commit))
            .map(|e| e.node)
            // In order, because events are sorted by node within a commit.
            .collect::<BTreeSet<NodeIx>>()
            .into_iter()
            .take(20)
            .map(|n| self.graph.node(n).id())
            .collect()
    }

    /// Activity over the whole life of the index, in at most about 200 buckets.
    pub fn timeline(&self) -> Timeline {
        let first = self
            .events
            .first()
            .map(|e| e.time)
            .into_iter()
            .chain(self.repos.iter().flat_map(|r| r.births.first().map(|b| b.time)))
            .min();
        let Some(first) = first else { return Timeline { step: DAY, buckets: Vec::new() } };
        let span = self.latest - first;
        let step = [3600, 6 * 3600, DAY, 7 * DAY, 28 * DAY, 91 * DAY]
            .into_iter()
            .find(|s| span / s <= 200)
            .unwrap_or(364 * DAY);
        let base = first.div_euclid(step) * step;
        let count = ((self.latest - base) / step + 1) as usize;
        let mut buckets: Vec<Bucket> = (0..count)
            .map(|i| Bucket { start: base + i as i64 * step, ..Default::default() })
            .collect();
        let at = |t: i64| (((t - base) / step).max(0) as usize).min(count - 1);
        for e in &self.events {
            let b = &mut buckets[at(e.time)];
            *(if e.dev { &mut b.delta } else { &mut b.ci }) += 1;
        }
        let mut net = vec![0i64; count];
        for r in &self.repos {
            for birth in &r.births {
                let i = at(birth.time);
                net[i] += i64::from(birth.delta);
                let side =
                    if birth.delta > 0 { &mut buckets[i].added } else { &mut buckets[i].removed };
                *side += birth.delta.unsigned_abs();
            }
            for a in &r.arrivals {
                buckets[at(r.commits[a.commit as usize].commit_time)].arrivals += 1;
            }
        }
        // A shallow clone has symbols that no commit in it added. What is there now, less what
        // came since, is what it began with.
        let cut: Vec<&RepoModel> = self
            .repos
            .iter()
            .filter(|r| {
                let trunk = &r.partition.trunk;
                (0..).zip(&r.commits).any(|(i, c)| c.boundary && trunk.contains(i))
            })
            .collect();
        let now = self.graph.nodes.iter().enumerate().filter(|(i, n)| {
            !n.qual.is_empty()
                && cut.iter().any(|r| r.repo.name == n.repo)
                && !self.pending.contains(&(*i as NodeIx))
        });
        let since: i64 = cut.iter().flat_map(|r| &r.births).map(|b| i64::from(b.delta)).sum();
        let mut alive = now.count() as i64 - since;
        for (b, n) in buckets.iter_mut().zip(net) {
            alive += n;
            b.symbols = alive;
        }
        Timeline { step, buckets }
    }
}

// ---- branches ----

#[derive(Clone, Debug, Serialize)]
pub struct Contention {
    pub branches: Vec<BranchRow>,
    pub overlaps: Vec<OverlapRow>,
    pub crossings: Vec<CrossingRow>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BranchRow {
    pub repo: String,
    pub name: String,
    pub state: &'static str,
    pub ahead: u32,
    pub symbols: u32,
    /// How many of those symbols another active branch is also changing.
    pub contended: u32,
    pub last: CommitRef,
}

#[derive(Clone, Debug, Serialize)]
pub struct OverlapRow {
    pub id: String,
    pub name: String,
    pub path: String,
    pub branches: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct CrossingRow {
    /// Being changed on `changed_on`...
    pub callee: String,
    pub changed_on: String,
    /// ...while this, which uses it, is being changed on `used_on`.
    pub caller: String,
    pub used_on: String,
}

/// Branches compared at once, newest first. Comparison is pairwise per symbol.
const MAX_COMPARED: usize = 200;

impl Model {
    pub fn contention(&self) -> Contention {
        let mut out = Contention { branches: vec![], overlaps: vec![], crossings: vec![] };
        // Per symbol, the active branches changing it. Node ids tell repositories apart.
        let mut changing: HashMap<NodeIx, Vec<&str>> = HashMap::new();
        for r in &self.repos {
            let mut active: Vec<&crate::model::Branch> =
                r.branches.iter().filter(|b| r.state(b, self.latest) == "active").collect();
            active.sort_by_key(|b| {
                (std::cmp::Reverse(r.commits[b.tip as usize].commit_time), b.name.clone())
            });
            active.truncate(MAX_COMPARED);
            for b in &active {
                for &n in b.work.touched.keys() {
                    changing.entry(n).or_default().push(&b.name);
                }
            }
            let work: Vec<_> = active.iter().map(|b| b.work.clone()).collect();
            let overlaps = contention::overlaps(&r.dag, &work);
            let busy: HashSet<NodeIx> =
                work.iter().flat_map(|w| w.touched.keys().copied()).collect();
            let uses = self
                .graph
                .edges
                .iter()
                .filter(|(s, d, k, _)| k.is_dependency() && busy.contains(s) && busy.contains(d))
                .map(|(s, d, _, _)| (s, d));
            let crossings = contention::crossings(&r.dag, &work, uses);

            let mut contended: HashMap<u32, u32> = HashMap::new();
            overlaps
                .iter()
                .flat_map(|o| &o.branches)
                .for_each(|b| *contended.entry(*b).or_default() += 1);
            let name = |b: u32| active[b as usize].name.clone();
            out.overlaps.extend(overlaps.iter().map(|o| OverlapRow {
                id: self.graph.node(o.key).id(),
                name: self.label(o.key),
                path: self.graph.node(o.key).path.clone(),
                branches: o.branches.iter().map(|b| name(*b)).collect(),
            }));
            out.crossings.extend(crossings.iter().map(|c| CrossingRow {
                callee: self.graph.node(c.callee).id(),
                changed_on: name(c.callee_branch),
                caller: self.graph.node(c.caller).id(),
                used_on: name(c.caller_branch),
            }));
            for b in r.side_branches() {
                let at = active.iter().position(|a| std::ptr::eq(*a, b));
                out.branches.push(BranchRow {
                    repo: r.repo.name.clone(),
                    name: b.name.clone(),
                    state: r.state(b, self.latest),
                    ahead: b.ahead,
                    symbols: b.work.touched.len() as u32,
                    contended: at.and_then(|i| contended.get(&(i as u32)).copied()).unwrap_or(0),
                    last: self.commit_ref(r, b.tip),
                });
            }
        }
        // Branches of different repositories share no commits, so every pair is independent.
        for (caller, callee, _, _) in self.graph.edges.iter().filter(|e| e.2.is_dependency()) {
            let (from, to) = (self.graph.node(caller), self.graph.node(callee));
            if from.repo == to.repo {
                continue;
            }
            let (Some(using), Some(changed)) = (changing.get(&caller), changing.get(&callee))
            else {
                continue;
            };
            for (changed_on, used_on) in
                changed.iter().flat_map(|c| using.iter().map(move |u| (*c, *u)))
            {
                out.crossings.push(CrossingRow {
                    callee: to.id(),
                    changed_on: format!("{}:{changed_on}", to.repo),
                    caller: from.id(),
                    used_on: format!("{}:{used_on}", from.repo),
                });
            }
        }
        out.crossings.sort();
        out.crossings.dedup();
        out.branches.sort_by_key(|b| {
            let order = ["active", "stale", "landed"].iter().position(|s| *s == b.state);
            (order, std::cmp::Reverse(b.contended), std::cmp::Reverse(b.last.time), b.name.clone())
        });
        out.overlaps.sort_by(|a, b| b.branches.len().cmp(&a.branches.len()).then(a.id.cmp(&b.id)));
        out
    }
}

// ---- coupling ----

#[derive(Clone, Debug, Serialize)]
pub struct CouplingRow {
    pub a: String,
    pub b: String,
    /// Commits that changed both.
    pub together: u32,
    /// Share of the less-changed file's commits that also changed the other.
    pub percent: u32,
    /// Whether the code itself says these are related. When it does not, the coupling is
    /// knowledge that lives only in people's heads.
    pub linked: bool,
}

impl Model {
    pub fn coupling(&self, limit: usize, hidden_only: bool) -> Vec<CouplingRow> {
        let mut sets: BTreeMap<(u32, u32), BTreeSet<NodeIx>> = BTreeMap::new();
        for e in self.events.iter().filter(|e| self.is_code(e.node)) {
            if self.graph.node(e.node).language.is_some()
                && let Some(f) = self.at_level(e.node, Level::File)
            {
                sets.entry((e.repo, e.commit)).or_default().insert(f);
            }
        }
        let sets: Vec<Vec<NodeIx>> = sets.into_values().map(|s| s.into_iter().collect()).collect();
        let pairs = coupling::pairs(sets.iter().map(Vec::as_slice), 25, 3);
        let mut linked: HashSet<(NodeIx, NodeIx)> = HashSet::new();
        for (s, d, _, _) in self.graph.edges.iter().filter(|e| e.2.is_dependency()) {
            if let (Some(a), Some(b)) =
                (self.at_level(s, Level::File), self.at_level(d, Level::File))
            {
                linked.insert((a.min(b), a.max(b)));
            }
        }
        pairs
            .into_iter()
            .map(|p| CouplingRow {
                a: self.graph.node(p.a).id(),
                b: self.graph.node(p.b).id(),
                together: p.together,
                percent: p.percent(),
                linked: linked.contains(&(p.a.min(p.b), p.a.max(p.b))),
            })
            .filter(|c| !(hidden_only && c.linked))
            .take(limit)
            .collect()
    }
}

// ---- one node ----

#[derive(Clone, Debug, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub row: HotRow,
    pub end: u32,
    pub parent: Option<String>,
    pub language: Option<&'static str>,
    pub vendored: bool,
    pub generated: bool,
    pub versions: Vec<String>,
    pub children: Vec<HotRow>,
    pub uses: Vec<Link>,
    pub used_by: Vec<Link>,
    /// A method whose name others share, or that is too common to match on. Calls to it
    /// through a value are not in `used_by`, because linking them would be a guess.
    pub calls_may_be_missing: bool,
    /// Everything that could be affected by a change here, by distance.
    pub blast_radius: Vec<u32>,
    /// Everyone who changed it, most commits first. How many is `authors`.
    pub people: Vec<AuthorShare>,
    pub history: Vec<HistoryRow>,
    /// Active branches changing this right now.
    pub in_flight_on: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Link {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub provenance: &'static str,
    pub count: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct AuthorShare {
    pub name: String,
    pub commits: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct HistoryRow {
    #[serde(flatten)]
    pub commit: CommitRef,
    pub verb: &'static str,
    /// On a branch, not on trunk.
    pub dev: bool,
    /// Symbols the whole commit touched.
    pub breadth: u32,
}

const MAX_BLAST_DEPTH: u32 = 8;

impl Model {
    /// All descendants of a node, itself included.
    fn subtree(&self, root: NodeIx) -> HashSet<NodeIx> {
        let mut out = HashSet::new();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            out.insert(n);
            stack.extend(&self.children[n as usize]);
        }
        out
    }

    pub fn detail(&self, n: NodeIx, half_life: u32, history_limit: usize) -> Detail {
        self.details(half_life).of(n, history_limit)
    }

    /// What every [`Detail`] needs, worked out once. For asking about many nodes.
    pub fn details(&self, half_life: u32) -> Details<'_> {
        let mut events: HashMap<NodeIx, Vec<u32>> = HashMap::new();
        for (i, e) in self.events.iter().enumerate() {
            events.entry(e.node).or_default().push(i as u32);
        }
        let mut in_flight: HashMap<NodeIx, Vec<&str>> = HashMap::new();
        for r in &self.repos {
            for b in r.branches.iter().filter(|b| r.state(b, self.latest) == "active") {
                for &n in b.work.touched.keys() {
                    in_flight.entry(n).or_default().push(&b.name);
                }
            }
        }
        let mut methods: HashMap<MethodKey, u32> = HashMap::new();
        for node in self.graph.nodes.iter().filter(|n| n.kind == NodeKind::Method) {
            *methods.entry(method_key(node)).or_default() += 1;
        }
        Details {
            model: self,
            now: self.roll_up(self.heat(self.latest, half_life)),
            long: self.roll_up(self.heat(self.latest, half_life.saturating_mul(4))),
            events,
            in_flight,
            methods,
        }
    }
}

type MethodKey<'a> = (&'a str, Option<cgraph_lang::outline::Language>, &'a str);

/// Methods alike in this are candidates for the same call.
fn method_key(node: &cgraph_lang::link::Node) -> MethodKey<'_> {
    let last = node.name.rsplit('.').next().unwrap_or(&node.name);
    (&node.repo, node.language, last)
}

pub struct Details<'a> {
    model: &'a Model,
    now: Vec<Heat>,
    long: Vec<Heat>,
    /// Indices into `Model::events`, ascending.
    events: HashMap<NodeIx, Vec<u32>>,
    in_flight: HashMap<NodeIx, Vec<&'a str>>,
    methods: HashMap<MethodKey<'a>, u32>,
}

impl Details<'_> {
    pub fn of(&self, n: NodeIx, history_limit: usize) -> Detail {
        let m = self.model;
        let node = m.graph.node(n);
        let inside = m.subtree(n);
        let mut own: Vec<u32> =
            inside.iter().filter_map(|x| self.events.get(x)).flatten().copied().collect();
        own.sort_unstable();

        let mut activity: HashMap<NodeIx, Activity> = HashMap::new();
        let mut authors: BTreeMap<&str, (String, Commits)> = BTreeMap::new();
        let mut history: Vec<HistoryRow> = Vec::new();
        let mut shown: HashSet<(u32, u32)> = HashSet::new();
        for e in own.iter().rev().map(|&i| &m.events[i as usize]) {
            // Credit the node and whichever of its children holds the event.
            let mut at = e.node;
            let mut credited = vec![n];
            while at != n {
                let parent = m.graph.node(at).parent.expect("inside the subtree");
                if parent == n {
                    credited.push(at);
                }
                at = parent;
            }
            for c in credited {
                let a = activity.entry(c).or_default();
                a.commits.insert((e.repo, e.commit));
                a.authors.insert(m.author(e));
                a.last = a.last.max(Some(e.time));
            }
            let r = &m.repos[e.repo as usize];
            let c = &r.commits[e.commit as usize];
            let share =
                authors.entry(&c.email).or_insert_with(|| (c.author.clone(), HashSet::new()));
            share.1.insert((e.repo, e.commit));
            if shown.insert((e.repo, e.commit)) && history.len() < history_limit {
                history.push(HistoryRow {
                    commit: m.commit_ref(r, e.commit),
                    verb: match e.verb {
                        _ if e.node != n || e.gone => "modified",
                        Verb::Added => "added",
                        Verb::Modified => "modified",
                        Verb::Removed => "removed",
                    },
                    dev: e.dev,
                    breadth: e.breadth,
                });
            }
        }
        let outside_users = |of: NodeIx| {
            let within = if of == n { inside.clone() } else { m.subtree(of) };
            within
                .iter()
                .flat_map(|&x| m.adjacency.neighbors(x, Direction::Dependents))
                .filter(|d| !within.contains(d))
                .collect::<HashSet<_>>()
                .len() as u32
        };
        let row = |of: NodeIx| {
            let node = m.graph.node(of);
            let (h, a) = (self.now[of as usize], activity.get(&of));
            HotRow {
                id: node.id(),
                name: if node.kind == NodeKind::File { node.name.clone() } else { m.label(of) },
                kind: node.kind.name(),
                repo: node.repo.clone(),
                path: node.path.clone(),
                line: node.start,
                ci: round(to_f64(h.ci)),
                delta: round(to_f64(h.delta)),
                dev: round(to_f64(h.dev())),
                score: round(to_f64(h.dev())),
                momentum: momentum(h.dev(), self.long[of as usize].dev()).map(round),
                commits: a.map_or(0, |a| a.commits.len() as u32),
                authors: a.map_or(0, |a| a.authors.len() as u32),
                last_touched: a.and_then(|a| a.last),
                dependents: outside_users(of),
                pending: m.pending.contains(&of),
            }
        };
        let mut children: Vec<HotRow> = m.children[n as usize].iter().map(|&c| row(c)).collect();
        children.sort_by(|a, b| b.dev.total_cmp(&a.dev).then_with(|| a.line.cmp(&b.line)));

        let (mut uses, mut used_by) = (BTreeMap::new(), BTreeMap::new());
        let link =
            |side: &mut BTreeMap<_, Evidence>, other: NodeIx, kind: EdgeKind, ev: Evidence| {
                let all = side
                    .entry((other, kind))
                    .or_insert(Evidence { provenance: ev.provenance, count: 0 });
                // One well-founded link is enough to know that the two are linked.
                all.provenance = all.provenance.max(ev.provenance);
                all.count += ev.count;
            };
        for &x in &inside {
            for (direction, side) in
                [(Direction::Dependencies, &mut uses), (Direction::Dependents, &mut used_by)]
            {
                for &other in
                    m.adjacency.neighbors(x, direction).iter().filter(|o| !inside.contains(o))
                {
                    let (s, d) =
                        if direction == Direction::Dependencies { (x, other) } else { (other, x) };
                    for kind in EdgeKind::ALL.into_iter().filter(|k| k.is_dependency()) {
                        if let Some(ev) = m.graph.edges.get(s, d, kind) {
                            link(side, other, kind, ev);
                        }
                    }
                }
            }
        }
        let ordered = |side: BTreeMap<(NodeIx, EdgeKind), Evidence>| {
            let draw = |((other, kind), ev): ((NodeIx, EdgeKind), Evidence)| Link {
                id: m.graph.node(other).id(),
                name: m.label(other),
                kind: kind.name(),
                provenance: ev.provenance.name(),
                count: ev.count,
            };
            let mut v: Vec<Link> = side.into_iter().map(draw).collect();
            v.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.id.cmp(&b.id)));
            v
        };

        let roots: Vec<NodeIx> = inside.iter().copied().collect();
        let reach = m.adjacency.closure(&roots, Direction::Dependents, MAX_BLAST_DEPTH);
        let mut blast_radius = Vec::new();
        for &d in reach.values().filter(|d| **d > 0) {
            if blast_radius.len() < d as usize {
                blast_radius.resize(d as usize, 0);
            }
            blast_radius[d as usize - 1] += 1;
        }

        let mut people: Vec<AuthorShare> = authors
            .into_values()
            .map(|(name, c)| AuthorShare { name, commits: c.len() as u32 })
            .collect();
        people.sort_by(|a, b| b.commits.cmp(&a.commits).then_with(|| a.name.cmp(&b.name)));

        let in_flight_on: BTreeSet<&str> =
            inside.iter().filter_map(|x| self.in_flight.get(x)).flatten().copied().collect();
        Detail {
            row: row(n),
            end: node.end,
            parent: node.parent.map(|p| m.graph.node(p).id()),
            language: node.language.map(|l| l.name()),
            vendored: node.vendored,
            generated: node.generated,
            versions: node.versions.iter().cloned().collect(),
            children,
            uses: ordered(uses),
            used_by: ordered(used_by),
            calls_may_be_missing: node.kind == NodeKind::Method
                && (too_common(method_key(node).2) || self.methods[&method_key(node)] > 1),
            blast_radius,
            people,
            history,
            in_flight_on: in_flight_on.into_iter().map(str::to_string).collect(),
        }
    }
}

// ---- neighbourhood ----

#[derive(Clone, Debug, Serialize)]
pub struct Neighborhood {
    pub root: String,
    pub direction: &'static str,
    pub nodes: Vec<NeighborRow>,
    pub edges: Vec<EdgeRow>,
    /// Nodes left out because of the limit.
    pub omitted: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct NeighborRow {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub path: String,
    pub line: u32,
    pub distance: u32,
    pub heat: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct EdgeRow {
    pub from: String,
    pub to: String,
    pub kind: &'static str,
    pub provenance: &'static str,
}

impl Model {
    /// What surrounds a node, out to `depth`. Files and directories stand for everything
    /// inside them.
    pub fn neighborhood(
        &self,
        n: NodeIx,
        direction: Direction,
        depth: u32,
        limit: usize,
    ) -> Neighborhood {
        let inside = self.subtree(n);
        let roots: Vec<NodeIx> = inside.iter().copied().collect();
        let reached = self.adjacency.closure(&roots, direction, depth);
        let heat = self.roll_up(self.heat(self.latest, DEFAULT_HALF_LIFE));
        let mut order: Vec<(u32, NodeIx)> = reached
            .into_iter()
            .filter(|(m, d)| {
                *d > 0
                    || *m == n
                    || self.adjacency.neighbors(*m, direction).iter().any(|x| !inside.contains(x))
            })
            .map(|(m, d)| (d, m))
            .collect();
        order.sort_by_key(|&(d, m)| (d, std::cmp::Reverse(heat[m as usize].dev()), m));
        let omitted = order.len().saturating_sub(limit);
        order.truncate(limit);
        let kept: HashSet<NodeIx> = order.iter().map(|(_, m)| *m).collect();
        Neighborhood {
            root: self.graph.node(n).id(),
            direction: match direction {
                Direction::Dependents => "dependents",
                Direction::Dependencies => "dependencies",
            },
            nodes: order
                .iter()
                .map(|&(distance, m)| {
                    let node = self.graph.node(m);
                    NeighborRow {
                        id: node.id(),
                        name: self.label(m),
                        kind: node.kind.name(),
                        path: node.path.clone(),
                        line: node.start,
                        distance,
                        heat: round(to_f64(heat[m as usize].dev())),
                    }
                })
                .collect(),
            edges: self
                .graph
                .edges
                .iter()
                .filter(|(s, d, k, _)| k.is_dependency() && kept.contains(s) && kept.contains(d))
                .map(|(s, d, k, e)| EdgeRow {
                    from: self.graph.node(s).id(),
                    to: self.graph.node(d).id(),
                    kind: k.name(),
                    provenance: e.provenance.name(),
                })
                .collect(),
            omitted,
        }
    }
}

// ---- the whole map, for drawing ----

/// Columnar and index-based, because it can hold tens of thousands of rows.
#[derive(Clone, Debug, Serialize)]
pub struct Map {
    pub nodes: Vec<MapNode>,
    /// `[from, to, kind, provenance]`, indexing `nodes`, `edge_kinds` and `provenances`.
    pub edges: Vec<[u32; 4]>,
    pub edge_kinds: Vec<&'static str>,
    pub provenances: Vec<&'static str>,
    /// `[node, time, weight in millionths, dev]` in time order. Decay is left to the viewer,
    /// which is what lets it replay history smoothly. In a long history the oldest events
    /// are added up per node and period, so none is missing but their times are coarse.
    pub events: Vec<[i64; 4]>,
    pub latest: i64,
    /// Code left out because of the limit. Its heat and links are on its nearest shown ancestor.
    pub omitted: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct MapNode {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub parent: Option<u32>,
    pub tokens: u32,
    pub dependents: u32,
    /// First change on record.
    pub born: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
}

const MAX_MAP_EVENTS: usize = 60_000;

/// Fit events into about `limit` rows. The newest half of them stay as they are; older ones
/// are summed per node and period, with the period growing until they fit. A sum is dated at
/// the end of what it covers, so nothing shows before it happened.
fn condense(events: Vec<[i64; 4]>, limit: usize) -> Vec<[i64; 4]> {
    if events.len() <= limit {
        return events;
    }
    let (old, recent) = events.split_at(events.len() - limit / 2);
    let mut period = DAY;
    loop {
        let mut sums: BTreeMap<(i64, i64, i64), (i64, i64)> = BTreeMap::new();
        for &[node, time, weight, dev] in old {
            let sum = sums.entry((time.div_euclid(period), node, dev)).or_insert((time, 0));
            *sum = (sum.0.max(time), sum.1 + weight);
        }
        // Ten-year periods are as good as one: then the number of nodes is the limit.
        if sums.len() <= limit - recent.len() || period > 3650 * DAY {
            let mut out: Vec<[i64; 4]> = sums
                .into_iter()
                .map(|((_, node, dev), (time, weight))| [node, time, weight, dev])
                .collect();
            out.sort_by_key(|e| e[1]);
            out.extend(recent);
            return out;
        }
        period *= 2;
    }
}

impl Model {
    pub fn map(&self, limit: usize) -> Map {
        let heat = self.roll_up(self.heat(self.latest, DEFAULT_HALF_LIFE * 4));
        let mut born: Vec<Option<i64>> = vec![None; self.graph.nodes.len()];
        for e in &self.events {
            born[e.node as usize].get_or_insert(e.time);
        }
        for i in (0..born.len()).rev() {
            if let (Some(p), Some(b)) = (self.graph.nodes[i].parent, born[i]) {
                let p = &mut born[p as usize];
                *p = Some(p.map_or(b, |x| x.min(b)));
            }
        }

        // Structure first, then the busiest and the most used symbols in turn until the limit:
        // code that is quiet but relied on everywhere matters as much as what is hot.
        let users = |n: NodeIx| self.adjacency.neighbors(n, Direction::Dependents).len();
        let mut turn: Vec<u32> = vec![u32::MAX; self.graph.nodes.len()];
        let mut line: Vec<NodeIx> = (0..self.graph.nodes.len() as NodeIx).collect();
        let mut queue = |line: &[NodeIx]| {
            for (at, &n) in line.iter().enumerate() {
                turn[n as usize] = turn[n as usize].min(at as u32);
            }
        };
        line.sort_by_cached_key(|&n| (std::cmp::Reverse(heat[n as usize].dev()), n));
        queue(&line);
        line.sort_by_cached_key(|&n| (std::cmp::Reverse(users(n)), n));
        queue(&line);
        let tier = |n: NodeIx| {
            let node = self.graph.node(n);
            let kind = match node.kind {
                NodeKind::Repo => 0,
                NodeKind::Directory => 1,
                NodeKind::File if node.language.is_some() => 2,
                NodeKind::External => 4,
                NodeKind::File => 5,
                _ => 3,
            };
            kind + if self.is_code(n) { 0 } else { 6 }
        };
        let mut order: Vec<NodeIx> = (0..self.graph.nodes.len() as NodeIx).collect();
        order.sort_by_cached_key(|&n| (tier(n), turn[n as usize], n));
        let mut keep: HashSet<NodeIx> = HashSet::new();
        for n in order {
            if keep.len() >= limit {
                break;
            }
            // A node needs its ancestors. They usually rank higher and are already in.
            let mut at = Some(n);
            while let Some(a) = at
                && keep.insert(a)
            {
                at = self.graph.node(a).parent;
            }
        }
        let mut kept: Vec<NodeIx> = keep.into_iter().collect();
        kept.sort_unstable();
        let new_ix: HashMap<NodeIx, u32> =
            kept.iter().enumerate().map(|(i, n)| (*n, i as u32)).collect();
        let shown = |mut n: NodeIx| loop {
            if let Some(&i) = new_ix.get(&n) {
                return Some(i);
            }
            n = self.graph.node(n).parent?;
        };

        let edge_kinds = ["imports", "calls", "references", "implements", "depends_on"];
        let provenances = ["inferred", "syntax", "lockfile", "vendor", "index"];
        let mut edges: BTreeSet<[u32; 4]> = BTreeSet::new();
        for (s, d, kind, e) in self.graph.edges.iter().filter(|e| e.2.is_dependency()) {
            if let (Some(a), Some(b)) = (shown(s), shown(d))
                && a != b
            {
                let at =
                    |list: &[&str], x: &str| list.iter().position(|l| *l == x).unwrap_or(0) as u32;
                edges.insert([
                    a,
                    b,
                    at(&edge_kinds, kind.name()),
                    at(&provenances, e.provenance.name()),
                ]);
            }
        }
        let events: Vec<[i64; 4]> = self
            .events
            .iter()
            .filter_map(|e| {
                let weight = to_f64(cgraph_core::heat::breadth(cgraph_core::heat::ONE, e.breadth));
                // Never nothing, however many symbols shared the commit.
                let weight = ((weight * 1e6).round() as i64).max(1);
                Some([i64::from(shown(e.node)?), e.time, weight, i64::from(e.dev)])
            })
            .collect();
        let events = condense(events, MAX_MAP_EVENTS);
        Map {
            nodes: kept
                .iter()
                .map(|&n| {
                    let node = self.graph.node(n);
                    MapNode {
                        id: node.id(),
                        name: if node.qual.is_empty() {
                            node.name.clone()
                        } else {
                            node.qual.clone()
                        },
                        kind: node.kind.name(),
                        parent: node.parent.map(|p| new_ix[&p]),
                        tokens: node.tokens,
                        dependents: users(n) as u32,
                        born: born[n as usize],
                        pending: self.pending.contains(&n),
                        muted: !self.is_code(n)
                            || (node.kind == NodeKind::File && node.language.is_none())
                            || node.kind == NodeKind::External,
                    }
                })
                .collect(),
            edges: edges.into_iter().collect(),
            edge_kinds: edge_kinds.to_vec(),
            provenances: provenances.to_vec(),
            events,
            latest: self.latest,
            omitted: (0..self.graph.nodes.len() as NodeIx)
                .filter(|n| tier(*n) <= 3 && !new_ix.contains_key(n))
                .count(),
        }
    }
}

// ---- source ----

/// A file's text with the symbols that cover it, for a heat-annotated reading view.
#[derive(Clone, Debug, Serialize)]
pub struct Source {
    pub path: String,
    pub text: String,
    /// `[first line, last line, heat]`, outermost first.
    pub spans: Vec<(u32, u32, f64)>,
    /// The text as runs of `[length in UTF-16 units, class]`. Empty for languages not parsed.
    pub runs: Vec<(u32, TextClass)>,
}

impl Model {
    /// The file holding `n`, read from git at the indexed commit. `None` when it is not a
    /// file, or the repository is not reachable from here.
    pub fn source(&self, mut n: NodeIx, half_life: u32) -> Option<Source> {
        while self.graph.node(n).kind != NodeKind::File {
            n = self.graph.node(n).parent?;
        }
        let file = self.graph.node(n);
        let repo = &self.repos.iter().find(|r| r.repo.name == file.repo)?.repo;
        let location = std::path::Path::new(&repo.location);
        let text = crate::git::read_file(location, repo.trunk?, &file.path)?;
        let heat = self.heat(self.latest, half_life);
        let mut inside: Vec<NodeIx> = self.subtree(n).into_iter().filter(|x| *x != n).collect();
        inside.sort_unstable();
        let spans = inside
            .iter()
            .filter(|x| self.graph.node(**x).start > 0)
            .map(|&x| {
                let node = self.graph.node(x);
                (node.start, node.end, round(to_f64(heat[x as usize].dev())))
            })
            .collect();
        let runs = file.language.and_then(|l| highlight(l, text.as_bytes())).unwrap_or_default();
        Some(Source { path: file.path.clone(), text, spans, runs })
    }
}

#[cfg(test)]
mod tests {
    use super::condense;

    #[test]
    fn a_long_history_is_condensed_not_cut() {
        let events: Vec<[i64; 4]> =
            (0..10_000).map(|i| [i % 7, i * 5_000, 1 + i % 3, i % 2]).collect();
        let total = |list: &[[i64; 4]], node| -> i64 {
            list.iter().filter(|e| e[0] == node).map(|e| e[2]).sum()
        };
        let small = condense(events.clone(), 1_000);
        assert!(small.len() <= 1_000);
        assert!(small.is_sorted_by_key(|e| e[1]));
        assert_eq!(small[small.len() - 500..], events[9_500..]);
        for node in 0..7 {
            assert_eq!(total(&small, node), total(&events, node));
        }
        assert_eq!(condense(events.clone(), 10_000), events);
    }
}
