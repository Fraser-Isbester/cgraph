//! What cgraph remembers between runs.
//!
//! The store holds only *facts read from git*: commits, what each one changed, branch tips
//! and the files at the tip of trunk. Everything a user sees (heat, partition, contention,
//! edges) is recomputed from these facts, so there is no derived state to go stale.
//!
//! Two operations change a repository, and each is one transaction:
//!
//! 1. [`Store::append`] stages commits, parents before children. Readers do not see them. A
//!    crash between batches loses nothing: the next run carries on from what is staged.
//! 2. [`Store::publish`] reveals staged commits, moves the branch tips, swaps the file
//!    snapshot and drops unreachable commits, all at once. Readers see the old state or the
//!    new one.

mod sqlite;
pub use sqlite::Sqlite;

#[cfg(feature = "postgres")]
mod pg;
#[cfg(feature = "postgres")]
pub use pg::Postgres;

use anyhow::{Result, bail};
use cgraph_core::graph::NodeKind;
use cgraph_lang::manifest::Manifest;
use cgraph_lang::outline::Outline;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::Path;

/// Bump on any change to the tables.
pub const SCHEMA_VERSION: i64 = 2;

/// A git object id (SHA-1).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Oid(pub [u8; 20]);

impl Oid {
    pub fn from_slice(bytes: &[u8]) -> Result<Oid> {
        match bytes.try_into() {
            Ok(b) => Ok(Oid(b)),
            Err(_) => bail!("expected a 20-byte object id, got {} bytes", bytes.len()),
        }
    }

    pub fn short(&self) -> String {
        self.to_string()[..10].to_string()
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

/// What a commit did to one symbol, or to a file as a whole when `qual` is empty.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Change {
    pub path: String,
    pub qual: String,
    pub kind: NodeKind,
    /// Previous `(path, qual)` when the symbol was moved or renamed here.
    pub from: Option<(String, String)>,
    pub old: Option<u128>,
    pub new: Option<u128>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub oid: Oid,
    pub parents: Vec<Oid>,
    pub author: String,
    pub email: String,
    pub author_time: i64,
    pub commit_time: i64,
    pub subject: String,
    /// `None` when the commit has no change of its own to identify.
    pub patch: Option<u128>,
    /// History was cut off here by a shallow clone; what it changed is unknown.
    pub boundary: bool,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Head {
    /// For display. Nothing is ever decided from it.
    pub name: String,
    pub oid: Oid,
    pub squash_patch: Option<u128>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    pub name: String,
    /// Where the repository was when last indexed.
    pub location: String,
    pub extractor: u32,
    pub trunk_name: String,
    /// Trunk was named by the user and stays so until they say otherwise.
    pub trunk_pinned: bool,
    pub trunk: Option<Oid>,
    /// Where git's own shallow file cut history off, sorted. Empty for a full clone.
    pub boundary: Vec<Oid>,
    pub heads: Vec<Head>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub blob: Oid,
    pub outline: Option<Outline>,
    pub manifest: Option<Manifest>,
}

/// The new visible state of one repository.
#[derive(Clone, Debug)]
pub struct Publication {
    pub repo: Repo,
    pub changed_files: Vec<File>,
    pub removed_files: Vec<String>,
    /// Commits no ref reaches any more.
    pub pruned: Vec<Oid>,
    /// Commits readers already see whose facts are different now, because a shallow clone
    /// was deepened or cut shorter.
    pub replaced: Vec<Commit>,
    /// The commits were staged under this other name. They take the place of whatever
    /// `repo.name` held, which is how a rebuild stays invisible until it is finished.
    pub staged_as: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub repo: Repo,
    /// Sorted by object id.
    pub commits: Vec<Commit>,
    /// Sorted by path.
    pub files: Vec<File>,
}

/// Held while indexing. Released on drop.
pub trait Guard {}

pub trait Store: Send {
    /// Changes whenever something is published.
    fn generation(&mut self) -> Result<i64>;
    /// One indexer at a time; blocks until the other finishes.
    fn lock(&self) -> Result<Box<dyn Guard>>;
    /// Published repositories, by name.
    fn repos(&mut self) -> Result<Vec<Repo>>;
    /// Every stored commit, staged ones included, and whether it is a shallow boundary.
    fn commit_ids(&mut self, repo: &str) -> Result<HashMap<Oid, bool>>;
    fn file_ids(&mut self, repo: &str) -> Result<BTreeMap<String, Oid>>;
    /// Stage a batch of commits that are not stored yet.
    fn append(&mut self, repo: &str, commits: &[Commit]) -> Result<()>;
    fn publish(&mut self, publication: &Publication) -> Result<()>;
    fn load(&mut self, repo: &str) -> Result<Option<Snapshot>>;
    fn remove(&mut self, repo: &str) -> Result<()>;
}

/// Open a store by URL (`postgres://..`) or file path.
pub fn open(target: &str) -> Result<Box<dyn Store>> {
    if is_postgres(target) {
        #[cfg(feature = "postgres")]
        return Ok(Box::new(Postgres::open(target)?));
        #[cfg(not(feature = "postgres"))]
        bail!("this build of cgraph has no Postgres support (enable the `postgres` feature)");
    }
    Ok(Box::new(Sqlite::open(Path::new(target))?))
}

/// Open for reading only. The database itself refuses writes through this handle.
pub fn open_read_only(target: &str) -> Result<Box<dyn Store>> {
    if is_postgres(target) {
        #[cfg(feature = "postgres")]
        return Ok(Box::new(Postgres::open_read_only(target)?));
        #[cfg(not(feature = "postgres"))]
        bail!("this build of cgraph has no Postgres support (enable the `postgres` feature)");
    }
    Ok(Box::new(Sqlite::open_read_only(Path::new(target))?))
}

pub fn is_postgres(target: &str) -> bool {
    target.starts_with("postgres://") || target.starts_with("postgresql://")
}

impl Snapshot {
    /// Content digest, independent of how the store got here: row ids, insertion order and
    /// batching do not show. Two stores with equal digests answer every query alike, but for
    /// what a supplied index adds.
    pub fn digest(&self) -> u128 {
        let mut h = blake3::Hasher::new();
        // `Debug` of plain data is canonical here: field order is fixed, strings are
        // quoted, and every collection is sorted by the loader.
        let mut feed = |part: String| {
            h.update(&(part.len() as u64).to_le_bytes()).update(part.as_bytes());
        };
        let Repo { name, location: _, extractor, trunk_name, trunk_pinned, trunk, boundary, heads } =
            &self.repo;
        feed(format!(
            "{name:?} {extractor} {trunk_name:?} {trunk_pinned} {trunk:?} {boundary:?} {heads:?}"
        ));
        self.commits.iter().for_each(|c| feed(format!("{c:?}")));
        for f in &self.files {
            // What someone supplied is not in git, so no rebuild can come up with it.
            let supplied = f.outline.as_ref().is_some_and(|o| o.names.is_some());
            let bare = supplied.then(|| {
                let outline = f.outline.clone().map(|o| Outline { names: None, ..o });
                File { outline, ..f.clone() }
            });
            feed(format!("{:?}", bare.as_ref().unwrap_or(f)));
        }
        let mut out = [0; 16];
        h.finalize_xof().fill(&mut out);
        u128::from_le_bytes(out)
    }

    /// Problems that would make derived views meaningless. Empty for a sound store.
    pub fn violations(&self) -> Vec<String> {
        let mut out = Vec::new();
        let known: HashSet<Oid> = self.commits.iter().map(|c| c.oid).collect();
        for c in &self.commits {
            for p in c.parents.iter().filter(|p| !known.contains(p)) {
                out.push(format!("commit {} is stored but its parent {} is not", c.oid, p));
            }
            let mut seen = HashSet::new();
            for ch in &c.changes {
                if !seen.insert((&ch.path, &ch.qual)) {
                    out.push(format!("commit {} changes {}::{} twice", c.oid, ch.path, ch.qual));
                }
                if ch.old.is_none() && ch.new.is_none() {
                    out.push(format!("commit {}: empty change to {}", c.oid, ch.path));
                }
            }
            if c.parents.len() > 1 && !c.changes.is_empty() {
                out.push(format!("merge {} has changes attributed to it", c.oid));
            }
        }
        let tips = self.repo.heads.iter().map(|h| h.oid).chain(self.repo.trunk);
        let mut stack: Vec<Oid> = tips.collect();
        for t in stack.iter().filter(|t| !known.contains(t)) {
            out.push(format!("branch tip {t} is not stored"));
        }
        let by_oid: HashMap<Oid, &Commit> = self.commits.iter().map(|c| (c.oid, c)).collect();
        let mut reached = HashSet::new();
        while let Some(o) = stack.pop() {
            if reached.insert(o)
                && let Some(c) = by_oid.get(&o)
            {
                stack.extend(&c.parents);
            }
        }
        for c in self.commits.iter().filter(|c| !reached.contains(&c.oid)) {
            out.push(format!("commit {} is stored but no branch reaches it", c.oid));
        }
        for f in &self.files {
            if let Some(o) = &f.outline
                && o.symbols.iter().enumerate().any(|(i, s)| i > 0 && s.parent as usize >= i)
            {
                out.push(format!("{}: a symbol precedes the one that contains it", f.path));
            }
        }
        out
    }
}

pub(crate) fn digest_bytes(d: u128) -> [u8; 16] {
    d.to_be_bytes()
}

pub(crate) fn digest_from(bytes: &[u8]) -> Result<u128> {
    match bytes.try_into() {
        Ok(b) => Ok(u128::from_be_bytes(b)),
        Err(_) => bail!("expected a 16-byte digest, got {} bytes", bytes.len()),
    }
}

pub(crate) fn pack(oids: &[Oid]) -> Vec<u8> {
    oids.iter().flat_map(|o| o.0).collect()
}

pub(crate) fn unpack(bytes: &[u8]) -> Result<Vec<Oid>> {
    bytes.chunks(20).map(Oid::from_slice).collect()
}

pub(crate) fn kind_from(name: &str) -> Result<NodeKind> {
    match NodeKind::parse(name) {
        Some(k) => Ok(k),
        None => bail!("unknown node kind {name:?} in store"),
    }
}
