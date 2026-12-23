//! Following symbols through renames and moves.

use crate::KeyIx;
use std::collections::HashMap;

/// "At `rank`, the thing called `from` became `to`."
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move {
    pub rank: u32,
    pub from: KeyIx,
    pub to: KeyIx,
}

/// Maps historical names to the name the same symbol has now.
#[derive(Clone, Debug, Default)]
pub struct Lineage {
    // Per source key, sorted by rank.
    moves: HashMap<KeyIx, Vec<(u32, KeyIx)>>,
}

impl Lineage {
    pub fn new(moves: impl IntoIterator<Item = Move>) -> Self {
        let mut map: HashMap<KeyIx, Vec<(u32, KeyIx)>> = HashMap::new();
        for m in moves {
            if m.from != m.to {
                map.entry(m.from).or_default().push((m.rank, m.to));
            }
        }
        for v in map.values_mut() {
            v.sort_unstable();
        }
        Lineage { moves: map }
    }

    /// Present name of what was called `key` at `rank`.
    ///
    /// Each hop follows the first move strictly *after* the current rank. That makes a
    /// reused name resolve correctly (events before the move follow the old symbol, events
    /// after it stay with the new one), and makes termination immediate: rank only rises.
    pub fn resolve(&self, mut key: KeyIx, mut rank: u32) -> KeyIx {
        while let Some(moves) = self.moves.get(&key) {
            let next = moves.partition_point(|&(r, _)| r <= rank);
            let Some(&(r, to)) = moves.get(next) else { break };
            (rank, key) = (r, to);
        }
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lineage(moves: &[(u32, u32, u32)]) -> Lineage {
        Lineage::new(moves.iter().map(|&(rank, from, to)| Move { rank, from, to }))
    }

    #[test]
    fn follows_chains() {
        let l = lineage(&[(5, 1, 2), (9, 2, 3)]);
        assert_eq!(l.resolve(1, 0), 3);
        assert_eq!(l.resolve(2, 6), 3);
        assert_eq!(l.resolve(3, 0), 3);
    }

    #[test]
    fn reused_name_splits_by_time() {
        let l = lineage(&[(5, 1, 2)]);
        assert_eq!(l.resolve(1, 4), 2, "history before the move goes with the symbol");
        assert_eq!(l.resolve(1, 5), 1, "a new symbol under the old name keeps its own");
    }

    #[test]
    fn a_reverted_rename_comes_home() {
        let l = lineage(&[(5, 1, 2), (6, 2, 1)]);
        assert_eq!(l.resolve(1, 0), 1);
        assert_eq!(l.resolve(2, 5), 1);
    }
}
