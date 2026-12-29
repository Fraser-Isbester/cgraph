//! Where to start in code nobody has explained to you: what to read first, what the rest rests
//! on, where to be careful, and which documents not to believe.
//!
//! Everything here is a selection from what git says, and each choice carries its reason.

use super::{Atlas, BoxKind, LinkKind, Node, View};
use crate::model::DAY;
use crate::survey::{self, Activity};
use crate::wiring::Outcome;
use cgraph_lang::classify::{self, Class, file_name, parent};
use cgraph_lang::docs;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// People who have not changed anything for this long are taken to have moved on.
const AWAY: i64 = 180 * DAY;
/// How long a change takes to lose half its weight as a sign of more to come. Of what was tried
/// on twenty public repositories, this ordering found the files that later needed fixes best; see
/// "Where fixes land" in the design notes.
const HALF: f64 = (180 * DAY) as f64;
/// A commit that touches more files than this says nothing about any one of them.
const SWEEP: usize = 50;
const STEPS: usize = 7;
const ROWS: usize = 8;

#[derive(Clone, Debug, Serialize)]
pub struct Brief {
    pub as_of: i64,
    pub repositories: usize,
    pub systems: usize,
    pub lines: usize,
    pub languages: Vec<(String, usize)>,
    pub about: Option<(String, String)>,
    /// The part of the map that the rest is about. `None` for all of it.
    pub scope: Option<String>,
    /// Documents that explain the whole.
    pub documents: Vec<Reading>,
    /// In the order to read them.
    pub steps: Vec<Step>,
    pub careful: Vec<Careful>,
    pub orphans: Vec<Orphan>,
    /// Systems that change together, with nothing found that links them.
    pub entangled: Vec<Entangled>,
    pub outdated: Vec<Outdated>,
    /// What this could not know, and why.
    pub gaps: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Reading {
    /// `repo:path`.
    pub id: String,
    pub path: String,
    pub why: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Step {
    pub id: String,
    /// The view of the map that has this box.
    pub scope: Option<String>,
    pub name: String,
    pub about: Option<(String, String)>,
    pub lines: usize,
    pub why: Vec<String>,
    pub read: Vec<Reading>,
    /// Who changed it most in the last half year.
    pub ask: Vec<String>,
}

/// A file that is likely to need fixes again.
#[derive(Clone, Debug, Serialize)]
pub struct Careful {
    pub id: String,
    pub path: String,
    pub commits: usize,
    pub fixes: usize,
    pub people: usize,
    /// Files that import it, or its package.
    pub users: usize,
}

/// Code that much depends on, and that nobody who is still around has changed.
#[derive(Clone, Debug, Serialize)]
pub struct Orphan {
    pub id: String,
    pub path: String,
    /// Files elsewhere that import it.
    pub users: usize,
    pub commits: usize,
    /// Of those, by people who are still active here.
    pub known: usize,
    pub last: i64,
    pub authors: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Entangled {
    pub a: String,
    pub b: String,
    pub commits: u32,
    /// Of the commits to the one that changes less.
    pub percent: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Outdated {
    pub id: String,
    pub path: String,
    pub changed: Option<i64>,
    /// Paths it mentions that were there once, with the line.
    pub gone: Vec<(String, u32)>,
    /// Commits to the code it sits next to since it last changed.
    pub behind: usize,
}

impl Atlas {
    pub fn brief(&self) -> Brief {
        let top = self.top(None, false);
        let inside = top.main.as_deref().and_then(|id| self.view(Some(id), false).ok());
        let view = inside.as_ref().unwrap_or(&top);
        let shown = || self.survey.systems.iter().filter(|s| !s.support && s.lines > 0);
        let mut languages: BTreeMap<&str, usize> = BTreeMap::new();
        for (l, n) in shown().flat_map(|s| &s.languages) {
            *languages.entry(l).or_default() += n;
        }
        let users = self.users();
        let outdated = self.outdated();
        Brief {
            as_of: self.survey.as_of,
            repositories: self.repos.len(),
            systems: shown().count(),
            lines: shown().map(|s| s.lines).sum(),
            languages: super::by_size(languages),
            about: self.only().and_then(|r| r.abouts.get("").cloned()),
            scope: view.scope.clone(),
            documents: self.documents(&outdated),
            steps: self.steps(&top, view, &users, &outdated),
            careful: self.careful(&users),
            orphans: self.orphans(&users),
            entangled: self.entangled(),
            outdated: outdated.into_iter().take(ROWS).collect(),
            gaps: self.gaps(&top),
        }
    }

    fn only(&self) -> Option<&super::Repo> {
        if let [one] = self.repos.as_slice() { Some(one) } else { None }
    }

    /// For each place that is imported, a file or in Go a directory, the files elsewhere that do.
    fn users(&self) -> Vec<HashMap<&str, HashSet<(usize, u32)>>> {
        let mut out: Vec<HashMap<&str, HashSet<(usize, u32)>>> =
            vec![HashMap::new(); self.repos.len()];
        for u in &self.uses {
            let (r, path) = (u.to.0, u.to.1.as_str());
            let dir = if self.repos[r].by_path.contains_key(path) { parent(path) } else { path };
            let from = &self.repos[u.from.0].files[u.from.1 as usize].path;
            if u.from.0 != r || parent(from) != dir {
                out[r].entry(path).or_default().insert(u.from);
            }
        }
        out
    }

    /// Documents at the top that explain more than their own directory.
    fn documents(&self, outdated: &[Outdated]) -> Vec<Reading> {
        let Some(repo) = self.only() else { return Vec::new() };
        let mut out: Vec<(usize, Reading)> = Vec::new();
        for (path, _) in &repo.documents {
            let depth = path.matches('/').count();
            let name = file_name(path).to_ascii_lowercase();
            let stem = name.split('.').next().unwrap_or_default();
            let top = matches!(parent(path), "" | "doc" | "docs" | "documentation" | ".github");
            let (rank, why) = match stem {
                "readme" if depth == 0 => (0, "what it is"),
                "architecture" | "design" | "overview" if depth <= 2 => (1, "how it is built"),
                "agents" | "claude" if depth == 0 => (2, "what agents are told about it"),
                "contributing" | "development" | "developing" | "hacking" if top => {
                    (3, "how to work on it")
                }
                _ => continue,
            };
            if classify::is_support_dir(parent(path)) && !top && rank != 1 {
                continue;
            }
            let id = format!("{}:{path}", repo.facts.name);
            let old = outdated.iter().any(|o| o.id == id);
            let why = if old { format!("{why}, though out of date in places") } else { why.into() };
            out.push((rank, Reading { id, path: path.clone(), why }));
        }
        out.sort_by(|a, b| (a.0, a.1.path.len(), &a.1.path).cmp(&(b.0, b.1.path.len(), &b.1.path)));
        out.dedup_by_key(|(rank, _)| *rank);
        out.into_iter().map(|(_, r)| r).collect()
    }

    /// A few boxes of the map that explain the most, from whoever uses to what is used.
    fn steps(
        &self,
        top: &View,
        view: &View,
        users: &[HashMap<&str, HashSet<(usize, u32)>>],
        outdated: &[Outdated],
    ) -> Vec<Step> {
        let ours: Vec<usize> = (0..view.nodes.len())
            .filter(|i| !matches!(view.nodes[*i].kind, BoxKind::External | BoxKind::Unresolved))
            .filter(|i| view.nodes[*i].kind != BoxKind::Rest)
            .collect();
        let mut ends: BTreeSet<(usize, usize)> = BTreeSet::new();
        let real = |i: &usize| !for_tests(&view.nodes[*i].name);
        for e in view.edges.iter().filter(|e| e.kind != LinkKind::Together && real(&e.from)) {
            ends.insert((e.from, e.to));
        }
        let used_by = |i: usize| ends.iter().filter(|(_, to)| *to == i).count();
        let reach = |i: usize| {
            let mut seen = BTreeSet::from([i]);
            let mut open = vec![i];
            while let Some(at) = open.pop() {
                let next = ends.iter().filter(|(from, _)| *from == at).map(|(_, to)| *to);
                open.extend(next.filter(|to| seen.insert(*to)));
            }
            seen.len() - 1
        };
        let total: usize = ours.iter().map(|i| view.nodes[*i].lines).sum();
        let mut why: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        let mut pick = |i: usize, reason: String| {
            if why.len() < STEPS || why.contains_key(&i) {
                why.entry(i).or_default().push(reason);
            }
        };

        // Inside one system, the program that is made of it can be another.
        let program = top.main.as_ref().filter(|_| view.scope.is_some()).and_then(|scope| {
            let main = top.nodes.iter().position(|n| n.opens.as_ref() == Some(scope))?;
            let on_it = top.edges.iter().filter(|e| e.to == main && e.kind != LinkKind::Together);
            let programs = on_it
                .map(|e| (&top.nodes[e.from], e.count))
                .filter(|(n, _)| n.kind == BoxKind::Program && !for_tests(&n.name));
            // One that is known to be deployed, or else the one that uses the most of it.
            let runs = |n: &Node| {
                self.wiring.links.iter().any(|l| {
                    matches!(&l.outcome, Outcome::Code { systems, .. } if systems.contains(&n.id))
                })
            };
            programs.max_by_key(|(n, count)| (runs(n), *count, n.commits)).map(|(n, _)| n)
        });

        // A way in: it starts by itself, or nothing uses it, and it leads to the most.
        let doors =
            ours.iter().copied().filter(|i| used_by(*i) == 0).filter(real).map(|i| (reach(i), i));
        let mut doors: Vec<(usize, usize)> = doors.filter(|(n, _)| *n > 0).collect();
        doors.sort_by_key(|(n, i)| (std::cmp::Reverse((*n, view.nodes[*i].lines)), *i));
        if let Some((n, i)) = doors.first().filter(|_| program.is_none()) {
            pick(*i, format!("a way in: nothing here uses it, and it leads to {n} others"));
        }
        let mut most: Vec<(usize, usize)> = ours.iter().map(|i| (used_by(*i), *i)).collect();
        most.retain(|(n, _)| *n > 1 && *n * 10 >= ours.len());
        most.sort_by_key(|(n, i)| (std::cmp::Reverse((*n, view.nodes[*i].lines)), *i));
        for (n, i) in most.iter().take(3) {
            pick(*i, format!("{n} of the {} others use it", ours.len() - 1));
        }
        let mut busy: Vec<usize> = ours.clone();
        busy.sort_by_key(|i| (std::cmp::Reverse(view.nodes[*i].recent_commits), *i));
        for i in busy.iter().take(2) {
            let n = view.nodes[*i].recent_commits;
            if n > 1 {
                pick(*i, format!("where the work is: {n} commits in 90 days"));
            }
        }
        let mut large: Vec<usize> = ours.clone();
        large.sort_by_key(|i| (std::cmp::Reverse(view.nodes[*i].lines), *i));
        for i in large.iter().take(2) {
            let percent = view.nodes[*i].lines * 100 / total.max(1);
            if percent >= 20 && ours.len() > 1 {
                pick(*i, format!("{percent}% of the code"));
            }
        }
        // Without links or history, size is all there is to go by.
        if why.is_empty() {
            for i in large.iter().take(3) {
                why.insert(*i, vec!["among the largest".into()]);
            }
        }
        let mut order: Vec<(u32, usize)> = why.keys().map(|i| (view.nodes[*i].layer, *i)).collect();
        order.sort_by_key(|(layer, i)| (*layer, std::cmp::Reverse(used_by(*i)), *i));
        let step = |node: &Node, scope: Option<String>, why: Vec<String>| Step {
            id: node.id.clone(),
            scope,
            name: node.name.clone(),
            about: node.about.clone(),
            lines: node.lines,
            why,
            read: self.read_first(node, users, outdated),
            ask: self.ask(node),
        };
        let program =
            program.map(|n| step(n, None, vec!["a program that is made of what follows".into()]));
        let rest = order.into_iter().map(|(_, i)| {
            let reasons = why.remove(&i).unwrap_or_default();
            step(&view.nodes[i], view.scope.clone(), reasons)
        });
        program.into_iter().chain(rest).collect()
    }

    fn place(&self, node: &Node) -> Option<(usize, String)> {
        let (repo, dir) = node.id.split_once(':')?;
        let r = self.repos.iter().position(|r| r.facts.name == repo)?;
        Some((r, dir.trim_end_matches('.').trim_end_matches('/').to_string()))
    }

    /// Whether a file belongs to the box, and not to a system inside it that has its own.
    fn holds(&self, node: &Node, r: usize, dir: &str, path: &str) -> bool {
        let repo = &self.repos[r];
        match node.kind {
            BoxKind::Loose => parent(path) == dir,
            BoxKind::Program | BoxKind::Package => {
                survey::is_within(path, dir)
                    && self.owner(repo, path) == repo.systems.get(dir).copied()
            }
            BoxKind::Directory => {
                survey::is_within(path, dir) && self.owner(repo, path) == self.owner(repo, dir)
            }
            _ => survey::is_within(path, dir),
        }
    }

    /// Where a box begins, and what in it the rest of the code uses most.
    fn read_first(
        &self,
        node: &Node,
        users: &[HashMap<&str, HashSet<(usize, u32)>>],
        outdated: &[Outdated],
    ) -> Vec<Reading> {
        let Some((r, dir)) = self.place(node) else { return Vec::new() };
        let repo = &self.repos[r];
        let reading = |path: &str, why: String| Reading {
            id: format!("{}:{path}", repo.facts.name),
            path: path.to_string(),
            why,
        };
        let mut out = Vec::new();
        let readme = repo
            .documents
            .iter()
            .map(|(p, _)| p)
            .find(|p| parent(p) == dir && cgraph_lang::unit::is_readme(p) && !dir.is_empty());
        out.extend(readme.map(|p| {
            let id = format!("{}:{p}", repo.facts.name);
            match outdated.iter().find(|o| o.id == id) {
                Some(o) if o.behind > 0 => {
                    reading(p, format!("in its own words, {} commits ago", o.behind))
                }
                _ => reading(p, "in its own words".into()),
            }
        }));
        let real = |p: &str| !classify::is_support_dir(parent(p));
        let files = || repo.files.iter().filter(|f| self.holds(node, r, &dir, &f.path));
        // Further down it is where some part of it begins.
        let depth = |path: &str| path[dir.len()..].trim_matches('/').matches('/').count();
        let deepest = if node.kind == BoxKind::Directory { 1 } else { 3 };
        let near = |f: &&super::File| depth(&f.path) <= deepest || f.path.contains("/main/");
        let system = repo.systems.get(&dir).map(|i| &self.survey.systems[*i]);
        let go = system
            .filter(|_| matches!(node.kind, BoxKind::Program | BoxKind::Package))
            .and_then(|s| s.evidence.iter().find(|p| p.ends_with(".go")))
            .and_then(|p| repo.by_path.get(p))
            .map(|i| (0, &repo.files[*i as usize]));
        let start = files()
            .filter(near)
            .filter(|f| real(&f.path) || !real(&dir))
            .filter(|f| !f.path[dir.len()..].contains("/."))
            .filter_map(|f| Some((entry_rank(&f.path)?, f)))
            .min_by_key(|(rank, f)| (f.path.matches('/').count(), *rank, &f.path));
        if let Some((_, f)) = go.or(start) {
            out.push(reading(&f.path, "it starts here".into()));
        }
        let elsewhere = |from: &(usize, u32)| {
            let path = &self.repos[from.0].files[from.1 as usize].path;
            from.0 != r || !self.holds(node, r, &dir, path)
        };
        let mut used: Vec<(usize, &str)> = users[r]
            .iter()
            .filter(|(path, _)| self.holds(node, r, &dir, path) || **path == dir)
            .map(|(path, from)| (from.iter().filter(|f| elsewhere(f)).count(), *path))
            // What a program wrote is not worth reading.
            .filter(|(_, path)| repo.by_path.contains_key(*path) || !file_name(path).contains('.'))
            .filter(|(n, path)| *n > 2 && !out.iter().any(|o| o.path == *path))
            .collect();
        used.sort_by_key(|(n, path)| (std::cmp::Reverse(*n), *path));
        for (n, path) in used.into_iter().take(2) {
            let slash = if repo.by_path.contains_key(path) || path.is_empty() { "" } else { "/" };
            let path = if path.is_empty() { "." } else { path };
            out.push(reading(&format!("{path}{slash}"), format!("{n} files elsewhere import it")));
        }
        out
    }

    fn ask(&self, node: &Node) -> Vec<String> {
        let Some((r, dir)) = self.place(node) else { return Vec::new() };
        let log = &self.logs[r];
        let since = self.survey.as_of - AWAY;
        let ours: Vec<bool> = log.paths.iter().map(|p| self.holds(node, r, &dir, p)).collect();
        let mut people: HashMap<u32, usize> = HashMap::new();
        for c in log.changes.iter().filter(|c| c.time > since) {
            if c.files.iter().any(|f| ours[*f as usize]) {
                *people.entry(c.author).or_default() += 1;
            }
        }
        let mut people: Vec<(usize, &str)> =
            people.into_iter().map(|(a, n)| (n, log.authors[a as usize].as_str())).collect();
        people.sort_by_key(|(n, name)| (std::cmp::Reverse(*n), *name));
        people.retain(|(_, name)| !survey::is_agent(name));
        people.into_iter().take(2).map(|(_, name)| name.to_string()).collect()
    }

    fn careful(&self, users: &[HashMap<&str, HashSet<(usize, u32)>>]) -> Vec<Careful> {
        #[derive(Default)]
        struct Tally {
            weight: f64,
            commits: usize,
            fixes: usize,
            people: HashSet<u32>,
        }
        let now = self.survey.as_of;
        let mut all: Vec<(f64, Careful)> = Vec::new();
        for (r, (repo, log)) in self.repos.iter().zip(&self.logs).enumerate() {
            let here: Vec<bool> = log
                .paths
                .iter()
                .map(|p| repo.by_path.contains_key(p) && !classify::is_support_dir(parent(p)))
                .collect();
            let mut tallies: HashMap<u32, Tally> = HashMap::new();
            for c in log.changes.iter().filter(|c| c.files.len() <= SWEEP) {
                let weight = 0.5_f64.powf((now - c.time).max(0) as f64 / HALF);
                for f in c.files.iter().filter(|f| here[**f as usize]) {
                    let t = tallies.entry(*f).or_default();
                    t.weight += weight;
                    if c.time > now - AWAY {
                        t.commits += 1;
                        t.fixes += usize::from(c.fix);
                        t.people.insert(c.author);
                    }
                }
            }
            for (f, t) in tallies.into_iter().filter(|(_, t)| t.commits >= 5) {
                let path = &log.paths[f as usize];
                let of = |p: &str| users[r].get(p).map_or(0, HashSet::len);
                // Go imports the directory.
                let users = of(path).max(if path.ends_with(".go") { of(parent(path)) } else { 0 });
                let row = Careful {
                    id: format!("{}:{path}", repo.facts.name),
                    path: path.clone(),
                    commits: t.commits,
                    fixes: t.fixes,
                    people: t.people.len(),
                    users,
                };
                all.push((t.weight, row));
            }
        }
        all.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
        all.into_iter().take(ROWS).map(|(_, row)| row).collect()
    }

    fn orphans(&self, users: &[HashMap<&str, HashSet<(usize, u32)>>]) -> Vec<Orphan> {
        let away = self.survey.as_of - AWAY;
        let active: HashSet<&str> = self
            .logs
            .iter()
            .flat_map(|l| l.changes.iter().filter(|c| c.time > away).map(move |c| (l, c.author)))
            .map(|(l, a)| l.authors[a as usize].as_str())
            .filter(|name| !survey::is_agent(name))
            .collect();
        let mut out = Vec::new();
        for (r, (repo, log)) in self.repos.iter().zip(&self.logs).enumerate() {
            // The authors of what is past the edge of a shallow clone are unknown.
            if repo.facts.shallow {
                continue;
            }
            // Directories, because the history of a single file ends where it was renamed.
            let mut dirs: BTreeMap<&str, HashSet<(usize, u32)>> = BTreeMap::new();
            for (path, from) in &users[r] {
                let dir = if repo.by_path.contains_key(*path) { parent(path) } else { path };
                dirs.entry(dir).or_default().extend(from);
            }
            dirs.retain(|dir, from| from.len() >= 10 && !classify::is_support_dir(dir));
            let index: HashMap<&str, usize> =
                dirs.keys().enumerate().map(|(i, d)| (*d, i)).collect();
            let pasts = log.past(dirs.len(), |p| {
                repo.by_path.contains_key(p).then(|| index.get(parent(p)).copied()).flatten()
            });
            for ((dir, from), past) in dirs.into_iter().zip(pasts) {
                let known = past.by(|a| active.contains(a));
                let Some(last) = past.last else { continue };
                if past.commits < 3 || known * 5 > past.commits {
                    continue;
                }
                out.push(Orphan {
                    id: format!("{}:{dir}", repo.facts.name),
                    path: format!("{dir}/"),
                    users: from.len(),
                    commits: past.commits,
                    known,
                    last,
                    authors: past.authors().into_iter().take(3).map(|(a, _)| a).collect(),
                });
            }
        }
        out.sort_by(|a, b| (b.users, &a.id).cmp(&(a.users, &b.id)));
        out.truncate(ROWS);
        out
    }

    fn entangled(&self) -> Vec<Entangled> {
        let systems = &self.survey.systems;
        let mut linked: HashSet<(usize, usize)> = HashSet::new();
        let mut link = |a: usize, b: usize| {
            linked.insert((a.min(b), a.max(b)));
        };
        for u in &self.uses {
            let from = self.repos[u.from.0].files[u.from.1 as usize].system;
            if let (Some(a), Some(b)) = (from, self.owner(&self.repos[u.to.0], &u.to.1)) {
                link(a, b);
            }
        }
        for c in &self.calls {
            link(c.from, c.to);
        }
        let by_id: HashMap<&str, usize> =
            systems.iter().enumerate().map(|(i, s)| (s.id.as_str(), i)).collect();
        for t in &self.wiring.talks {
            if let crate::wiring::Peer::System(to) = &t.to
                && let (Some(a), Some(b)) = (by_id.get(t.from.as_str()), by_id.get(to.as_str()))
            {
                link(*a, *b);
            }
        }
        // A program and the package around it are one thing.
        let nested = |a: usize, b: usize| {
            let (a, b) = (&systems[a], &systems[b]);
            a.repo == b.repo
                && (survey::is_within(&a.dir, &b.dir) || survey::is_within(&b.dir, &a.dir))
        };
        let mut out: Vec<Entangled> = self
            .together
            .iter()
            .filter(|(a, b, _)| !linked.contains(&(*a.min(b), *a.max(b))) && !nested(*a, *b))
            .map(|(a, b, p)| Entangled {
                a: systems[*a].id.clone(),
                b: systems[*b].id.clone(),
                commits: p.together,
                percent: p.percent(),
            })
            .collect();
        out.sort_by(|x, y| (y.commits, &x.a, &x.b).cmp(&(x.commits, &y.a, &y.b)));
        out.truncate(ROWS);
        out
    }

    fn outdated(&self) -> Vec<Outdated> {
        let mut out = Vec::new();
        for (repo, log) in self.repos.iter().zip(&self.logs) {
            let once: HashSet<&str> = log.paths.iter().map(String::as_str).collect();
            let mut changed: HashMap<&str, i64> = HashMap::new();
            for c in &log.changes {
                for f in &c.files {
                    let at = changed.entry(&log.paths[*f as usize]).or_insert(c.time);
                    *at = c.time.max(*at);
                }
            }
            // Commits to the code of each directory with a README, below it as well.
            let readmes = repo.documents.iter().map(|(p, _)| p.as_str());
            let homes: HashMap<&str, usize> = readmes
                .filter(|p| cgraph_lang::unit::is_readme(p) && !parent(p).is_empty())
                .enumerate()
                .map(|(i, p)| (parent(p), i))
                .collect();
            let pasts = log.past(homes.len(), |p| {
                if !repo.by_path.contains_key(p) {
                    return None;
                }
                let mut dir = parent(p);
                loop {
                    if let Some(i) = homes.get(dir) {
                        return Some(*i);
                    }
                    if dir.is_empty() {
                        return None;
                    }
                    dir = parent(dir);
                }
            });
            for (path, mentions) in &repo.documents {
                let example = path.split('/').any(|d| {
                    !matches!(d, "docs" | "doc")
                        && d != file_name(path)
                        && classify::is_support_dir(d)
                });
                let theirs = classify::classify(path, None) == Class::Vendored;
                if example || theirs || docs::is_record(path) {
                    continue;
                }
                let gone: Vec<(String, u32)> = mentions
                    .iter()
                    .filter(|m| {
                        let places = [join(parent(path), &m.path), join("", &m.path)];
                        let mut places = places.iter().flatten();
                        !places.clone().any(|p| repo.present.contains(p))
                            && places.any(|p| once.contains(p.as_str()))
                    })
                    .map(|m| (m.path.clone(), m.line))
                    .collect();
                let since = changed.get(path.as_str()).copied();
                let behind = match (homes.get(parent(path)), since) {
                    (Some(i), Some(t)) if cgraph_lang::unit::is_readme(path) => pasts[*i].after(t),
                    _ => 0,
                };
                let old = since.is_some_and(|t| t < self.survey.as_of - 365 * DAY);
                let behind = if old && behind >= 50 { behind } else { 0 };
                if !gone.is_empty() || behind > 0 {
                    let id = format!("{}:{path}", repo.facts.name);
                    out.push(Outdated { id, path: path.clone(), changed: since, gone, behind });
                }
            }
        }
        // Near the top, more people are misled.
        let score = |o: &Outdated| {
            let depth = o.path.matches('/').count().min(4);
            (o.gone.len().min(5) * 20 + o.behind.min(400) / 4) * (6 - depth)
        };
        out.sort_by(|a, b| score(b).cmp(&score(a)).then_with(|| a.id.cmp(&b.id)));
        out
    }

    fn gaps(&self, top: &View) -> Vec<String> {
        let mut out = Vec::new();
        let shallow: Vec<&str> =
            self.repos.iter().filter(|r| r.facts.shallow).map(|r| r.facts.name.as_str()).collect();
        if !shallow.is_empty() {
            out.push(format!(
                "history stops at the edge of a shallow clone in {}, so ages, people and risks are \
                 missing or too low (`git fetch --unshallow`)",
                shallow.join(", ")
            ));
        }
        if !top.unread.is_empty() {
            let list: Vec<String> =
                top.unread.iter().take(5).map(|(l, n)| format!("{l} ({n} lines)")).collect();
            out.push(format!("imports are not read in {}", list.join(", ")));
        }
        let lost = top.nodes.iter().filter(|n| n.kind == BoxKind::Unresolved).count();
        if lost > 0 {
            out.push(format!(
                "{lost} of the things that run could not be traced to code (`cgraph wiring \
                 --unresolved`)"
            ));
        }
        if !self.missing.is_empty() {
            out.push(format!("not where they were indexed: {}", self.missing.join(", ")));
        }
        let unknown = shown_unknown(&self.survey.systems);
        if unknown > 0 && shallow.is_empty() {
            out.push(format!("{unknown} systems have no history of their own"));
        }
        out
    }
}

/// By its name, something that exercises the rest.
fn for_tests(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["test", "load", "bench", "lint", "mock", "fake", "e2e"].iter().any(|w| name.contains(w))
}

fn shown_unknown(systems: &[survey::System]) -> usize {
    systems.iter().filter(|s| !s.support && s.activity == Activity::Unknown).count()
}

/// How likely a file is where something begins, lower being more so.
fn entry_rank(path: &str) -> Option<usize> {
    const NAMES: [&str; 22] = [
        "main.go",
        "main.rs",
        "__main__.py",
        "manage.py",
        "main.py",
        "main.ts",
        "main.tsx",
        "Program.cs",
        "Main.java",
        "Application.java",
        "Main.kt",
        "app.py",
        "server.py",
        "server.ts",
        "server.js",
        "main.js",
        "index.ts",
        "index.tsx",
        "index.js",
        "app.ts",
        "app.js",
        "lib.rs",
    ];
    let name = file_name(path);
    NAMES.iter().position(|n| *n == name).or(name.ends_with("Application.java").then_some(9))
}

/// `path` as seen from `dir`, without `.` and `..`. `None` when it leaves the repository.
fn join(dir: &str, path: &str) -> Option<String> {
    let mut out: Vec<&str> = if path.starts_with('/') {
        Vec::new()
    } else {
        dir.split('/').filter(|p| !p.is_empty()).collect()
    };
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            _ => out.push(part),
        }
    }
    Some(out.join("/"))
}
