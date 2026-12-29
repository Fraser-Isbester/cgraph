//! How systems fit together, and the same question one level down inside each of them.
//!
//! An [`Atlas`] holds every link found between two places in git, at the level of files. A
//! [`View`] gathers those links between as many boxes as fit on a screen: systems at the top,
//! directories and files inside a system.

pub mod brief;

use crate::model::{DAY, Model};
use crate::survey::{
    self, Activity, Ground, Kind, Log, Past, RepoFacts, Source, Survey, System, order,
};
use crate::wiring::{self, Certainty, Peer, Wiring};
use anyhow::{Result, bail};
use cgraph_core::coupling;
use cgraph_core::layers;
use cgraph_lang::classify::{self, Class, file_name, parent};
use cgraph_lang::docs::{self, Mention};
use cgraph_lang::unit;
use cgraph_lang::uses::{self, Index, Role};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Boxes in one view. More than this and nobody reads them.
const MAX_NODES: usize = 36;
/// Fewer inside a system, where nearly everything is linked.
const MAX_INSIDE: usize = 24;
/// Commits that touch more systems than this are sweeps and connect nothing in particular.
const MAX_TOGETHER: usize = 8;
const MIN_TOGETHER: u32 = 5;
const MIN_PERCENT: u32 = 50;
const NEW: i64 = 180 * DAY;
const EVIDENCE: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkKind {
    /// Its code imports the other's.
    Imports,
    /// It calls a service that the other one serves, by a contract in git.
    Calls,
    /// It is configured with the other's address.
    Reaches,
    /// They tend to change in the same commits. This says nothing about why.
    Together,
}

/// Several files of one repository, or somebody else's software.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BoxKind {
    Program,
    Package,
    /// Systems, or parts of one, that share a directory.
    Group,
    /// A repository in which no system was found.
    Repository,
    Directory,
    File,
    /// Files directly in a directory whose subdirectories have boxes of their own.
    Loose,
    /// What did not fit.
    Rest,
    /// Somebody else's software that systems here talk to.
    External,
    /// It runs, and its code was not found.
    Unresolved,
}

#[derive(Clone, Debug, Serialize)]
pub struct Node {
    /// `repo:dir`, as elsewhere in cgraph, when there is one such place.
    pub id: String,
    pub name: String,
    pub kind: BoxKind,
    /// The scope that shows what is inside, if anything is.
    pub opens: Option<String>,
    /// Systems in it, or files.
    pub holds: usize,
    pub lines: usize,
    pub languages: Vec<(String, usize)>,
    pub about: Option<(String, String)>,
    pub commits: usize,
    pub recent_commits: usize,
    pub authors: Vec<(String, usize)>,
    pub first: Option<i64>,
    pub last: Option<i64>,
    pub activity: Activity,
    /// Began less than half a year ago in a repository that is older than that.
    pub new: bool,
    /// 0 is for what nothing else here uses.
    pub layer: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub kind: LinkKind,
    pub certainty: Certainty,
    /// Imports, services, addresses, or commits that touched both.
    pub count: usize,
    /// Some of what it rests on, each with where it was read.
    pub evidence: Vec<String>,
    /// There is a longer way from one to the other as well.
    pub implied: bool,
    /// It closes a cycle, and is the weakest link in it: it points from a lower layer up.
    pub against: bool,
}

/// A system on the other side of a link that leaves the view.
#[derive(Clone, Debug, Serialize)]
pub struct Outside {
    pub id: String,
    pub name: String,
    pub kind: LinkKind,
    pub certainty: Certainty,
    pub count: usize,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct View {
    /// `None` for everything.
    pub scope: Option<String>,
    /// From the top to here: id and name.
    pub trail: Vec<(String, String)>,
    pub about: Option<(String, String)>,
    pub as_of: i64,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub used_by: Vec<Outside>,
    pub uses: Vec<Outside>,
    /// Lines of code in languages whose imports are not read, so that links may be missing.
    pub unread: Vec<(String, usize)>,
    /// Examples, tests and tools that are not shown: systems, or files.
    pub hidden: usize,
    /// Repositories in the index that could not be read.
    pub missing: Vec<String>,
    /// The box to open first: the one that has nearly all of the code, if there is one.
    pub main: Option<String>,
}

/// A file or directory.
type Place = (usize, String);

struct Use {
    from: (usize, u32),
    to: Place,
    count: u32,
    line: u32,
}

struct Call {
    from: usize,
    to: usize,
    service: String,
    certainty: Certainty,
    at: String,
}

struct File {
    path: String,
    lines: usize,
    system: Option<usize>,
}

struct Repo {
    facts: RepoFacts,
    /// Code only.
    files: Vec<File>,
    by_path: HashMap<String, u32>,
    systems: HashMap<String, usize>,
    classes: BTreeMap<Class, usize>,
    /// What directories are, in the words of what is in them, and the file that says so.
    abouts: HashMap<String, (String, String)>,
    /// With the paths they mention.
    documents: Vec<(String, Vec<Mention>)>,
    /// Every file and directory, whatever it is for.
    present: HashSet<String>,
}

pub struct Atlas {
    pub survey: Survey,
    pub wiring: Wiring,
    repos: Vec<Repo>,
    logs: Vec<Log>,
    uses: Vec<Use>,
    calls: Vec<Call>,
    /// By system, with the commits that both changed in.
    together: Vec<(usize, usize, coupling::Pair)>,
    missing: Vec<String>,
}

impl Atlas {
    /// The repositories of an index, read from where they were indexed. `before` is an earlier
    /// answer for the same ones, which makes this faster.
    pub fn of_model(model: &Model, before: Option<&Atlas>) -> Result<Atlas> {
        let (mut sources, mut missing) = (Vec::new(), Vec::new());
        for r in &model.repos {
            let source = Source::of(&r.repo);
            // An index can be moved, or shared, without what it was made from.
            match git2::Repository::open(&source.path) {
                Ok(_) => sources.push(source),
                Err(_) => missing.push(r.repo.name.clone()),
            }
        }
        if sources.is_empty() {
            bail!(
                "systems are read from the repositories themselves, and they are no longer \
                 where they were indexed: {}",
                missing.join(", ")
            );
        }
        let logs = before.into_iter().flat_map(|b| b.repos.iter().zip(&b.logs));
        let logs: Vec<(&str, &Log)> =
            logs.map(|(r, log)| (r.facts.location.as_str(), log)).collect();
        Ok(Atlas { missing, ..Atlas::new(survey::read_again(&sources, &logs)?) })
    }

    pub fn new(ground: Ground) -> Atlas {
        let survey = survey::survey(&ground);
        let wiring = wiring::wiring(&ground);
        let index = index(&ground);
        let mut repos: Vec<Repo> = Vec::new();
        for (r, tip) in ground.tips.iter().enumerate() {
            let systems: HashMap<String, usize> = survey
                .systems
                .iter()
                .enumerate()
                .filter(|(_, s)| s.repo == tip.facts.name)
                .map(|(i, s)| (s.dir.clone(), i))
                .collect();
            let by_dir: HashMap<&str, usize> =
                systems.iter().map(|(d, i)| (d.as_str(), *i)).collect();
            let code = tip.entries.iter().filter(|e| e.class == Class::Code);
            let files: Vec<File> = code
                .map(|e| File {
                    path: e.path.clone(),
                    lines: e.lines,
                    system: survey::owner(&by_dir, &e.path),
                })
                .collect();
            let by_path = files.iter().enumerate().map(|(i, f)| (f.path.clone(), i as u32));
            let mut classes = BTreeMap::new();
            for e in &tip.entries {
                *classes.entry(e.class).or_default() += 1;
            }
            let mut present: HashSet<String> = HashSet::new();
            for e in &tip.entries {
                let mut at = e.path.as_str();
                while !at.is_empty() && present.insert(at.to_string()) {
                    at = parent(at);
                }
            }
            let owned = |(doc, path): (&str, &str)| (doc.to_string(), path.to_string());
            let mut abouts: HashMap<String, (String, String)> = survey::documented(tip)
                .into_iter()
                .map(|(dir, said)| (dir.to_string(), owned(said)))
                .collect();
            for e in tip.entries.iter().filter(|e| unit::is_readme(&e.path)) {
                if let Some(said) = e.text.as_deref().and_then(unit::readme_summary) {
                    abouts.insert(parent(&e.path).to_string(), (said, e.path.clone()));
                }
            }
            let documents = tip.entries.iter().filter(|e| docs::is_document(&e.path));
            debug_assert_eq!(r, repos.len());
            repos.push(Repo {
                abouts,
                documents: documents.map(|e| (e.path.clone(), e.mentions.clone())).collect(),
                present,
                facts: tip.facts.clone(),
                by_path: by_path.collect(),
                files,
                systems,
                classes,
            });
        }
        let mut uses: Vec<Use> = ground
            .tips
            .par_iter()
            .enumerate()
            .flat_map_iter(|(r, tip)| {
                let code = tip.entries.iter().filter(|e| e.class == Class::Code);
                let index = &index;
                // What an example uses is not what the software uses.
                let real =
                    |(_, e): &(usize, &survey::Entry)| !classify::is_support_dir(parent(&e.path));
                code.enumerate().filter(real).flat_map(move |(i, e)| {
                    let found = uses::resolved(index, r, &e.path, &e.imports);
                    found.into_iter().map(move |(to, (count, line))| Use {
                        from: (r, i as u32),
                        to,
                        count,
                        line,
                    })
                })
            })
            .collect();
        uses.extend(declared(&ground, &repos));
        let calls = calls(&ground, &repos);
        let mut atlas = Atlas {
            survey,
            wiring,
            repos,
            logs: ground.logs,
            uses,
            calls,
            together: Vec::new(),
            missing: Vec::new(),
        };
        atlas.together = atlas.changing_together();
        atlas
    }

    fn changing_together(&self) -> Vec<(usize, usize, coupling::Pair)> {
        let mut out = Vec::new();
        for (repo, log) in self.repos.iter().zip(&self.logs) {
            let of = |path: &str| {
                // Raising the same dependency in two manifests connects nothing.
                if classify::language(path).is_none() || unit::is_package_manifest(path) {
                    return None;
                }
                let i = self.owner(repo, path)?;
                (!self.survey.systems[i].support).then_some(i)
            };
            let sets = log.sets(of);
            let pairs = coupling::pairs(sets.iter().map(Vec::as_slice), MAX_TOGETHER, MIN_TOGETHER);
            let pairs = pairs.into_iter().filter(|p| p.percent() >= MIN_PERCENT);
            out.extend(pairs.map(|p| (p.a as usize, p.b as usize, p)));
        }
        out
    }

    fn owner(&self, repo: &Repo, path: &str) -> Option<usize> {
        let mut dir = path;
        loop {
            if let Some(i) = repo.systems.get(dir) {
                return Some(*i);
            }
            if dir.is_empty() {
                return None;
            }
            dir = parent(dir);
        }
    }

    /// Systems and how they are linked, or with a scope, what is inside one place.
    pub fn view(&self, scope: Option<&str>, all: bool) -> Result<View> {
        match scope {
            None => Ok(self.top(None, all)),
            Some(id) => {
                let Some((repo, dir)) = id.split_once(':') else {
                    bail!("{id:?} is not a place: ids are written `repository:directory`");
                };
                let Some(r) = self.repos.iter().position(|r| r.facts.name == repo) else {
                    bail!("no repository called {repo:?}");
                };
                // `dir/.` is the files of the system there, without the systems below it.
                let (dir, own) =
                    match dir.strip_suffix('.').filter(|d| d.is_empty() || d.ends_with('/')) {
                        Some(dir) => (dir, true),
                        None => (dir, false),
                    };
                let dir = dir.trim_end_matches('/');
                // A place that holds several systems is a smaller map of systems.
                let below = |s: &&System| s.repo == repo && survey::is_within(&s.dir, dir);
                let shown = |s: &&System| all || !s.support && s.lines > 0;
                let systems = self.survey.systems.iter().filter(below).filter(shown).count();
                if systems > 1 && !own {
                    return Ok(self.top(Some((r, dir)), all));
                }
                self.inside(r, dir, all)
            }
        }
    }

    /// Every system by name, with the scope that shows it.
    pub fn places(&self) -> Vec<(String, String)> {
        let shown = self.survey.systems.iter().filter(|s| !s.support && s.lines > 0);
        shown.map(|s| (s.id.clone(), s.name.clone())).collect()
    }

    /// The view of everything and of what can be opened from there, nearest first, until there
    /// are `limit`. Keyed by scope, which is empty for everything.
    pub fn views(&self, limit: usize) -> Vec<(String, View)> {
        let top = self.top(None, false);
        let mut seen: HashSet<String> = HashSet::new();
        let mut waiting: Vec<String> = Vec::new();
        let mut out: Vec<(String, View)> = vec![(String::new(), top)];
        let mut at = 0;
        while at < out.len() {
            let view = &out[at].1;
            let up = view.trail.iter().map(|(id, _)| id.clone());
            let nodes = up.chain(view.nodes.iter().filter_map(|n| n.opens.clone()));
            waiting.extend(nodes.filter(|id| seen.insert(id.clone())));
            at += 1;
            if at == out.len() {
                let room = limit.saturating_sub(out.len());
                waiting.truncate(room);
                out.par_extend(waiting.par_drain(..).filter_map(|id| {
                    let view = self.view(Some(&id), false).ok()?;
                    Some((id, view))
                }));
            }
        }
        out
    }

    fn top(&self, scope: Option<(usize, &str)>, all: bool) -> View {
        let systems = &self.survey.systems;
        let within = |s: &System| {
            scope.is_none_or(|(r, dir)| {
                s.repo == self.repos[r].facts.name && survey::is_within(&s.dir, dir)
            })
        };
        let shown: Vec<usize> = (0..systems.len())
            .filter(|i| {
                within(&systems[*i]) && (all || !systems[*i].support && systems[*i].lines > 0)
            })
            .collect();
        let hidden = systems.iter().filter(|s| within(s)).count() - shown.len();
        let repo_of: HashMap<&str, usize> =
            self.repos.iter().enumerate().map(|(i, r)| (r.facts.name.as_str(), i)).collect();
        let units: Vec<Unit> = shown
            .iter()
            .map(|i| {
                let s = &systems[*i];
                Unit { item: *i, repo: repo_of[s.repo.as_str()], path: &s.dir, weight: s.lines }
            })
            .collect();
        let start = match scope {
            Some((r, dir)) => vec![(r, dir.to_string())],
            None => (0..self.repos.len()).map(|r| (r, String::new())).collect(),
        };
        let cut = cut(&units, start, false);
        let mut sketch = Sketch::default();
        let mut node_of: HashMap<usize, usize> = HashMap::new();
        for g in &cut {
            let n = sketch.nodes.len();
            node_of.extend(g.units.iter().map(|u| (units[*u].item, n)));
            let members: Vec<&System> = g.units.iter().map(|u| &systems[units[*u].item]).collect();
            sketch.nodes.push(self.system_box(g, &members));
        }
        if scope.is_none() {
            for r in &self.repos {
                let has = shown.iter().any(|i| systems[*i].repo == r.facts.name);
                if !has && !r.classes.is_empty() {
                    sketch.nodes.push(self.bare_repository(r));
                }
            }
        }
        let by_id: HashMap<&str, usize> =
            systems.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
        let mut used_by = Gathered::default();
        let mut used = Gathered::default();
        let mut link = |sketch: &mut Sketch, a: usize, b: usize, found: Found| {
            if systems[a].support && !all || systems[b].support && !all {
                return;
            }
            match (node_of.get(&a), node_of.get(&b)) {
                (Some(a), Some(b)) => sketch.link(*a, *b, found),
                (Some(_), None) => used.add(b, found),
                (None, Some(_)) => used_by.add(a, found),
                (None, None) => {}
            }
        };
        for u in &self.uses {
            let from = &self.repos[u.from.0].files[u.from.1 as usize];
            let to = self.owner(&self.repos[u.to.0], &u.to.1);
            if let (Some(a), Some(b)) = (from.system, to)
                && a != b
            {
                link(&mut sketch, a, b, self.import(u));
            }
        }
        for c in &self.calls {
            let evidence = format!("{} ({})", c.service, c.at);
            let found = Found::new(LinkKind::Calls, c.certainty, 1, evidence);
            link(&mut sketch, c.from, c.to, found);
        }
        for t in &self.wiring.talks {
            let Some(&from) = by_id.get(t.from.as_str()) else { continue };
            let evidence = format!("{} ({})", t.said, t.at);
            let found = Found::new(LinkKind::Reaches, t.certainty, 1, evidence);
            match &t.to {
                Peer::System(id) => {
                    if let Some(&to) = by_id.get(id.as_str()) {
                        link(&mut sketch, from, to, found);
                    }
                }
                other => {
                    let Some(&a) = node_of.get(&from) else { continue };
                    let b = sketch.foreign(other);
                    sketch.link(a, b, found);
                }
            }
        }
        for (a, b, p) in &self.together {
            let evidence = format!("{} commits, {}% of the rarer one's", p.together, p.percent());
            let count = p.together as usize;
            let found = Found::new(LinkKind::Together, Certainty::Inferred, count, evidence);
            link(&mut sketch, *a, *b, found);
        }
        let mut unread: BTreeMap<&str, usize> = BTreeMap::new();
        for (language, lines) in shown.iter().flat_map(|i| &systems[*i].languages) {
            if !uses::is_read(language) && classify::has_modules(language) {
                *unread.entry(language).or_default() += lines;
            }
        }
        let name = |i: usize| (systems[i].id.clone(), systems[i].name.clone());
        View {
            scope: scope.map(|(r, dir)| self.id(r, dir)),
            trail: scope.map_or(Vec::new(), |(r, dir)| self.trail(r, dir)),
            about: None,
            as_of: self.survey.as_of,
            used_by: used_by.finish(name),
            uses: used.finish(name),
            unread: by_size(unread),
            hidden,
            missing: self.missing.clone(),
            ..sketch.finish()
        }
    }

    /// Directories and files under `dir` that belong to the same system as it does.
    fn inside(&self, r: usize, dir: &str, all: bool) -> Result<View> {
        let repo = &self.repos[r];
        let system = self.owner(repo, dir);
        let here = |f: &File| f.lines > 0 && f.system == system && survey::is_within(&f.path, dir);
        let units = repo.files.iter().enumerate().filter(|(_, f)| here(f));
        let units: Vec<Unit> =
            units.map(|(i, f)| Unit { item: i, repo: r, path: &f.path, weight: f.lines }).collect();
        let count = units.len();
        let supports = |u: &Unit| {
            classify::is_support_dir(
                parent(u.path)[dir.len().min(parent(u.path).len())..].trim_matches('/'),
            )
        };
        let (support, mut units): (Vec<Unit>, Vec<Unit>) =
            units.into_iter().partition(|u| !all && supports(u));
        if units.is_empty() {
            units = support;
        }
        if units.is_empty() {
            bail!("no code in {:?}", self.id(r, dir));
        }
        let hidden = count - units.len();
        let cut = cut(&units, vec![(r, dir.to_string())], true);
        let mut node_of: HashMap<u32, usize> = HashMap::new();
        let mut groups = Vec::new();
        for (n, g) in cut.iter().enumerate() {
            node_of.extend(g.units.iter().map(|u| (units[*u].item as u32, n)));
            groups.push(g);
        }
        // An import may name a directory. It means the files in it, or its nearest box.
        let mut box_of_dir: HashMap<&str, usize> = HashMap::new();
        for (n, g) in cut.iter().enumerate() {
            match g.kind {
                BoxKind::Directory | BoxKind::Loose => {
                    box_of_dir.insert(&g.dir, n);
                }
                BoxKind::Rest => {
                    for u in &g.units {
                        box_of_dir.entry(parent(units[*u].path)).or_insert(n);
                    }
                }
                _ => {}
            }
        }
        // A package of one file has the box of that file.
        for (n, g) in cut.iter().enumerate().filter(|(_, g)| g.kind == BoxKind::File) {
            let near = |o: &&Group| o.kind == BoxKind::File && parent(&o.dir) == parent(&g.dir);
            if parent(&g.dir) != dir && cut.iter().filter(near).count() == 1 {
                box_of_dir.entry(parent(&g.dir)).or_insert(n);
            }
        }
        let place = |path: &str| -> Option<usize> {
            if let Some(f) = repo.by_path.get(path) {
                return node_of.get(f).copied();
            }
            let mut at = path;
            loop {
                if let Some(n) = box_of_dir.get(at) {
                    let exact = at == path || cut[*n].kind != BoxKind::Loose;
                    return exact.then_some(*n);
                }
                if at.len() <= dir.len() {
                    return None;
                }
                at = parent(at);
            }
        };
        let mut sketch = Sketch::default();
        let pasts = self.logs[r]
            .past(cut.len(), |path| repo.by_path.get(path).and_then(|f| node_of.get(f).copied()));
        for (g, past) in groups.iter().zip(pasts) {
            sketch.nodes.push(self.file_box(g, &units, past, dir));
        }
        let mut used_by = Gathered::default();
        let mut used = Gathered::default();
        for u in &self.uses {
            let from = (u.from.0 == r).then(|| node_of.get(&u.from.1).copied()).flatten();
            let to = (u.to.0 == r).then(|| place(&u.to.1)).flatten();
            match (from, to) {
                (Some(a), Some(b)) => sketch.link(a, b, self.import(u)),
                (None, None) => {}
                (from, _) => {
                    // The other end is elsewhere, unless this was not found in here either.
                    let (end, path) = match from {
                        Some(_) => (u.to.0, u.to.1.as_str()),
                        None => {
                            let f = &self.repos[u.from.0].files[u.from.1 as usize];
                            (u.from.0, f.path.as_str())
                        }
                    };
                    let inside = end == r
                        && survey::is_within(path, dir)
                        && self.owner(repo, path) == system;
                    if !inside {
                        let side = if from.is_some() { &mut used } else { &mut used_by };
                        side.add(self.outside(end, path), self.import(u));
                    }
                }
            }
        }
        // Inside a system, links of the whole are still worth a mention at its door.
        let own = system.filter(|i| self.survey.systems[*i].dir == dir);
        if let Some(me) = own {
            for c in &self.calls {
                let evidence = format!("{} ({})", c.service, c.at);
                let found = Found::new(LinkKind::Calls, c.certainty, 1, evidence);
                if c.from == me {
                    used.add(self.name_of(c.to), found);
                } else if c.to == me {
                    used_by.add(self.name_of(c.from), found);
                }
            }
            let my_id = &self.survey.systems[me].id;
            for t in &self.wiring.talks {
                let evidence = format!("{} ({})", t.said, t.at);
                let found = Found::new(LinkKind::Reaches, t.certainty, 1, evidence);
                if t.from == *my_id {
                    used.add(self.peer_name(&t.to), found);
                } else if matches!(&t.to, Peer::System(s) if s == my_id) {
                    used_by.add(self.id_name(&t.from), found);
                }
            }
            for (a, b, p) in &self.together {
                let other = if *a == me { b } else { a };
                if *a == me || *b == me {
                    let evidence =
                        format!("{} commits, {}% of the rarer one's", p.together, p.percent());
                    let count = p.together as usize;
                    let found =
                        Found::new(LinkKind::Together, Certainty::Inferred, count, evidence);
                    used.add(self.name_of(*other), found);
                }
            }
        }
        let mut unread: BTreeMap<&str, usize> = BTreeMap::new();
        for u in &units {
            if let Some(l) = classify::language(u.path)
                && !uses::is_read(l)
                && classify::has_modules(l)
            {
                *unread.entry(l).or_default() += u.weight;
            }
        }
        Ok(View {
            scope: Some(self.id(r, dir)),
            trail: self.trail(r, dir),
            about: own.and_then(|i| self.survey.systems[i].about.clone()),
            as_of: self.survey.as_of,
            used_by: used_by.finish(|n| n),
            uses: used.finish(|n| n),
            unread: by_size(unread),
            hidden,
            missing: self.missing.clone(),
            ..sketch.finish()
        })
    }

    fn id(&self, repo: usize, dir: &str) -> String {
        format!("{}:{dir}", self.repos[repo].facts.name)
    }

    fn name_of(&self, system: usize) -> (String, String) {
        let s = &self.survey.systems[system];
        (s.id.clone(), s.name.clone())
    }

    fn id_name(&self, id: &str) -> (String, String) {
        let system = self.survey.systems.iter().find(|s| s.id == id);
        (id.to_string(), system.map_or(id, |s| &s.name).to_string())
    }

    fn peer_name(&self, peer: &Peer) -> (String, String) {
        match peer {
            Peer::System(id) => self.id_name(id),
            Peer::Image(n) | Peer::Store(n) | Peer::Unresolved(n) => (String::new(), n.clone()),
        }
    }

    /// What to call the far end of a link that leaves a view of files: its system, or in the
    /// same system, its directory.
    fn outside(&self, repo: usize, path: &str) -> (String, String) {
        match self.owner(&self.repos[repo], path) {
            Some(i) => self.name_of(i),
            None => {
                let top = path.split('/').next().unwrap_or(path);
                (self.id(repo, top), top.to_string())
            }
        }
    }

    /// The way down to a place, through the places on it that have something to show.
    fn trail(&self, r: usize, dir: &str) -> Vec<(String, String)> {
        let repo = &self.repos[r];
        let name = &repo.facts.name;
        let mut out = Vec::new();
        // The only repository is the same as everything.
        if self.repos.len() > 1 || dir.is_empty() {
            out.push((self.id(r, ""), name.clone()));
        }
        let mut at = String::new();
        let mut skipped = String::new();
        for part in dir.split('/').filter(|p| !p.is_empty()) {
            if !at.is_empty() {
                at.push('/');
            }
            at.push_str(part);
            skipped.push_str(part);
            let below = |s: &&System| s.repo == *name && survey::is_within(&s.dir, &at);
            let several = self.survey.systems.iter().filter(below).take(2).count() > 1;
            if at == dir || several || self.owner(repo, &at).is_some() {
                out.push((self.id(r, &at), std::mem::take(&mut skipped)));
            } else {
                skipped.push('/');
            }
        }
        out
    }

    fn import(&self, u: &Use) -> Found {
        let from = &self.repos[u.from.0].files[u.from.1 as usize].path;
        // Weightier imports are better examples.
        let evidence = if u.line == 0 { from.clone() } else { format!("{from}:{}", u.line) };
        Found::new(LinkKind::Imports, Certainty::Declared, u.count as usize, evidence)
    }

    fn system_box(&self, g: &Group, members: &[&System]) -> Node {
        let [one] = members else {
            let mut languages: BTreeMap<&str, usize> = BTreeMap::new();
            let mut authors: BTreeMap<&str, usize> = BTreeMap::new();
            for s in members {
                for (l, n) in &s.languages {
                    *languages.entry(l).or_default() += n;
                }
                for (a, n) in &s.authors {
                    *authors.entry(a).or_default() += n;
                }
            }
            let repo = &self.repos[g.repo].facts;
            let last = members.iter().filter_map(|s| s.last).max();
            return Node {
                id: self.id(g.repo, &g.dir),
                name: match g.kind {
                    BoxKind::Rest => format!("{} more", members.len()),
                    _ if g.dir.is_empty() => repo.name.clone(),
                    _ => format!("{}/", g.dir),
                },
                kind: g.kind,
                opens: (g.kind != BoxKind::Rest).then(|| self.id(g.repo, &g.dir)),
                holds: members.len(),
                lines: members.iter().map(|s| s.lines).sum(),
                languages: by_size(languages),
                about: self.repos[g.repo]
                    .abouts
                    .get(&g.dir)
                    .cloned()
                    .filter(|_| g.kind == BoxKind::Group),
                // A commit that touches two of them counts twice; as a measure of how busy
                // the group is, that is not wrong.
                commits: members.iter().map(|s| s.commits).sum(),
                recent_commits: members.iter().map(|s| s.recent_commits).sum(),
                authors: by_size(authors).into_iter().take(5).collect(),
                first: members.iter().filter_map(|s| s.first).min(),
                last,
                activity: survey::activity(last, self.survey.as_of, repo.shallow),
                new: false,
                layer: 0,
            };
        };
        Node {
            id: one.id.clone(),
            name: one.name.clone(),
            kind: match one.kind {
                Kind::Program => BoxKind::Program,
                Kind::Package => BoxKind::Package,
            },
            opens: (one.lines > 0).then(|| {
                let nested = self.survey.systems.iter().any(|s| {
                    s.repo == one.repo && s.dir != one.dir && survey::is_within(&s.dir, &one.dir)
                });
                match (nested, one.dir.as_str()) {
                    (false, _) => one.id.clone(),
                    (true, "") => format!("{}.", one.id),
                    (true, _) => format!("{}/.", one.id),
                }
            }),
            holds: 1,
            lines: one.lines,
            languages: one.languages.clone(),
            about: one.about.clone(),
            commits: one.commits,
            recent_commits: one.recent_commits,
            authors: one.authors.clone(),
            first: one.first,
            last: one.last,
            activity: one.activity,
            new: self.is_new(g.repo, one.first),
            layer: 0,
        }
    }

    fn is_new(&self, repo: usize, first: Option<i64>) -> bool {
        let began = self.logs[repo].changes.iter().map(|c| c.time).min().unwrap_or(0);
        let start = self.survey.as_of - NEW;
        first.is_some_and(|t| t > start) && began < start
    }

    fn file_box(&self, g: &Group, units: &[Unit], past: Past, scope: &str) -> Node {
        let repo = &self.repos[g.repo].facts;
        let mut languages: BTreeMap<&str, usize> = BTreeMap::new();
        for u in &g.units {
            if let Some(l) = classify::language(units[*u].path) {
                *languages.entry(l).or_default() += units[*u].weight;
            }
        }
        let last = past.last;
        let recent_commits = past.recent(self.survey.as_of);
        let first = past.first.filter(|_| !repo.shallow);
        let below = g.dir[scope.len()..].trim_start_matches('/');
        Node {
            id: self.id(g.repo, &g.dir),
            name: match g.kind {
                BoxKind::Rest => format!("{} more files", g.units.len()),
                BoxKind::Loose if below.is_empty() => "files right here".to_string(),
                BoxKind::Loose => format!("{below}/*"),
                BoxKind::Directory => format!("{below}/"),
                _ => below.to_string(),
            },
            kind: g.kind,
            opens: (g.kind == BoxKind::Directory).then(|| self.id(g.repo, &g.dir)),
            holds: g.units.len(),
            lines: g.units.iter().map(|u| units[*u].weight).sum(),
            languages: by_size(languages),
            about: self.repos[g.repo]
                .abouts
                .get(&g.dir)
                .cloned()
                .filter(|_| g.kind == BoxKind::Directory),
            commits: past.commits,
            recent_commits,
            authors: past.authors(),
            first,
            last,
            activity: survey::activity(last, self.survey.as_of, repo.shallow),
            new: self.is_new(g.repo, first),
            layer: 0,
        }
    }

    fn bare_repository(&self, r: &Repo) -> Node {
        let index = self.repos.iter().position(|x| x.facts.name == r.facts.name).unwrap_or(0);
        let mut past = self.logs[index].past(1, |_| Some(0));
        let past = past.pop().unwrap_or_default();
        let mut classes: Vec<(Class, usize)> = r.classes.iter().map(|(c, n)| (*c, *n)).collect();
        classes.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let mix: Vec<String> =
            classes.iter().take(3).map(|(c, n)| format!("{n} {}", c.name())).collect();
        let first = past.first.filter(|_| !r.facts.shallow);
        Node {
            id: self.id(index, ""),
            name: r.facts.name.clone(),
            kind: BoxKind::Repository,
            opens: (!r.files.is_empty()).then(|| self.id(index, "")),
            holds: r.files.len(),
            lines: r.files.iter().map(|f| f.lines).sum(),
            languages: Vec::new(),
            about: Some((format!("No systems found. Files: {}.", mix.join(", ")), String::new())),
            commits: past.commits,
            recent_commits: past.recent(self.survey.as_of),
            authors: past.authors(),
            first,
            last: past.last,
            activity: survey::activity(past.last, self.survey.as_of, r.facts.shallow),
            new: false,
            layer: 0,
        }
    }
}

/// With nearly everything in one system, the others say little about how it all works.
fn main_box(nodes: &[Node]) -> Option<String> {
    let total: usize = nodes.iter().map(|n| n.lines).sum();
    let whole =
        |n: &&Node| matches!(n.kind, BoxKind::Program | BoxKind::Package | BoxKind::Repository);
    let main = nodes.iter().filter(whole).find(|n| n.lines * 100 > total * 85)?;
    main.opens.clone()
}

fn by_size(counts: BTreeMap<&str, usize>) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> =
        counts.into_iter().map(|(k, n)| (k.to_string(), n)).collect();
    order(&mut out);
    out
}

fn index(ground: &Ground) -> Index {
    let mut index = Index::default();
    for tip in &ground.tips {
        // Somebody else's code, committed here, is not what an import of ours should find.
        let ours = tip.entries.iter().filter(|e| e.class != Class::Vendored);
        index.add_repository(ours.map(|e| e.path.as_str()));
    }
    for (r, tip) in ground.tips.iter().enumerate() {
        for e in &tip.entries {
            let Some(text) = &e.text else { continue };
            let (path, dir) = (e.path.as_str(), parent(&e.path));
            match file_name(path) {
                "go.mod" => {
                    let module = unit::package(path, text).and_then(|p| p.name);
                    module.into_iter().for_each(|m| index.add_go_module(&m, r, dir));
                }
                "Cargo.toml" => index.add_cargo(r, dir, text),
                "package.json" => {
                    let name = unit::package(path, text).and_then(|p| p.name);
                    name.into_iter().for_each(|n| index.add_npm(&n, r, dir));
                }
                "pyproject.toml" | "setup.py" | "setup.cfg" => index.add_python_project(r, dir),
                name if name.starts_with("tsconfig") => index.add_tsconfig(r, path, text),
                _ => {}
            }
        }
    }
    index
}

/// Links between projects that their build files state, in languages where the imports in the
/// code do not say which project they are from.
fn declared(ground: &Ground, repos: &[Repo]) -> Vec<Use> {
    let mut out = Vec::new();
    for (r, tip) in ground.tips.iter().enumerate() {
        for e in &tip.entries {
            let Some(text) = &e.text else { continue };
            for (to, line) in uses::projects(&e.path, text) {
                // The project's first file speaks for it.
                let dir = parent(&e.path);
                let from = repos[r].files.iter().position(|f| survey::is_within(&f.path, dir));
                let there = repos[r].systems.contains_key(&to);
                if let Some(from) = from.filter(|_| there) {
                    out.push(Use { from: (r, from as u32), to: (r, to), count: 1, line });
                }
            }
        }
    }
    // Their own line is in the build file, not in the code.
    out.iter_mut().for_each(|u| u.line = 0);
    out
}

/// gRPC: who calls what somebody else serves, matched by the names in `.proto` files.
fn calls(ground: &Ground, repos: &[Repo]) -> Vec<Call> {
    let defined: HashSet<&str> = ground
        .tips
        .iter()
        .flat_map(|t| &t.entries)
        .flat_map(|e| &e.services)
        .map(|(name, _)| name.as_str())
        .collect();
    let mut sides: BTreeMap<(&str, Role), BTreeMap<usize, String>> = BTreeMap::new();
    for (r, tip) in ground.tips.iter().enumerate() {
        for e in tip.entries.iter().filter(|e| !classify::is_support_dir(parent(&e.path))) {
            for (name, role, line) in &e.roles {
                // Go calls the client of `CartService` `CartServiceClient`. Others drop or
                // repeat the last word.
                let Some(service) = defined.get(name.as_str()) else { continue };
                let file = repos[r].by_path.get(&e.path);
                let system = file.and_then(|f| repos[r].files[*f as usize].system);
                if let Some(system) = system {
                    let at = format!("{}:{line}", e.path);
                    sides.entry((service, *role)).or_default().entry(system).or_insert(at);
                }
            }
        }
    }
    let mut out = Vec::new();
    for ((service, role), callers) in &sides {
        let Some(servers) = sides.get(&(service, Role::Serves)).filter(|_| *role == Role::Calls)
        else {
            continue;
        };
        // A name that many systems serve is a common interface, and says nothing about who
        // is called.
        let certainty = match servers.len() {
            1 => Certainty::Declared,
            2 | 3 => Certainty::Inferred,
            _ => continue,
        };
        for (from, at) in callers.iter().filter(|(c, _)| !servers.contains_key(c)) {
            for to in servers.keys() {
                out.push(Call {
                    from: *from,
                    to: *to,
                    service: service.to_string(),
                    certainty,
                    at: at.clone(),
                });
            }
        }
    }
    out
}

struct Found {
    kind: LinkKind,
    certainty: Certainty,
    count: usize,
    evidence: String,
}

impl Found {
    fn new(kind: LinkKind, certainty: Certainty, count: usize, evidence: String) -> Found {
        Found { kind, certainty, count, evidence }
    }
}

struct Sum {
    certainty: Certainty,
    count: usize,
    /// The weightiest first.
    evidence: Vec<(usize, String)>,
}

impl Sum {
    fn add(sum: Option<Sum>, f: Found) -> Sum {
        let mut sum = sum.unwrap_or(Sum { certainty: f.certainty, count: 0, evidence: Vec::new() });
        sum.certainty = sum.certainty.max(f.certainty);
        sum.count += f.count;
        let at = sum.evidence.partition_point(|(n, _)| *n >= f.count);
        if at < EVIDENCE {
            sum.evidence.insert(at, (f.count, f.evidence));
            sum.evidence.truncate(EVIDENCE);
        }
        sum
    }

    fn said(self) -> Vec<String> {
        self.evidence.into_iter().map(|(_, e)| e).collect()
    }
}

struct Gathered<K>(BTreeMap<(LinkKind, K), Sum>);

impl<K> Default for Gathered<K> {
    fn default() -> Self {
        Gathered(BTreeMap::new())
    }
}

impl<K: Ord + Clone> Gathered<K> {
    fn add(&mut self, end: K, f: Found) {
        let key = (f.kind, end);
        let sum = self.0.remove(&key);
        self.0.insert(key, Sum::add(sum, f));
    }

    fn finish(self, name: impl Fn(K) -> (String, String)) -> Vec<Outside> {
        let mut out: Vec<Outside> = self
            .0
            .into_iter()
            .map(|((kind, end), sum)| {
                let (id, name) = name(end);
                Outside {
                    id,
                    name,
                    kind,
                    certainty: sum.certainty,
                    count: sum.count,
                    evidence: sum.said(),
                }
            })
            .collect();
        out.sort_by(|a, b| (a.kind, b.count, &a.name).cmp(&(b.kind, a.count, &b.name)));
        out
    }
}

#[derive(Default)]
struct Sketch {
    nodes: Vec<Node>,
    links: BTreeMap<(usize, usize, LinkKind), Sum>,
    foreign: BTreeMap<Peer, usize>,
}

impl Sketch {
    fn link(&mut self, a: usize, b: usize, f: Found) {
        if a != b {
            let key = (a, b, f.kind);
            let sum = self.links.remove(&key);
            self.links.insert(key, Sum::add(sum, f));
        }
    }

    /// A box for something that is not a system in git.
    fn foreign(&mut self, peer: &Peer) -> usize {
        // A store named by a scheme is the one that runs here, when there is one.
        let peer = match peer {
            Peer::Store(name) => {
                let image = Peer::Image(name.to_lowercase());
                self.foreign.get_key_value(&image).map_or(peer.clone(), |(k, _)| k.clone())
            }
            _ => peer.clone(),
        };
        let nodes = &mut self.nodes;
        *self.foreign.entry(peer.clone()).or_insert_with(|| {
            let (kind, name, about) = match peer {
                Peer::Image(n) => (BoxKind::External, n, "Runs from somebody else's image."),
                Peer::Store(n) => {
                    (BoxKind::External, n, "Known by the scheme of its address only.")
                }
                Peer::Unresolved(n) | Peer::System(n) => {
                    (BoxKind::Unresolved, n, "It runs here, and its code was not found.")
                }
            };
            nodes.push(Node {
                id: format!("ext:{name}"),
                name,
                kind,
                opens: None,
                holds: 0,
                lines: 0,
                languages: Vec::new(),
                about: Some((about.to_string(), String::new())),
                commits: 0,
                recent_commits: 0,
                authors: Vec::new(),
                first: None,
                last: None,
                activity: Activity::Unknown,
                new: false,
                layer: 0,
            });
            nodes.len() - 1
        })
    }

    /// Everything about the picture itself. The caller fills in the rest.
    fn finish(self) -> View {
        let Sketch { mut nodes, links, .. } = self;
        let mut pairs: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        for ((a, b, kind), sum) in &links {
            // One call over the network weighs more than one import among hundreds.
            let weight = match kind {
                LinkKind::Together => continue,
                LinkKind::Imports => sum.count as u32,
                LinkKind::Calls | LinkKind::Reaches => 10 * sum.count as u32,
            };
            *pairs.entry((*a as u32, *b as u32)).or_default() += weight;
        }
        let pairs: Vec<(u32, u32, u32)> =
            pairs.into_iter().map(|((a, b), weight)| (a, b, weight)).collect();
        let shape = layers::arrange(nodes.len(), &pairs);
        for (n, layer) in nodes.iter_mut().zip(shape.layer) {
            n.layer = layer;
        }
        let mut names: HashMap<String, usize> = HashMap::new();
        for n in &nodes {
            *names.entry(n.name.clone()).or_default() += 1;
        }
        for n in nodes.iter_mut().filter(|n| names[&n.name] > 1) {
            // The same last part of a path in several places.
            if let Some((_, dir)) =
                n.id.split_once(':').filter(|(r, d)| *r != "ext" && !d.is_empty())
            {
                n.name = dir.to_string();
            }
        }
        let edges = links.into_iter().map(|((from, to, kind), sum)| {
            let ends = (from as u32, to as u32);
            let pair = pairs.binary_search_by_key(&ends, |(a, b, _)| (*a, *b));
            Edge {
                from,
                to,
                kind,
                certainty: sum.certainty,
                count: sum.count,
                evidence: sum.said(),
                implied: pair.is_ok_and(|i| shape.implied[i]),
                against: pair.is_ok_and(|i| shape.against[i]),
            }
        });
        View {
            main: main_box(&nodes),
            edges: edges.collect(),
            nodes,
            scope: None,
            trail: Vec::new(),
            about: None,
            as_of: 0,
            used_by: Vec::new(),
            uses: Vec::new(),
            unread: Vec::new(),
            hidden: 0,
            missing: Vec::new(),
        }
    }
}

/// Something with a path that ends up in a box.
struct Unit<'a> {
    item: usize,
    repo: usize,
    path: &'a str,
    weight: usize,
}

#[derive(Clone, Debug)]
struct Group {
    repo: usize,
    /// The path of the unit, when there is only one.
    dir: String,
    units: Vec<usize>,
    kind: BoxKind,
    weight: usize,
}

/// Divide the units under some directories into a few dozen boxes at most, by opening the
/// heaviest directory as long as what is in it fits.
fn cut(units: &[Unit], start: Vec<(usize, String)>, files: bool) -> Vec<Group> {
    let group = |repo: usize, dir: String, members: Vec<usize>, kind: BoxKind| {
        let weight = members.iter().map(|u| units[*u].weight).sum();
        Group { repo, dir, units: members, kind, weight }
    };
    let closed = if files { BoxKind::Directory } else { BoxKind::Group };
    let alone = if files { BoxKind::File } else { BoxKind::Program };
    let most = if files { MAX_INSIDE } else { MAX_NODES };
    let mut out: Vec<Group> = Vec::new();
    for (repo, dir) in start {
        let members: Vec<usize> = (0..units.len())
            .filter(|i| units[*i].repo == repo && survey::is_within(units[*i].path, &dir))
            .collect();
        match members.as_slice() {
            [] => {}
            [one] if !files => {
                out.push(group(repo, units[*one].path.to_string(), members, alone));
            }
            _ => {
                out.push(group(repo, dir, members, closed));
            }
        }
    }
    let first = out.len();
    let open = |g: &Group| -> Vec<Group> {
        let mut below: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        let mut here = Vec::new();
        for u in &g.units {
            let rest = units[*u].path[g.dir.len()..].trim_start_matches('/');
            match rest.split_once('/') {
                Some((next, _)) => below.entry(next).or_default().push(*u),
                None if files || rest.is_empty() => here.push(*u),
                None => below.entry(rest).or_default().push(*u),
            }
        }
        let mut out: Vec<Group> = below
            .into_iter()
            .map(|(next, members)| match members.as_slice() {
                [one] => group(g.repo, units[*one].path.to_string(), members, alone),
                _ => {
                    let dir = if g.dir.is_empty() {
                        next.to_string()
                    } else {
                        format!("{}/{next}", g.dir)
                    };
                    // `src/main/java/com` has one thing in it at each step.
                    let dir = common(&dir, members.iter().map(|u| units[*u].path));
                    group(g.repo, dir, members, closed)
                }
            })
            .collect();
        let single = here.len() == 1 || out.is_empty();
        if files && !single {
            out.push(group(g.repo, g.dir.clone(), here, BoxKind::Loose));
        } else {
            out.extend(
                here.into_iter().map(|u| group(g.repo, units[u].path.to_string(), vec![u], alone)),
            );
        }
        out
    };
    let mut stuck: HashSet<(usize, String)> = HashSet::new();
    loop {
        let heaviest = |stuck: &HashSet<(usize, String)>| {
            out.iter()
                .enumerate()
                .filter(|(_, g)| g.kind == closed && !stuck.contains(&(g.repo, g.dir.clone())))
                .max_by_key(|(_, g)| (g.weight, std::cmp::Reverse(&g.dir)))
                .map(|(i, _)| i)
        };
        let room = (most + 1).saturating_sub(out.len());
        if let Some(at) = heaviest(&stuck) {
            let opened = open(&out[at]);
            // A directory of nothing but files is a good box as it is, unless it is all there
            // is.
            let flat = files && opened.iter().all(|g| g.units.len() == 1) && out.len() > 1;
            if flat || opened.len() > room {
                stuck.insert((out[at].repo, out[at].dir.clone()));
            } else {
                out.swap_remove(at);
                out.extend(opened);
            }
            continue;
        }
        // With little else to see, a part of what is in one is better than nothing.
        if out.len() > first.max(most / 4) || out.iter().any(|g| g.kind == BoxKind::Rest) {
            break;
        }
        let Some(at) = heaviest(&HashSet::new()) else { break };
        let mut opened = open(&out[at]);
        if opened.len() <= room {
            break;
        }
        let whole = out.swap_remove(at);
        opened.sort_by_key(|g| std::cmp::Reverse(g.weight));
        let rest = opened.split_off(room.saturating_sub(1));
        let members = rest.into_iter().flat_map(|g| g.units).collect();
        out.extend(opened);
        out.push(group(whole.repo, whole.dir, members, BoxKind::Rest));
    }
    out.sort_by(|a, b| {
        (a.repo, &a.dir, a.kind != BoxKind::Rest).cmp(&(b.repo, &b.dir, b.kind != BoxKind::Rest))
    });
    out
}

/// The deepest directory at or below `dir` that holds all of `paths`.
fn common<'a>(dir: &str, paths: impl Iterator<Item = &'a str> + Clone) -> String {
    let mut dir = dir.to_string();
    loop {
        let mut next = None;
        for path in paths.clone() {
            let rest = path[dir.len()..].trim_start_matches('/');
            let Some((part, _)) = rest.split_once('/') else { return dir };
            if *next.get_or_insert(part) != part {
                return dir;
            }
        }
        let Some(part) = next else { return dir };
        dir = format!("{dir}/{part}");
    }
}
