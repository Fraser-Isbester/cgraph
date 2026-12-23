//! Splitting history into `ci` (trunk) and `dev` (everything else).
//!
//! Only reachability and content decide. Branch names never do: a head is a commit, and
//! its name is carried by callers purely for display.

use crate::dag::{CommitSet, Dag};
use crate::{CommitIx, Digest};
use std::collections::HashMap;

/// Where a commit's work counts. Exactly one applies to every commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Reachable from trunk.
    Trunk,
    /// Reachable only from other branches, and its content is not on trunk.
    Dev,
    /// Reachable only from other branches, but the same change is already on trunk as
    /// `as_commit`: a rebase, a cherry-pick or a squash. Counting it would double it.
    Landed { as_commit: CommitIx },
    /// The same unlanded change as `of`, carried by more than one branch.
    Duplicate { of: CommitIx },
    /// No ref reaches it any more.
    Unreachable,
}

impl Class {
    /// Whether the commit contributes heat at all.
    pub fn counts(self) -> bool {
        matches!(self, Class::Trunk | Class::Dev)
    }
}

/// A branch tip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub tip: CommitIx,
    /// Patch identity of the whole branch relative to its merge base with trunk.
    pub squash_patch: Option<Digest>,
}

#[derive(Clone, Debug)]
pub struct Partition {
    pub classes: Vec<Class>,
    pub trunk: CommitSet,
    /// Per head: the trunk commit that contains the whole branch as a squash.
    pub squashed_as: Vec<Option<CommitIx>>,
}

impl Partition {
    pub fn class(&self, ix: CommitIx) -> Class {
        self.classes[ix as usize]
    }
}

/// Classify every commit.
///
/// `patches[c]` is the patch identity of commit `c`, or `None` when it has no
/// attributable change of its own (merges, empty commits, shallow boundaries).
pub fn partition(
    dag: &Dag,
    trunk: Option<CommitIx>,
    heads: &[Head],
    patches: &[Option<Digest>],
) -> Partition {
    let on_trunk = dag.reachable(trunk);

    // Earliest trunk commit wins when the same patch landed repeatedly.
    let mut landed: HashMap<Digest, CommitIx> = HashMap::new();
    for &c in dag.order() {
        if let (true, Some(patch)) = (on_trunk.contains(c), patches[c as usize]) {
            landed.entry(patch).or_insert(c);
        }
    }

    let squashed_as: Vec<Option<CommitIx>> = heads
        .iter()
        .map(|h| {
            if on_trunk.contains(h.tip) {
                return None;
            }
            h.squash_patch.and_then(|p| landed.get(&p).copied())
        })
        .collect();

    let mut classes = vec![Class::Unreachable; dag.len()];
    for &c in dag.order() {
        if on_trunk.contains(c) {
            classes[c as usize] = Class::Trunk;
        }
    }

    // Commits inside a squashed branch have landed even though no single one of them
    // matches the squash commit.
    let mut seen = on_trunk.clone();
    for (head, target) in heads.iter().zip(&squashed_as) {
        if let Some(as_commit) = *target {
            dag.absorb(&mut seen, [head.tip], |c| {
                classes[c as usize] = Class::Landed { as_commit };
            });
        }
    }

    let reachable = dag.reachable(trunk.into_iter().chain(heads.iter().map(|h| h.tip)));
    let mut first: HashMap<Digest, CommitIx> = HashMap::new();
    for &c in dag.order() {
        if !reachable.contains(c) || classes[c as usize] != Class::Unreachable {
            continue;
        }
        classes[c as usize] = match patches[c as usize] {
            None => Class::Dev,
            Some(p) => match (landed.get(&p), first.get(&p)) {
                (Some(&as_commit), _) => Class::Landed { as_commit },
                (None, Some(&of)) => Class::Duplicate { of },
                (None, None) => {
                    first.insert(p, c);
                    Class::Dev
                }
            },
        };
    }

    Partition { classes, trunk: on_trunk, squashed_as }
}
