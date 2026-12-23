//! Bringing a store up to date with a repository.

use crate::diff::{self, OutlineCache};
use crate::git::{self, oid, raw};
use anyhow::{Context, Result};
use cgraph_lang::manifest;
use cgraph_lang::outline::EXTRACTOR_VERSION;
use cgraph_store::{File, Head, Oid, Publication, Repo, Store};
use git2::{ObjectType, Repository, TreeWalkMode, TreeWalkResult};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Commits per transaction. A crash repeats at most this much work.
const BATCH: usize = 512;

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Overrides the directory name.
    pub name: Option<String>,
    /// Pins trunk to a branch, now and for later runs. `auto` goes back to detecting it.
    pub trunk: Option<String>,
    /// Discard what is stored for this repository first.
    pub rebuild: bool,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub name: String,
    pub trunk_name: String,
    pub branches: usize,
    pub new_commits: usize,
    pub pruned_commits: usize,
    pub total_commits: usize,
    pub changed_files: usize,
    pub removed_files: usize,
    /// Nothing had moved, so nothing was written.
    pub unchanged: bool,
    pub shallow: bool,
    pub elapsed: Duration,
}

/// Called with `(done, total)` commits.
pub type Progress<'a> = &'a (dyn Fn(usize, usize) + Sync);

pub fn index(
    store: &mut dyn Store,
    path: &Path,
    options: &Options,
    progress: Progress,
) -> Result<Report> {
    let started = Instant::now();
    let repo = git::open(path)?;
    git::check_supported(&repo)?;
    let name = options.name.clone().unwrap_or_else(|| git::default_name(&repo));
    let _guard = store.lock()?;

    let stored = store.repos()?.into_iter().find(|r| r.name == name);
    if options.rebuild || stored.as_ref().is_some_and(|r| r.extractor != EXTRACTOR_VERSION) {
        store.remove(&name)?;
    }
    let trunk = match options.trunk.as_deref() {
        Some("auto") => None,
        Some(named) => Some(named.to_string()),
        None => stored.as_ref().filter(|r| r.trunk_pinned).map(|r| r.trunk_name.clone()),
    };
    let refs = git::refs(&repo, trunk.as_deref())?;
    let boundary = git::shallow_boundary(&repo)?;

    let mut known = store.commit_ids(&name)?;
    // A clone that has been deepened can now say what its old edge commits changed.
    known.retain(|id, was_boundary| !*was_boundary || boundary.contains(id));

    let tips: Vec<Oid> = refs.trunk.into_iter().chain(refs.tips.keys().copied()).collect();
    let (fresh, reachable) = walk(&repo, &tips, &known, &boundary)?;
    append(store, &repo, &name, &boundary, &fresh, progress)?;

    let heads = heads(&repo, &refs)?;
    let record = Repo {
        name: name.clone(),
        location: repo.workdir().unwrap_or(repo.path()).display().to_string(),
        extractor: EXTRACTOR_VERSION,
        trunk_name: refs.trunk_name.clone(),
        trunk_pinned: trunk.is_some(),
        trunk: refs.trunk,
        heads,
    };
    let (changed_files, removed_files) = snapshot(&repo, refs.trunk, &store.file_ids(&name)?)?;
    let pruned: Vec<Oid> =
        store.commit_ids(&name)?.into_keys().filter(|id| !reachable.contains(id)).collect();

    let unchanged = stored.as_ref() == Some(&record)
        && fresh.is_empty()
        && pruned.is_empty()
        && changed_files.is_empty()
        && removed_files.is_empty();
    let report = Report {
        name,
        trunk_name: refs.trunk_name,
        branches: record.heads.len(),
        new_commits: fresh.len(),
        pruned_commits: pruned.len(),
        total_commits: reachable.len(),
        changed_files: changed_files.len(),
        removed_files: removed_files.len(),
        unchanged,
        shallow: !boundary.is_empty(),
        elapsed: started.elapsed(),
    };
    if !unchanged {
        store.publish(&Publication { repo: record, changed_files, removed_files, pruned })?;
    }
    Ok(Report { elapsed: started.elapsed(), ..report })
}

/// Commits to read (parents first) and every reachable commit.
///
/// The whole graph is walked each time: it costs milliseconds per ten thousand commits, and
/// it is what makes force-pushed and deleted branches come out right.
fn walk(
    repo: &Repository,
    tips: &[Oid],
    known: &HashMap<Oid, bool>,
    boundary: &HashSet<Oid>,
) -> Result<(Vec<Oid>, HashSet<Oid>)> {
    let mut seen: HashSet<Oid> = HashSet::new();
    let mut order: Vec<Oid> = Vec::new();
    // Depth-first with an explicit stack; `true` marks the way back up.
    let mut stack: Vec<(Oid, bool)> = tips.iter().map(|t| (*t, false)).collect();
    while let Some((id, done)) = stack.pop() {
        if done {
            order.push(id);
            continue;
        }
        if !seen.insert(id) {
            continue;
        }
        if !known.contains_key(&id) {
            stack.push((id, true));
        }
        if !boundary.contains(&id) {
            let c = repo.find_commit(raw(id)).with_context(|| format!("reading commit {id}"))?;
            stack.extend(c.parent_ids().map(|p| (oid(p), false)));
        }
    }
    Ok((order, seen))
}

fn append(
    store: &mut dyn Store,
    repo: &Repository,
    name: &str,
    boundary: &HashSet<Oid>,
    fresh: &[Oid],
    progress: Progress,
) -> Result<()> {
    let cache = OutlineCache::default();
    let mut done = 0;
    progress(0, fresh.len());
    for batch in fresh.chunks(BATCH) {
        let commits =
            with_repo(repo.path(), batch, |r, id| diff::commit(r, &cache, boundary, *id))?;
        store.append(name, &commits)?;
        done += batch.len();
        progress(done, fresh.len());
    }
    Ok(())
}

/// Parallel map with one repository handle per worker, which libgit2 requires.
fn with_repo<T: Sync, U: Send>(
    path: &Path,
    items: &[T],
    f: impl Fn(&Repository, &T) -> Result<U> + Sync,
) -> Result<Vec<U>> {
    let path: PathBuf = path.to_path_buf();
    items
        .par_iter()
        .map_init(
            || Repository::open(&path),
            |repo, item| match repo {
                Ok(r) => f(r, item),
                Err(e) => Err(anyhow::anyhow!("opening {}: {e}", path.display())),
            },
        )
        .collect()
}

/// Every branch tip, with the patch identity of the branch as a whole for those that have
/// left trunk.
fn heads(repo: &Repository, refs: &git::Refs) -> Result<Vec<Head>> {
    let tips: Vec<(&Oid, &Vec<String>)> = refs.tips.iter().collect();
    let mut heads = with_repo(repo.path(), &tips, |repo, (tip, names)| {
        let squash_patch = match refs.trunk {
            Some(trunk) if trunk != **tip => squash_patch(repo, trunk, **tip)?,
            _ => None,
        };
        Ok(Head { name: names.join(", "), oid: **tip, squash_patch })
    })?;
    heads.sort();
    Ok(heads)
}

fn squash_patch(repo: &Repository, trunk: Oid, tip: Oid) -> Result<Option<u128>> {
    let base = match repo.merge_base(raw(trunk), raw(tip)) {
        Ok(b) => b,
        // Unrelated histories have no branch point to compare with.
        Err(e) if e.code() == git2::ErrorCode::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if base == raw(tip) {
        return Ok(None);
    }
    let (base, tip) = (repo.find_commit(base)?.tree()?, repo.find_commit(raw(tip))?.tree()?);
    diff::patch_identity(repo, Some(&base), &tip)
}

fn snapshot(
    repo: &Repository,
    trunk: Option<Oid>,
    stored: &BTreeMap<String, Oid>,
) -> Result<(Vec<File>, Vec<String>)> {
    let mut current: BTreeMap<String, Oid> = BTreeMap::new();
    if let Some(trunk) = trunk {
        repo.find_commit(raw(trunk))?.tree()?.walk(TreeWalkMode::PreOrder, |dir, entry| {
            if entry.kind() == Some(ObjectType::Blob) {
                let name = String::from_utf8_lossy(entry.name_bytes());
                current.insert(format!("{dir}{name}"), oid(entry.id()));
            }
            TreeWalkResult::Ok
        })?;
    }
    let changed: Vec<(&String, &Oid)> =
        current.iter().filter(|(p, b)| stored.get(*p) != Some(b)).collect();
    let files = with_repo(repo.path(), &changed, |repo, (path, blob)| {
        let (path, blob) = ((*path).clone(), **blob);
        let is_manifest = manifest::is_manifest(&path);
        if !is_manifest && cgraph_lang::outline::Language::of_path(&path).is_none() {
            return Ok(File { path, blob, outline: None, manifest: None });
        }
        let content = repo.find_blob(raw(blob)).with_context(|| format!("reading {path}"))?;
        let manifest = if is_manifest { manifest::parse(&path, content.content()) } else { None };
        Ok(File { outline: diff::full_outline(&path, content.content()), path, blob, manifest })
    })?;
    let removed = stored.keys().filter(|p| !current.contains_key(*p)).cloned().collect();
    Ok((files, removed))
}

/// Cheap check for whether [`index`] would find anything to do.
pub fn is_stale(stored: &Repo) -> Result<bool> {
    let repo = git::open(Path::new(&stored.location))?;
    let pinned = stored.trunk_pinned.then_some(stored.trunk_name.as_str());
    let refs = git::refs(&repo, pinned)?;
    let stored_tips: BTreeMap<Oid, &str> =
        stored.heads.iter().map(|h| (h.oid, h.name.as_str())).collect();
    let tips: BTreeMap<Oid, String> = refs.tips.iter().map(|(o, n)| (*o, n.join(", "))).collect();
    Ok(refs.trunk != stored.trunk
        || refs.trunk_name != stored.trunk_name
        || tips.len() != stored_tips.len()
        || tips.iter().any(|(o, n)| stored_tips.get(o) != Some(&n.as_str())))
}
