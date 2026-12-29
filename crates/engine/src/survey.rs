//! What is in a set of repositories: files by purpose, and the systems they make up.
//!
//! Read straight from git each time, without an index. It needs no symbols, so it can cover
//! files cgraph cannot parse and repositories nobody has indexed.

use crate::git::{self, oid, raw};
use crate::index::with_repo;
use crate::model::DAY;
use anyhow::{Context, Result, bail};
use cgraph_lang::classify::{self, Class, file_name, parent};
use cgraph_lang::docs;
use cgraph_lang::unit;
use cgraph_lang::uses::{self, Role};
use cgraph_store::Oid;
use git2::{ObjectType, Repository, Tree};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Larger files are counted by size only.
const MAX_BYTES: usize = 1 << 20;
/// How far below a folder to look for clones.
const MAX_DEPTH: usize = 4;
/// "Now" is the newest commit in the survey, so that the same commits give the same answer.
const RECENT: i64 = 90 * DAY;
const DORMANT: i64 = 365 * DAY;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Activity {
    /// Changed by a person in the last 90 days.
    Active,
    Quiet,
    /// Not changed by a person for a year.
    Dormant,
    /// A shallow clone does not say.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Starts by itself.
    Program,
    /// Other code uses it, as far as can be told.
    Package,
}

#[derive(Clone, Debug, Serialize)]
pub struct System {
    /// `repo:dir`, as elsewhere in cgraph.
    pub id: String,
    pub repo: String,
    pub dir: String,
    pub name: String,
    pub kind: Kind,
    /// An example, a test or a tool for working on the repository.
    pub support: bool,
    /// Its own words, and the file they come from.
    pub about: Option<(String, String)>,
    /// Files that make this a system.
    pub evidence: Vec<String>,
    pub programs: Vec<String>,
    /// Files and lines not in a nested system. Lines are of code only.
    pub files: usize,
    pub lines: usize,
    pub languages: Vec<(String, usize)>,
    pub authors: Vec<(String, usize)>,
    pub commits: usize,
    pub recent_commits: usize,
    pub first: Option<i64>,
    pub last: Option<i64>,
    pub activity: Activity,
}

#[derive(Clone, Debug, Serialize)]
pub struct RepoFacts {
    pub name: String,
    pub location: String,
    pub trunk: String,
    pub commits: usize,
    pub shallow: bool,
    /// Submodules point at repositories that are not part of this one.
    pub submodules: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Tally {
    pub files: usize,
    pub lines: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Survey {
    pub as_of: i64,
    pub repos: Vec<RepoFacts>,
    pub classes: BTreeMap<Class, Tally>,
    /// Extensions of the files that could not be classified, most common first.
    pub unknown: Vec<(String, usize)>,
    pub systems: Vec<System>,
    /// Code that belongs to no system.
    pub unowned: Tally,
}

/// One file at the tip of trunk.
pub(crate) struct Entry {
    pub path: String,
    pub class: Class,
    pub lines: usize,
    pub go_program: bool,
    /// Kept for files that say how things fit together.
    pub text: Option<String>,
    /// Of code: what it imports.
    pub imports: Vec<(String, u32)>,
    /// Of code: gRPC services it may serve or call.
    pub roles: Vec<(String, Role, u32)>,
    /// Of code: the environment variables it may read, as far as they look like some.
    pub variables: HashSet<String>,
    /// gRPC services it defines.
    pub services: Vec<(String, u32)>,
    /// What it says about the package or program it is part of.
    pub doc: Option<String>,
    /// Of documents: the paths they mention.
    pub mentions: Vec<docs::Mention>,
}

pub(crate) struct Tip {
    pub facts: RepoFacts,
    pub entries: Vec<Entry>,
}

/// Every repository at or below `path`. A clone inside a clone is found through neither.
pub fn repositories(path: &Path) -> Result<Vec<PathBuf>> {
    if let Ok(repo) = Repository::discover(path) {
        return Ok(vec![repo.workdir().unwrap_or(repo.path()).to_path_buf()]);
    }
    let mut found = Vec::new();
    descend(path, 0, &mut found).with_context(|| format!("reading {}", path.display()))?;
    if found.is_empty() {
        bail!("no git repository in {}", path.display());
    }
    Ok(found)
}

fn descend(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) -> Result<()> {
    if Repository::open(dir).is_ok() {
        found.push(dir.to_path_buf());
        return Ok(());
    }
    if depth == MAX_DEPTH {
        return Ok(());
    }
    let mut below: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    below.sort();
    for dir in below {
        // An unreadable folder among many should not end the survey.
        let _ = descend(&dir, depth + 1, found);
    }
    Ok(())
}

/// A repository to read, and what an index already knows about it.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub path: PathBuf,
    pub name: Option<String>,
    /// The branch that counts as trunk, when that is not for git to say.
    pub trunk: Option<String>,
}

impl Source {
    /// Where an indexed repository was read from.
    pub fn of(repo: &cgraph_store::Repo) -> Source {
        Source {
            path: repo.location.clone().into(),
            name: Some(repo.name.clone()),
            trunk: repo.trunk_pinned.then(|| repo.trunk_name.clone()),
        }
    }

    /// The commit that would be read.
    pub fn tip(&self) -> Result<Option<Oid>> {
        Ok(git::refs(&git::open(&self.path)?, self.trunk.as_deref())?.trunk)
    }
}

/// Every repository in `paths`, in a fixed order.
pub fn sources(paths: &[PathBuf]) -> Result<Vec<Source>> {
    let mut locations = BTreeSet::new();
    for path in paths {
        for found in repositories(path)? {
            locations.insert(found.canonicalize().unwrap_or(found));
        }
    }
    Ok(locations.into_iter().map(|path| Source { path, ..Source::default() }).collect())
}

/// Everything the answers are made from, read once.
pub struct Ground {
    pub(crate) tips: Vec<Tip>,
    pub(crate) logs: Vec<Log>,
}

pub fn read(sources: &[Source]) -> Result<Ground> {
    read_again(sources, &[])
}

/// The same, without reading commits again that are in `before`: history is what takes long,
/// and most of it never changes.
pub(crate) fn read_again(sources: &[Source], before: &[(&str, &Log)]) -> Result<Ground> {
    let mut names: HashSet<String> = sources.iter().filter_map(|s| s.name.clone()).collect();
    let (mut tips, mut logs) = (Vec::new(), Vec::new());
    for source in sources {
        let location = source.path.display().to_string();
        let repo = git::open(&source.path)?;
        git::check_supported(&repo).with_context(|| location.clone())?;
        let refs = git::refs(&repo, source.trunk.as_deref())?;
        let base = git::default_name(&repo);
        // Two clones can share a directory name. Ids may not.
        let name = source.name.clone().unwrap_or_else(|| {
            (1..)
                .map(|n| if n == 1 { base.clone() } else { format!("{base}~{n}") })
                .find(|n| !names.contains(n))
                .expect("some number is free")
        });
        names.insert(name.clone());
        let mut tip = read_tip(&repo, refs.trunk)?;
        let known = before.iter().find(|(l, _)| *l == location).map(|(_, log)| *log);
        logs.push(log(&repo, refs.trunk, known)?);
        tip.facts.name = name;
        tip.facts.location = location;
        tip.facts.trunk = refs.trunk_name;
        tips.push(tip);
    }
    Ok(Ground { tips, logs })
}

pub fn survey(ground: &Ground) -> Survey {
    let tips = &ground.tips;
    let mut systems = Vec::new();
    let mut classes: BTreeMap<Class, Tally> = BTreeMap::new();
    let mut unknown: HashMap<String, usize> = HashMap::new();
    let mut unowned = Tally::default();
    let mut histories = Vec::new();
    for (tip, log) in tips.iter().zip(&ground.logs) {
        for e in &tip.entries {
            let tally = classes.entry(e.class).or_default();
            tally.files += 1;
            tally.lines += e.lines;
            if e.class == Class::Unknown {
                let name = file_name(&e.path);
                let ext = name.rsplit_once('.').map_or(name.to_string(), |(_, x)| format!(".{x}"));
                *unknown.entry(ext).or_default() += 1;
            }
        }
        let found = systems_of(tip, &mut unowned);
        let index: HashMap<&str, usize> =
            found.iter().enumerate().map(|(i, s)| (s.dir.as_str(), i)).collect();
        histories.push(log.past(found.len(), |path| owner(&index, path)));
        systems.push(found);
    }
    let as_of = ground.as_of();
    let mut systems: Vec<System> = systems
        .into_iter()
        .zip(histories)
        .zip(tips)
        .flat_map(|((found, history), tip)| {
            let shallow = tip.facts.shallow;
            found.into_iter().zip(history).map(move |(s, h)| h.finish(s, as_of, shallow))
        })
        .collect();
    systems.sort_by(|a, b| {
        (a.support, a.kind, std::cmp::Reverse(a.lines), &a.id).cmp(&(
            b.support,
            b.kind,
            std::cmp::Reverse(b.lines),
            &b.id,
        ))
    });
    let mut unknown: Vec<(String, usize)> = unknown.into_iter().collect();
    unknown.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let repos = tips.iter().map(|t| t.facts.clone()).collect();
    Survey { as_of, repos, classes, unknown, systems, unowned }
}

impl Ground {
    /// "Now": the newest commit anywhere in it.
    pub fn as_of(&self) -> i64 {
        self.logs.iter().map(|l| l.newest).max().unwrap_or(0)
    }
}

fn read_tip(repo: &Repository, trunk: Option<Oid>) -> Result<Tip> {
    let mut files: Vec<(String, Oid)> = Vec::new();
    let mut submodules = Vec::new();
    if let Some(trunk) = trunk {
        repo.find_commit(raw(trunk))?.tree()?.walk(git2::TreeWalkMode::PreOrder, |dir, e| {
            let path = format!("{dir}{}", String::from_utf8_lossy(e.name_bytes()));
            match e.kind() {
                // A symbolic link has no content of its own.
                Some(ObjectType::Blob) if e.filemode() != 0o120000 => {
                    files.push((path, oid(e.id())))
                }
                Some(ObjectType::Commit) => submodules.push(path),
                _ => {}
            }
            git2::TreeWalkResult::Ok
        })?;
    }
    let entries = with_repo(repo.path(), &files, |repo, (path, blob)| {
        let blob = repo.find_blob(raw(*blob)).with_context(|| format!("reading {path}"))?;
        let text = (blob.size() <= MAX_BYTES && !blob.is_binary())
            .then(|| std::str::from_utf8(blob.content()).ok())
            .flatten();
        // A large text file is still text.
        let head = if text.is_none() && !blob.is_binary() { Some("") } else { text };
        let class = classify::classify(path, head);
        let ours = class != Class::Vendored;
        let kept = ours
            && (matches!(class, Class::Infra | Class::Ci)
                || unit::is_package_manifest(path)
                || unit::is_readme(path)
                || classify::is_yaml(path) && class != Class::Generated
                || file_name(path).starts_with(".env")
                || classify::language(path) == Some("Shell")
                || file_name(path).starts_with("tsconfig")
                // What Terraform fills in for a container service.
                || path.ends_with(".tpl")
                || path.ends_with(".tftpl")
                || path.ends_with(".json")
                    && class == Class::Config
                    && text.is_some_and(|t| t.len() < 100_000 && t.contains("\"image\"")));
        let code = text.filter(|_| class == Class::Code);
        Ok(Entry {
            path: path.clone(),
            class,
            lines: text.map_or(0, |t| t.lines().count()),
            go_program: ours && text.is_some_and(|t| unit::is_go_program(path, t)),
            text: text.filter(|_| kept).map(str::to_string),
            imports: code.map_or(Vec::new(), |t| uses::imports(path, t)),
            variables: code.map_or(HashSet::new(), uses::variables),
            roles: code.map_or(Vec::new(), |t| uses::roles(path, t)),
            services: code.filter(|_| path.ends_with(".proto")).map_or(Vec::new(), uses::services),
            doc: code.and_then(|t| unit::doc_summary(path, t)),
            mentions: text
                .filter(|_| ours && docs::is_document(path) && !docs::is_record(path))
                .map_or(Vec::new(), docs::mentions),
        })
    })?;
    let facts = RepoFacts {
        name: String::new(),
        location: String::new(),
        trunk: String::new(),
        commits: 0,
        shallow: !git::shallow_boundary(repo)?.is_empty(),
        submodules,
    };
    Ok(Tip { facts, entries })
}

/// Deepest directory in `systems` that contains `path`.
pub(crate) fn owner(systems: &HashMap<&str, usize>, path: &str) -> Option<usize> {
    let mut dir = parent(path);
    loop {
        if let Some(i) = systems.get(dir) {
            return Some(*i);
        }
        if dir.is_empty() {
            return None;
        }
        dir = parent(dir);
    }
}

pub(crate) fn systems_of(tip: &Tip, unowned: &mut Tally) -> Vec<System> {
    #[derive(Default)]
    struct Found {
        name: Option<String>,
        about: Option<(String, String)>,
        evidence: Vec<String>,
        programs: BTreeSet<String>,
        program: bool,
    }
    let repo = &tip.facts.name;
    let mut found: BTreeMap<&str, Found> = BTreeMap::new();
    let mut readmes: HashMap<&str, (&str, &str)> = HashMap::new();
    for e in &tip.entries {
        let dir = parent(&e.path);
        if let Some(text) = &e.text {
            if unit::is_readme(&e.path) {
                readmes.insert(dir, (&e.path, text));
            }
            if unit::is_package_manifest(&e.path)
                && let Some(p) = unit::package(&e.path, text)
            {
                let at = found.entry(dir).or_default();
                at.evidence.push(e.path.clone());
                at.name = at.name.take().or(p.name);
                at.about = at.about.take().or(p.about.map(|a| (a, e.path.clone())));
                at.program |= !p.programs.is_empty();
                at.programs.extend(p.programs);
            }
        }
        if e.go_program {
            let at = found.entry(dir).or_default();
            at.evidence.push(e.path.clone());
            at.program = true;
            at.programs.insert(unit::display_name(repo, dir));
        }
        if matches!(e.class, Class::Infra) && classify::is_dockerfile(&e.path) {
            // An image is not a system unless there is code beside it; see below.
            let at = found.entry(dir).or_default();
            at.evidence.push(e.path.clone());
            at.program = true;
        }
        if let Some(dir) = rust_program(&e.path) {
            found.entry(dir).or_default().program = true;
        }
    }
    let owns_code = |dir: &str| {
        let index: HashMap<&str, usize> = found.keys().enumerate().map(|(i, d)| (*d, i)).collect();
        let me = index[dir];
        tip.entries.iter().any(|e| e.class == Class::Code && owner(&index, &e.path) == Some(me))
    };
    let bare: Vec<&str> = found
        .iter()
        .filter(|(_, f)| f.evidence.iter().all(|e| classify::is_dockerfile(e)))
        .map(|(d, _)| *d)
        .collect();
    let bare: Vec<&str> = bare.into_iter().filter(|d| !owns_code(d)).collect();
    for dir in bare {
        found.remove(dir);
    }

    let docs = documented(tip);
    let mut systems: Vec<System> = found
        .into_iter()
        .map(|(dir, f)| System {
            id: format!("{repo}:{dir}"),
            repo: repo.clone(),
            dir: dir.to_string(),
            name: unit::display_name(repo, dir),
            kind: if f.program { Kind::Program } else { Kind::Package },
            support: classify::is_support_dir(dir),
            about: f.about.or_else(|| {
                // `cart/src` is described by `cart/README.md`.
                let above = dir.strip_suffix("/src").unwrap_or(dir);
                let readme = readmes.get(dir).or_else(|| readmes.get(above));
                let said = |(path, text): &(&str, &str)| {
                    Some((unit::readme_summary(text)?, path.to_string()))
                };
                readme.and_then(said).or_else(|| spoken(&docs, dir))
            }),
            evidence: f.evidence,
            programs: f.programs.into_iter().collect(),
            files: 0,
            lines: 0,
            languages: Vec::new(),
            authors: Vec::new(),
            commits: 0,
            recent_commits: 0,
            first: None,
            last: None,
            activity: Activity::Unknown,
        })
        .collect();
    let dirs: Vec<String> = systems.iter().map(|s| s.dir.clone()).collect();
    let index: HashMap<&str, usize> =
        dirs.iter().enumerate().map(|(i, d)| (d.as_str(), i)).collect();
    let mut languages: Vec<BTreeMap<&str, usize>> = vec![BTreeMap::new(); systems.len()];
    for e in &tip.entries {
        let lines = if e.class == Class::Code { e.lines } else { 0 };
        let Some(i) = owner(&index, &e.path) else {
            if e.class == Class::Code {
                unowned.files += 1;
                unowned.lines += e.lines;
            }
            continue;
        };
        systems[i].files += 1;
        systems[i].lines += lines;
        if e.class == Class::Code
            && let Some(l) = classify::language(&e.path)
        {
            *languages[i].entry(l).or_default() += lines;
        }
    }
    for (s, l) in systems.iter_mut().zip(languages) {
        s.languages = l.into_iter().map(|(n, c)| (n.to_string(), c)).collect();
        order(&mut s.languages);
    }
    systems
}

/// What the code in each directory says it is, and in which file.
pub(crate) fn documented(tip: &Tip) -> HashMap<&str, (&str, &str)> {
    let mut out: HashMap<&str, (&str, &str)> = HashMap::new();
    for e in &tip.entries {
        if let Some(doc) = &e.doc {
            let at = out.entry(parent(&e.path)).or_insert((doc, &e.path));
            // A file that is there for this has the last word.
            if matches!(file_name(&e.path), "doc.go" | "lib.rs" | "__init__.py") {
                *at = (doc, &e.path);
            }
        }
    }
    out
}

/// In `dir`, or where the language puts the top of what `dir` is about.
pub(crate) fn spoken(docs: &HashMap<&str, (&str, &str)>, dir: &str) -> Option<(String, String)> {
    let name = file_name(dir).replace('-', "_");
    let below =
        |rest: &str| if dir.is_empty() { rest.to_string() } else { format!("{dir}/{rest}") };
    let places = [dir.to_string(), below("src"), below(&name), below(&format!("src/{name}"))];
    let (doc, path) = places.iter().find_map(|d| docs.get(d.as_str()))?;
    Some((doc.to_string(), path.to_string()))
}

/// The crate directory, for a file Cargo builds a program from by convention.
fn rust_program(path: &str) -> Option<&str> {
    let (dir, rest) = match path.strip_prefix("src/") {
        Some(rest) => ("", rest),
        None => path.rsplit_once("/src/")?,
    };
    (rest == "main.rs" || rest.starts_with("bin/") && rest.ends_with(".rs")).then_some(dir)
}

#[derive(Clone, Default)]
pub(crate) struct Past {
    pub commits: usize,
    times: Vec<i64>,
    authors: HashMap<String, usize>,
    pub first: Option<i64>,
    pub last: Option<i64>,
}

impl Past {
    fn finish(self, mut s: System, as_of: i64, shallow: bool) -> System {
        s.commits = self.commits;
        s.recent_commits = self.recent(as_of);
        s.first = self.first.filter(|_| !shallow);
        s.last = self.last;
        s.activity = activity(self.last, as_of, shallow);
        s.authors = self.authors();
        s
    }

    pub fn recent(&self, as_of: i64) -> usize {
        self.times.iter().filter(|t| **t > as_of - RECENT).count()
    }

    /// Commits by authors that `are`.
    pub fn by(&self, are: impl Fn(&str) -> bool) -> usize {
        self.authors.iter().filter(|(a, _)| are(a)).map(|(_, n)| n).sum()
    }

    pub fn after(&self, time: i64) -> usize {
        self.times.iter().filter(|t| **t > time).count()
    }

    /// Those with the most commits.
    pub fn authors(&self) -> Vec<(String, usize)> {
        let mut authors: Vec<(String, usize)> =
            self.authors.iter().map(|(a, n)| (a.clone(), *n)).collect();
        authors.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        authors.truncate(5);
        authors
    }
}

pub(crate) fn activity(last: Option<i64>, as_of: i64, shallow: bool) -> Activity {
    match last {
        Some(t) if t > as_of - RECENT => Activity::Active,
        _ if shallow => Activity::Unknown,
        Some(t) if t > as_of - DORMANT => Activity::Quiet,
        _ => Activity::Dormant,
    }
}

/// Whether `path` is `dir` or below it.
pub(crate) fn is_within(path: &str, dir: &str) -> bool {
    dir.is_empty()
        || path.strip_prefix(dir).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn is_bot(name: &str, email: &str) -> bool {
    let name = name.to_lowercase();
    let mailbox = email.split('@').next().unwrap_or_default();
    let bot =
        |s: &str| s.split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "bot" | "robot"));
    bot(&name)
        || bot(mailbox)
        || ["renovate", "dependabot", "github action", "github-action", "jenkins"]
            .iter()
            .any(|b| name.contains(b))
}

/// Whether an author is a program that writes code when asked to. Its commits are changes like
/// any other, but nobody can go and ask it.
pub(crate) fn is_agent(name: &str) -> bool {
    let name = name.to_lowercase();
    let first = name.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default();
    matches!(first, "copilot" | "claude" | "codex" | "devin" | "cursoragent") && !name.contains(' ')
        || matches!(name.as_str(), "cursor agent" | "claude code" | "devin ai" | "openai codex")
}

/// Whether the first line of a commit message says that the commit corrects something.
fn is_fix(summary: &str) -> bool {
    summary.split(|c: char| !c.is_alphanumeric()).any(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "fix"
                | "fixes"
                | "fixed"
                | "fixing"
                | "bug"
                | "bugfix"
                | "hotfix"
                | "revert"
                | "reverts"
                | "reverted"
                | "regression"
                | "broken"
                | "crash"
                | "crashes"
                | "panic"
                | "race"
                | "deadlock"
                | "leak"
        )
    })
}

/// Who changed which files of trunk, and when. Merges are left out, as everywhere in cgraph, and
/// automation counts for nothing: a dependency bot keeps no system alive.
#[derive(Default)]
pub(crate) struct Log {
    /// Every path that ever changed.
    pub paths: Vec<String>,
    pub authors: Vec<String>,
    pub changes: Vec<Change>,
    /// Time of the newest commit of any kind.
    pub newest: i64,
    /// Commits that count for nothing here, and their time.
    quiet: HashMap<Oid, i64>,
    boundary: HashSet<Oid>,
}

#[derive(Clone)]
pub(crate) struct Change {
    id: Oid,
    pub time: i64,
    pub author: u32,
    /// Index into `Log::paths`, sorted.
    pub files: Vec<u32>,
    /// It says that it corrects something.
    pub fix: bool,
}

impl Log {
    /// The history of `count` things, given which of them a path belongs to.
    pub fn past(&self, count: usize, of: impl Fn(&str) -> Option<usize>) -> Vec<Past> {
        let mut out = vec![Past::default(); count];
        for (change, things) in self.changes.iter().zip(self.sets(of)) {
            for i in things {
                let past = &mut out[i as usize];
                let time = change.time;
                past.commits += 1;
                past.times.push(time);
                *past.authors.entry(self.authors[change.author as usize].clone()).or_default() += 1;
                past.first = Some(past.first.map_or(time, |t| t.min(time)));
                past.last = Some(past.last.map_or(time, |t| t.max(time)));
            }
        }
        out
    }

    /// What each commit touched, sorted and without repeats.
    pub fn sets(&self, of: impl Fn(&str) -> Option<usize>) -> Vec<Vec<u32>> {
        let of: Vec<Option<u32>> = self.paths.iter().map(|p| of(p).map(|i| i as u32)).collect();
        let set = |c: &Change| {
            let mut set: Vec<u32> = c.files.iter().filter_map(|f| of[*f as usize]).collect();
            set.sort_unstable();
            set.dedup();
            set
        };
        self.changes.iter().map(set).collect()
    }
}

fn log(repo: &Repository, trunk: Option<Oid>, before: Option<&Log>) -> Result<Log> {
    let boundary = git::shallow_boundary(repo)?;
    // The oldest commits of a shallow clone look different once there is more.
    let before = before.filter(|b| b.boundary == boundary);
    let mut out = Log { boundary, ..Log::default() };
    let Some(trunk) = trunk else { return Ok(out) };
    let mut walk = repo.revwalk()?;
    walk.push(raw(trunk))?;
    let commits: Vec<Oid> = walk.map(|id| Ok(oid(id?))).collect::<Result<_>>()?;

    let known: HashMap<Oid, &Change> =
        before.into_iter().flat_map(|b| &b.changes).map(|c| (c.id, c)).collect();
    let quiet = |id: &Oid| before.and_then(|b| b.quiet.get(id));
    let fresh: Vec<Oid> = commits
        .iter()
        .filter(|id| !known.contains_key(*id) && quiet(id).is_none())
        .copied()
        .collect();
    let read = with_repo(repo.path(), &fresh, |repo, id| {
        let c = repo.find_commit(raw(*id))?;
        let time = c.time().seconds();
        let author = c.author();
        let name = String::from_utf8_lossy(author.name_bytes()).trim().to_string();
        let email = String::from_utf8_lossy(author.email_bytes()).to_lowercase();
        let fix = is_fix(&String::from_utf8_lossy(c.summary_bytes().unwrap_or_default()));
        let mut paths = Vec::new();
        if c.parent_count() > 1 || out.boundary.contains(id) || is_bot(&name, &email) {
            return Ok((*id, (time, name, fix, paths)));
        }
        let before = c.parents().next().map(|p| p.tree()).transpose()?;
        changed(repo, before.as_ref(), Some(&c.tree()?), &mut String::new(), &mut |path| {
            paths.push(path.to_string());
        })?;
        Ok((*id, (time, name, fix, paths)))
    })?;
    let mut read: HashMap<Oid, (i64, String, bool, Vec<String>)> = read.into_iter().collect();

    let numbered = |list: &[String]| -> HashMap<String, u32> {
        list.iter().enumerate().map(|(i, text)| (text.clone(), i as u32)).collect()
    };
    let mut paths = before.map_or(HashMap::new(), |b| numbered(&b.paths));
    let mut authors = before.map_or(HashMap::new(), |b| numbered(&b.authors));
    let number = |known: &mut HashMap<String, u32>, text: String| {
        let next = known.len() as u32;
        *known.entry(text).or_insert(next)
    };
    for id in commits {
        if let Some(change) = known.get(&id) {
            out.newest = out.newest.max(change.time);
            out.changes.push((*change).clone());
            continue;
        }
        let (time, name, fix, touched) = match read.remove(&id) {
            Some(new) => new,
            None => (quiet(&id).copied().unwrap_or_default(), String::new(), false, Vec::new()),
        };
        out.newest = out.newest.max(time);
        if touched.is_empty() {
            out.quiet.insert(id, time);
            continue;
        }
        let mut files: Vec<u32> = touched.into_iter().map(|p| number(&mut paths, p)).collect();
        files.sort_unstable();
        out.changes.push(Change { id, time, author: number(&mut authors, name), files, fix });
    }
    let in_order = |known: HashMap<String, u32>| {
        let mut all: Vec<(String, u32)> = known.into_iter().collect();
        all.sort_unstable_by_key(|(_, i)| *i);
        all.into_iter().map(|(text, _)| text).collect()
    };
    out.paths = in_order(paths);
    out.authors = in_order(authors);
    Ok(out)
}

/// Paths of files that differ. Equal subtrees are never opened, which is what makes a long
/// history affordable.
fn changed(
    repo: &Repository,
    before: Option<&Tree>,
    after: Option<&Tree>,
    dir: &mut String,
    found: &mut dyn FnMut(&str),
) -> Result<()> {
    let list = |t: Option<&Tree>| -> BTreeMap<Vec<u8>, (git2::Oid, Option<ObjectType>)> {
        t.into_iter()
            .flat_map(|t| {
                t.iter().map(|e| (e.name_bytes().to_vec(), (e.id(), e.kind()))).collect::<Vec<_>>()
            })
            .collect()
    };
    let (old, new) = (list(before), list(after));
    let names: BTreeSet<&Vec<u8>> = old.keys().chain(new.keys()).collect();
    for name in names {
        let (a, b) = (old.get(name), new.get(name));
        if a == b {
            continue;
        }
        let len = dir.len();
        dir.push_str(&String::from_utf8_lossy(name));
        let tree = |side: Option<&(git2::Oid, Option<ObjectType>)>| match side {
            Some((id, Some(ObjectType::Tree))) => repo.find_tree(*id).map(Some),
            _ => Ok(None),
        };
        let is_file = |side: Option<&(git2::Oid, Option<ObjectType>)>| {
            side.is_some_and(|(_, kind)| *kind != Some(ObjectType::Tree))
        };
        if is_file(a) || is_file(b) {
            found(dir);
        }
        let (old, new) = (tree(a)?, tree(b)?);
        if old.is_some() || new.is_some() {
            dir.push('/');
            changed(repo, old.as_ref(), new.as_ref(), dir, found)?;
        }
        dir.truncate(len);
    }
    Ok(())
}

/// Largest first, but schemas after programs: a service in fifty lines of Go next to its copy of
/// everybody's `.proto` files is a Go service.
pub(crate) fn order(languages: &mut [(String, usize)]) {
    let schema = |l: &str| matches!(l, "Protobuf" | "Thrift" | "SQL");
    languages.sort_by(|a, b| {
        schema(&a.0).cmp(&schema(&b.0)).then(b.1.cmp(&a.1)).then_with(|| a.0.cmp(&b.0))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automation() {
        for (name, email) in [
            ("dependabot[bot]", "1+dependabot[bot]@users.noreply.github.com"),
            ("Mend Renovate", "bot@renovateapp.com"),
            ("Release", "ci-robot@example.com"),
        ] {
            assert!(is_bot(name, email), "{name}");
        }
        assert!(!is_bot("Abbott Talbot", "abbott@example.com"));
        assert!(is_agent("Copilot") && is_agent("copilot-swe-agent") && is_agent("Claude Code"));
        assert!(!is_agent("Claude Monet") && !is_agent("Devin Smith"));
    }

    #[test]
    fn fixes() {
        assert!(is_fix("fix(cart): count twice") && is_fix("Revert \"Add prefix\""));
        assert!(!is_fix("Add a prefix to debug names"));
    }

    #[test]
    fn rust_programs() {
        assert_eq!(rust_program("src/main.rs"), Some(""));
        assert_eq!(rust_program("crates/a/src/bin/b.rs"), Some("crates/a"));
        assert_eq!(rust_program("crates/a/src/lib.rs"), None);
    }
}
