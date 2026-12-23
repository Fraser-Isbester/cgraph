//! Splitting history into `ci` (trunk) and `dev` (everything else).
//!
//! Only reachability and content decide. Branch names never do: a head is a commit, and
//! its name is carried by callers purely for display.

use crate::dag::{Ancestry, CommitSet, Dag};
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
///
/// Nothing is ever a copy of its own ancestor. A line of history that makes a change, reverts
/// it and makes it again did the work twice, so twins are matched by patch *and* by how often
/// their own history had made that change before: a first time with a first, a second with a
/// second.
pub fn partition(
    dag: &Dag,
    ancestry: &Ancestry,
    trunk: Option<CommitIx>,
    heads: &[Head],
    patches: &[Option<Digest>],
) -> Partition {
    let on_trunk = dag.reachable(trunk);

    let times = repetitions(dag, ancestry, patches);
    let mut made: HashMap<Digest, Vec<CommitIx>> = HashMap::new();
    let mut landed: HashMap<(Digest, u32), CommitIx> = HashMap::new();
    for &c in dag.order() {
        let Some(patch) = patches[c as usize] else { continue };
        made.entry(patch).or_default().push(c);
        if on_trunk.contains(c) {
            landed.entry((patch, times[c as usize])).or_insert(c);
        }
    }

    let squashed_as: Vec<Option<CommitIx>> = heads
        .iter()
        .map(|h| {
            if on_trunk.contains(h.tip) {
                return None;
            }
            let made = made.get(&h.squash_patch?)?;
            // A branch that made this change, reverted it and made it again is not what a
            // first time on trunk took in.
            let own = made
                .iter()
                .filter(|&&c| !on_trunk.contains(c) && (c == h.tip || ancestry.has_seen(h.tip, c)))
                .map(|&c| times[c as usize])
                .max()
                .unwrap_or(0);
            // The earliest one that the branch was not built on.
            made.iter().copied().find(|&t| {
                on_trunk.contains(t) && times[t as usize] >= own && !ancestry.has_seen(h.tip, t)
            })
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
    let mut first: HashMap<(Digest, u32), CommitIx> = HashMap::new();
    for &c in dag.order() {
        if !reachable.contains(c) || classes[c as usize] != Class::Unreachable {
            continue;
        }
        classes[c as usize] = match patches[c as usize].map(|p| (p, times[c as usize])) {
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

/// Per commit: how many commits with the same patch lie one after another in its history.
fn repetitions(dag: &Dag, ancestry: &Ancestry, patches: &[Option<Digest>]) -> Vec<u32> {
    let mut times = vec![0; patches.len()];
    let mut earlier: HashMap<Digest, (u32, Vec<CommitIx>)> = HashMap::new();
    for &c in dag.order() {
        let Some(patch) = patches[c as usize] else { continue };
        let (most, made) = earlier.entry(patch).or_default();
        let mut own = 0;
        // Latest first: along one line of history the first hit is already the answer.
        for &a in made.iter().rev() {
            if own == *most {
                break;
            }
            if times[a as usize] >= own && ancestry.has_seen(c, a) {
                own = times[a as usize] + 1;
            }
        }
        times[c as usize] = own;
        *most = (*most).max(own + 1);
        made.push(c);
    }
    times
}
