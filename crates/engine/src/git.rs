//! Reading refs, commits and blobs. Nothing here writes to the repository.

use anyhow::{Context, Result, bail};
use cgraph_store::Oid;
use git2::{ErrorCode, Repository};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

pub fn oid(id: git2::Oid) -> Oid {
    Oid::from_slice(id.as_bytes()).expect("libgit2 is built for SHA-1")
}

pub fn raw(id: Oid) -> git2::Oid {
    git2::Oid::from_bytes(&id.0).expect("20 bytes")
}

pub fn open(path: &Path) -> Result<Repository> {
    Repository::discover(path).with_context(|| format!("no git repository at {}", path.display()))
}

/// Default place for a repository's index: inside its git directory, shared by all
/// worktrees and invisible to `git status`.
pub fn default_store(repo: &Repository) -> PathBuf {
    repo.commondir().join("cgraph").join("index.db")
}

/// Name for display and for node ids, taken from the directory.
pub fn default_name(repo: &Repository) -> String {
    let dir = if repo.is_bare() { repo.path() } else { repo.workdir().unwrap_or(repo.path()) };
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let name = dir.file_name().map_or("repo".into(), |n| n.to_string_lossy().into_owned());
    // Ids are `repo:path::symbol`.
    name.trim_end_matches(".git").replace([':', '/'], "-")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refs {
    pub trunk_name: String,
    pub trunk: Option<Oid>,
    /// Tip to the names that point at it. A branch and its remote copy are one tip.
    pub tips: BTreeMap<Oid, Vec<String>>,
}

/// Read every branch, and decide which commit is trunk.
///
/// Trunk is, in order: `explicit`; `cgraph.trunk` in git config; whatever the remote says
/// its HEAD is; the checked-out branch. It is never guessed from a branch's name.
pub fn refs(repo: &Repository, explicit: Option<&str>) -> Result<Refs> {
    let configured = repo.config().ok().and_then(|c| c.get_string("cgraph.trunk").ok());
    let named = explicit.map(str::to_string).or(configured);
    let (trunk_name, trunk) = match named {
        Some(name) => {
            let object = repo
                .resolve_reference_from_short_name(&name)
                .and_then(|r| r.peel_to_commit())
                .with_context(|| format!("trunk {name:?} is not a branch in this repository"))?;
            (name, Some(oid(object.id())))
        }
        None => default_trunk(repo)?,
    };

    let mut tips: BTreeMap<Oid, Vec<String>> = BTreeMap::new();
    for glob in ["refs/heads/*", "refs/remotes/*"] {
        for r in repo.references_glob(glob)? {
            let r = r?;
            // origin/HEAD is an alias, not a branch.
            if r.kind() == Some(git2::ReferenceType::Symbolic) {
                continue;
            }
            let Ok(commit) = r.peel_to_commit() else { continue };
            let name = String::from_utf8_lossy(r.name_bytes()).into_owned();
            let name = name.splitn(3, '/').nth(2).unwrap_or(&name).to_string();
            tips.entry(oid(commit.id())).or_default().push(name);
        }
    }
    if repo.head_detached().unwrap_or(false)
        && let Ok(head) = repo.head().and_then(|h| h.peel_to_commit())
    {
        tips.entry(oid(head.id())).or_insert_with(|| vec!["HEAD".to_string()]);
    }
    tips.values_mut().for_each(|names| names.sort());
    Ok(Refs { trunk_name, trunk, tips })
}

fn default_trunk(repo: &Repository) -> Result<(String, Option<Oid>)> {
    // The remote's own answer. `origin` first, then others in name order.
    let mut remotes: Vec<String> = repo
        .remotes()
        .map(|r| r.iter().flatten().flatten().map(str::to_string).collect())
        .unwrap_or_default();
    remotes.sort_by_key(|r| (r != "origin", r.clone()));
    for remote in remotes {
        let Ok(head) = repo.find_reference(&format!("refs/remotes/{remote}/HEAD")) else {
            continue;
        };
        if let Ok(target) = head.resolve()
            && let Ok(commit) = target.peel_to_commit()
        {
            let name = String::from_utf8_lossy(target.shorthand_bytes()).into_owned();
            return Ok((name, Some(oid(commit.id()))));
        }
    }
    match repo.head() {
        Ok(head) => {
            let commit = head.peel_to_commit()?;
            let name = String::from_utf8_lossy(head.shorthand_bytes()).into_owned();
            Ok((name, Some(oid(commit.id()))))
        }
        // A repository with no commits yet is empty, not broken.
        Err(e) if matches!(e.code(), ErrorCode::UnbornBranch | ErrorCode::NotFound) => {
            Ok(("HEAD".into(), None))
        }
        Err(e) => Err(e).context("reading HEAD"),
    }
}

/// Commits at which a shallow clone stops.
pub fn shallow_boundary(repo: &Repository) -> Result<HashSet<Oid>> {
    let file = repo.commondir().join("shallow");
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
    };
    text.lines()
        .map(|l| Ok(oid(git2::Oid::from_str(l.trim()).context("malformed shallow file")?)))
        .collect()
}

/// Refuse repositories whose history cannot be read in full.
pub fn check_supported(repo: &Repository) -> Result<()> {
    let config = repo.config()?;
    if config.get_string("extensions.partialclone").is_ok() {
        bail!(
            "this is a partial clone: file contents are missing locally and cgraph never \
             fetches. Run `git fetch --unfilter --refetch` first"
        );
    }
    Ok(())
}

/// A file as it is at `commit`. `None` when the repository, file or text is not available,
/// which is normal for a store that has been copied to another machine.
pub fn read_file(location: &Path, commit: Oid, path: &str) -> Option<String> {
    let repo = Repository::open(location).ok()?;
    let tree = repo.find_commit(raw(commit)).ok()?.tree().ok()?;
    let entry = tree.get_path(Path::new(path)).ok()?;
    let blob = repo.find_blob(entry.id()).ok()?;
    if blob.is_binary() || blob.size() > cgraph_lang::outline::MAX_SOURCE_BYTES {
        return None;
    }
    String::from_utf8(blob.content().to_vec()).ok()
}
