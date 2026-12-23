//! What one commit did, in terms of symbols.

use crate::git::{oid, raw};
use anyhow::{Context, Result};
use cgraph_core::graph::NodeKind;
use cgraph_lang::outline::{self, Detail, Language, MAX_SOURCE_BYTES};
use cgraph_store::{Change, Commit, Oid};
use git2::{Delta, DiffOptions, FileMode, Repository, Tree};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

/// Above this many files, patch identity uses blob ids instead of diffing text. Such a
/// commit is an import or a mass rewrite, and nobody rebases those line by line.
const MAX_TEXTUAL_FILES: usize = 2_000;

/// Smallest symbol that may be recognised as renamed by its body alone. Below this,
/// unrelated symbols are alike by coincidence.
const MIN_MOVE_TOKENS: u32 = 16;

/// Identity of one symbol in one version of a file.
#[derive(Clone, Debug)]
struct Item {
    qual: String,
    kind: NodeKind,
    hash: u128,
    tokens: u32,
}

/// Outlines already computed, by blob. History revisits the same blobs constantly: each
/// commit's "before" was some earlier commit's "after".
pub struct OutlineCache {
    shards: Vec<Mutex<Shard>>,
}

type Items = Arc<Vec<Item>>;

#[derive(Default)]
struct Shard {
    items: HashMap<(Oid, Option<Language>), Items>,
    order: VecDeque<(Oid, Option<Language>)>,
}

const SHARDS: usize = 32;
const PER_SHARD: usize = 1024;

impl Default for OutlineCache {
    fn default() -> Self {
        OutlineCache { shards: (0..SHARDS).map(|_| Mutex::default()).collect() }
    }
}

impl OutlineCache {
    fn get(&self, repo: &Repository, path: &str, blob: Oid) -> Result<Items> {
        let language = Language::of_path(path);
        let key = (blob, language);
        let shard = &self.shards[blob.0[0] as usize % SHARDS];
        if let Some(found) = shard.lock().expect("no panics while held").items.get(&key) {
            return Ok(found.clone());
        }
        let items = Arc::new(items(repo, language, blob)?);
        let mut shard = shard.lock().expect("no panics while held");
        if shard.items.insert(key, items.clone()).is_none() {
            shard.order.push_back(key);
            if shard.order.len() > PER_SHARD
                && let Some(old) = shard.order.pop_front()
            {
                shard.items.remove(&old);
            }
        }
        Ok(items)
    }
}

/// A file that is not parsed is one item, identified by its blob.
fn opaque(blob: Oid) -> Item {
    let hash = u128::from_be_bytes(blob.0[..16].try_into().expect("16 of 20 bytes"));
    Item { qual: String::new(), kind: NodeKind::File, hash, tokens: 0 }
}

fn items(repo: &Repository, language: Option<Language>, blob: Oid) -> Result<Vec<Item>> {
    let Some(language) = language else { return Ok(vec![opaque(blob)]) };
    let content = repo.find_blob(raw(blob)).with_context(|| format!("reading blob {blob}"))?;
    Ok(match outline::outline(language, content.content(), Detail::Identities) {
        Some(o) => o
            .symbols
            .into_iter()
            .map(|s| Item { qual: s.qual, kind: s.kind, hash: s.hash, tokens: s.tokens })
            .collect(),
        None => vec![opaque(blob)],
    })
}

/// Identity of everything between two versions, as if it were one commit.
pub fn squashed(
    repo: &Repository,
    cache: &OutlineCache,
    before: &Tree,
    after: &Tree,
) -> Result<Option<u128>> {
    patch_identity(repo, Some(before), after, &changes(repo, cache, Some(before), after)?)
}

/// Read one commit. Merges get no changes: what they combine is already attributed to the
/// commits they combine.
pub fn commit(
    repo: &Repository,
    cache: &OutlineCache,
    boundary: &HashSet<Oid>,
    id: Oid,
) -> Result<Commit> {
    let c = repo.find_commit(raw(id)).with_context(|| format!("reading commit {id}"))?;
    let author = c.author();
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    let boundary = boundary.contains(&id);
    let parents: Vec<Oid> = if boundary { Vec::new() } else { c.parent_ids().map(oid).collect() };
    let mut out = Commit {
        oid: id,
        parents,
        author: text(author.name_bytes()),
        email: text(author.email_bytes()).to_lowercase(),
        author_time: author.when().seconds(),
        commit_time: c.time().seconds(),
        subject: text(c.summary_bytes().unwrap_or_default()),
        patch: None,
        boundary,
        changes: Vec::new(),
    };
    if boundary || out.parents.len() > 1 {
        return Ok(out);
    }
    let before = match out.parents.first() {
        Some(p) => Some(repo.find_commit(raw(*p))?.tree()?),
        None => None,
    };
    let after = c.tree()?;
    out.changes = changes(repo, cache, before.as_ref(), &after)?;
    out.patch = patch_identity(repo, before.as_ref(), &after, &out.changes)?;
    Ok(out)
}

struct Side {
    path: String,
    blob: Oid,
}

/// `(before, after)` for every file that differs. Submodules are other repositories.
fn deltas(diff: &git2::Diff) -> Vec<(Option<Side>, Option<Side>)> {
    let side = |f: git2::DiffFile| {
        let file = !matches!(f.mode(), FileMode::Commit | FileMode::Unreadable);
        (file && !f.id().is_zero()).then(|| Side {
            path: String::from_utf8_lossy(f.path_bytes().unwrap_or_default()).into_owned(),
            blob: oid(f.id()),
        })
    };
    diff.deltas()
        .map(|d| match d.status() {
            Delta::Added => (None, side(d.new_file())),
            Delta::Deleted => (side(d.old_file()), None),
            _ => (side(d.old_file()), side(d.new_file())),
        })
        .filter(|(a, b)| a.is_some() || b.is_some())
        .collect()
}

fn diff_options() -> DiffOptions {
    let mut options = DiffOptions::new();
    options.ignore_submodules(false).include_typechange(true);
    options
}

/// Identity of a textual change, independent of where in the file it applies. Equal for a
/// commit and its rebase, or a branch and its squash. `None` for no change at all.
///
/// Like `git patch-id`, with three differences. Whitespace counts, because it means something
/// in Python. Binary files are told apart by content. And where git compares the lines around
/// a change, this compares the symbols it is in: an unrelated edit next door does not make a
/// rebased commit a different one, and the same line added to two functions is two changes.
pub fn patch_identity(
    repo: &Repository,
    before: Option<&Tree>,
    after: &Tree,
    changes: &[Change],
) -> Result<Option<u128>> {
    let mut options = diff_options();
    options.context_lines(0);
    let diff = repo.diff_tree_to_tree(before, Some(after), Some(&mut options))?;
    let count = diff.deltas().len();
    if count == 0 {
        return Ok(None);
    }
    let hasher = std::cell::RefCell::new(blake3::Hasher::new());
    let ids = |d: &git2::DiffDelta| {
        let mut h = hasher.borrow_mut();
        h.update(d.old_file().id().as_bytes()).update(d.new_file().id().as_bytes());
    };
    let header = |d: &git2::DiffDelta| {
        let mut h = hasher.borrow_mut();
        for f in [d.old_file(), d.new_file()] {
            let path = f.path_bytes().unwrap_or_default();
            h.update(b"F").update(&(path.len() as u32).to_le_bytes()).update(path);
            h.update(&(i32::from(f.mode())).to_le_bytes());
        }
    };
    if count > MAX_TEXTUAL_FILES {
        for d in diff.deltas() {
            header(&d);
            ids(&d);
        }
    } else {
        diff.foreach(
            &mut |d, _| {
                header(&d);
                true
            },
            Some(&mut |d, _| {
                ids(&d);
                true
            }),
            None,
            Some(&mut |_, _, line| {
                let mut h = hasher.borrow_mut();
                h.update(&[line.origin() as u8]);
                h.update(&(line.content().len() as u32).to_le_bytes()).update(line.content());
                true
            }),
        )?;
    }
    // Sorted by path and name already.
    for part in changes.iter().flat_map(|c| [&c.path, &c.qual]) {
        let mut h = hasher.borrow_mut();
        h.update(b"S").update(&(part.len() as u32).to_le_bytes()).update(part.as_bytes());
    }
    let mut out = [0; 16];
    hasher.borrow().finalize_xof().fill(&mut out);
    Ok(Some(u128::from_le_bytes(out)))
}

fn changes(
    repo: &Repository,
    cache: &OutlineCache,
    before: Option<&Tree>,
    after: &Tree,
) -> Result<Vec<Change>> {
    let diff = repo.diff_tree_to_tree(before, Some(after), Some(&mut diff_options()))?;
    let mut removed: Vec<(String, Item)> = Vec::new();
    let mut added: Vec<(String, Item)> = Vec::new();
    let mut out: Vec<Change> = Vec::new();
    // Files that vanished or appeared, with their blobs, to recognise file moves.
    let mut gone: HashMap<String, Oid> = HashMap::new();
    let mut came: HashMap<String, Oid> = HashMap::new();

    for (old, new) in deltas(&diff) {
        let read = |s: &Option<Side>| match s {
            Some(s) => cache.get(repo, &s.path, s.blob),
            None => Ok(Arc::default()),
        };
        let (was, now) = (read(&old)?, read(&new)?);
        match (&old, &new) {
            (Some(o), None) => drop(gone.insert(o.path.clone(), o.blob)),
            (None, Some(n)) => drop(came.insert(n.path.clone(), n.blob)),
            _ => {}
        }
        let path = &new.as_ref().or(old.as_ref()).expect("a delta has a side").path;
        let mut previous: HashMap<&str, &Item> = was.iter().map(|i| (&*i.qual, i)).collect();
        for item in now.iter() {
            match previous.remove(item.qual.as_str()) {
                Some(p) if p.hash == item.hash => {}
                Some(p) => out.push(Change {
                    path: path.clone(),
                    qual: item.qual.clone(),
                    kind: item.kind,
                    from: None,
                    old: Some(p.hash),
                    new: Some(item.hash),
                }),
                None => added.push((path.clone(), item.clone())),
            }
        }
        removed.extend(previous.into_values().map(|i| (path.clone(), i.clone())));
    }
    removed.sort_by(|a, b| (&a.0, &a.1.qual).cmp(&(&b.0, &b.1.qual)));

    pair_moves(&mut removed, &mut added, &gone, &came, &mut out);

    let single = |(path, i): (String, Item), gone: bool| Change {
        path,
        qual: i.qual,
        kind: i.kind,
        from: None,
        old: gone.then_some(i.hash),
        new: (!gone).then_some(i.hash),
    };
    out.extend(removed.into_iter().map(|r| single(r, true)));
    out.extend(added.into_iter().map(|a| single(a, false)));
    out.sort_unstable();
    Ok(out)
}

type Entry = (String, Item);

/// Match things that disappeared with identical things that appeared.
///
/// A pair is accepted only when it is unique on both sides, so a guess is never made
/// between equally good candidates.
fn pair_moves(
    removed: &mut Vec<Entry>,
    added: &mut Vec<Entry>,
    gone: &HashMap<String, Oid>,
    came: &HashMap<String, Oid>,
    out: &mut Vec<Change>,
) {
    let mut votes: BTreeMap<(String, String), u32> = BTreeMap::new();
    // Identical files first: every symbol inside goes along.
    let mut by_blob: HashMap<Oid, (Vec<&String>, Vec<&String>)> = HashMap::new();
    gone.iter().for_each(|(p, b)| by_blob.entry(*b).or_default().0.push(p));
    came.iter().for_each(|(p, b)| by_blob.entry(*b).or_default().1.push(p));
    let renamed: HashMap<&String, &String> = by_blob
        .values()
        .filter_map(|(a, b)| match (a.as_slice(), b.as_slice()) {
            ([a], [b]) => Some((*a, *b)),
            _ => None,
        })
        .collect();
    pair(removed, added, out, &mut votes, |(path, i), old| {
        let path = if old { renamed.get(path).copied()? } else { path };
        Some((path.clone(), i.qual.clone(), i.hash))
    });
    // Same name and body in another file, then same body under another name.
    pair(removed, added, out, &mut votes, |(_, i), _| {
        (i.kind != NodeKind::File).then(|| (String::new(), i.qual.clone(), i.hash))
    });
    pair(removed, added, out, &mut votes, |(_, i), _| {
        (i.tokens >= MIN_MOVE_TOKENS).then(|| (String::new(), String::new(), i.hash))
    });

    // A file whose symbols mostly went to one new file was moved and edited.
    let mut best: BTreeMap<&String, (u32, &String)> = BTreeMap::new();
    for ((from, to), n) in &votes {
        if gone.contains_key(from) && came.contains_key(to) {
            let entry = best.entry(from).or_insert((0, to));
            if *n > entry.0 {
                *entry = (*n, to);
            }
        }
    }
    let targets: Vec<(String, String)> =
        best.into_iter().map(|(f, (_, t))| (f.clone(), t.clone())).collect();
    let mut taken = HashSet::new();
    for (from, to) in targets {
        let left = removed.iter().filter(|(p, i)| *p == from && !i.qual.is_empty()).count() as u32;
        if votes[&(from.clone(), to.clone())] < left || !taken.insert(to.clone()) {
            continue;
        }
        if let (Some(r), Some(a)) = (file_entry(removed, &from), file_entry(added, &to)) {
            out.push(moved(removed.remove(r), added.remove(a)));
        }
    }
}

fn file_entry(entries: &[Entry], path: &str) -> Option<usize> {
    entries.iter().position(|e| e.0 == path && e.1.qual.is_empty())
}

fn moved(old: Entry, new: Entry) -> Change {
    Change {
        path: new.0,
        qual: new.1.qual,
        kind: new.1.kind,
        from: Some((old.0, old.1.qual)),
        old: Some(old.1.hash),
        new: Some(new.1.hash),
    }
}

type MoveKey = (String, String, u128);

fn pair(
    removed: &mut Vec<Entry>,
    added: &mut Vec<Entry>,
    out: &mut Vec<Change>,
    votes: &mut BTreeMap<(String, String), u32>,
    key: impl Fn(&Entry, bool) -> Option<MoveKey>,
) {
    let mut sides: HashMap<MoveKey, (Vec<usize>, Vec<usize>)> = HashMap::new();
    for (i, e) in removed.iter().enumerate() {
        if let Some(k) = key(e, true) {
            sides.entry(k).or_default().0.push(i);
        }
    }
    for (i, e) in added.iter().enumerate() {
        if let Some(k) = key(e, false)
            && let Some(s) = sides.get_mut(&k)
        {
            s.1.push(i);
        }
    }
    let (mut from, mut to) = (HashSet::new(), HashSet::new());
    for (olds, news) in sides.values() {
        if let ([o], [n]) = (olds.as_slice(), news.as_slice()) {
            let (old, new) = (removed[*o].clone(), added[*n].clone());
            *votes.entry((old.0.clone(), new.0.clone())).or_default() += 1;
            out.push(moved(old, new));
            from.insert(*o);
            to.insert(*n);
        }
    }
    let mut at = 0;
    removed.retain(|_| (!from.contains(&at), at += 1).0);
    at = 0;
    added.retain(|_| (!to.contains(&at), at += 1).0);
}

/// Full outline of a file on trunk.
pub fn full_outline(path: &str, content: &[u8]) -> Option<outline::Outline> {
    let language = Language::of_path(path)?;
    (content.len() <= MAX_SOURCE_BYTES)
        .then(|| outline::outline(language, content, Detail::Full))
        .flatten()
}
