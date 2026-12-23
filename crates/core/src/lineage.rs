//! Following symbols through renames and moves.

use crate::{CommitIx, KeyIx};
use std::collections::HashMap;

/// "In `commit`, the thing called `from` became `to`."
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move {
    /// Position of the commit in history order.
    pub rank: u32,
    pub commit: CommitIx,
    pub from: KeyIx,
    pub to: KeyIx,
}

/// Maps historical names to the name the same symbol has now.
#[derive(Clone, Debug, Default)]
pub struct Lineage {
    // Per source key, sorted by rank.
    moves: HashMap<KeyIx, Vec<(u32, CommitIx, KeyIx)>>,
}

impl Lineage {
    pub fn new(moves: impl IntoIterator<Item = Move>) -> Self {
        let mut map: HashMap<KeyIx, Vec<(u32, CommitIx, KeyIx)>> = HashMap::new();
        for m in moves {
            if m.from != m.to {
                map.entry(m.from).or_default().push((m.rank, m.commit, m.to));
            }
        }
        for v in map.values_mut() {
            v.sort_unstable();
        }
        Lineage { moves: map }
    }

    /// Present name of what some commit called `key`.
    ///
    /// `applies` says whether a move happened to that commit's version of the code. For a
    /// commit that has landed this is every move it had *not seen*: later ones, and also
    /// earlier ones made while it was still on a branch. Moves it had seen are already
    /// part of what it calls things, which is what keeps a reused name apart from its
    /// former owner. Hops go forward in history order, so this always ends.
    pub fn resolve(&self, mut key: KeyIx, applies: impl Fn(CommitIx) -> bool) -> KeyIx {
        let mut from = 0;
        while let Some(moves) = self.moves.get(&key) {
            let next = moves.partition_point(|&(rank, _, _)| rank < from);
            let Some(&(rank, _, to)) = moves[next..].iter().find(|m| applies(m.1)) else { break };
            (from, key) = (rank + 1, to);
        }
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Commits are numbered in history order here, on one line.
    fn lineage(moves: &[(u32, u32, u32)]) -> Lineage {
        let one = |&(at, from, to): &_| Move { rank: at, commit: at, from, to };
        Lineage::new(moves.iter().map(one))
    }

    #[test]
    fn follows_chains() {
        let l = lineage(&[(5, 1, 2), (9, 2, 3)]);
        assert_eq!(l.resolve(1, |m| m > 0), 3);
        assert_eq!(l.resolve(2, |m| m > 6), 3);
        assert_eq!(l.resolve(3, |m| m > 0), 3);
    }

    #[test]
    fn reused_name_splits_by_time() {
        let l = lineage(&[(5, 1, 2)]);
        assert_eq!(l.resolve(1, |m| m > 4), 2, "history before the move goes with the symbol");
        assert_eq!(l.resolve(1, |m| m > 5), 1, "a new symbol under the old name keeps its own");
    }

    #[test]
    fn a_reverted_rename_comes_home() {
        let l = lineage(&[(5, 1, 2), (6, 2, 1)]);
        assert_eq!(l.resolve(1, |m| m > 0), 1);
        assert_eq!(l.resolve(2, |m| m > 5), 1);
    }

    #[test]
    fn a_move_made_elsewhere_applies_however_early() {
        let l = lineage(&[(5, 1, 2)]);
        // Commit 8 branched off before 5 and never saw it.
        assert_eq!(l.resolve(1, |_| true), 2);
    }
}
