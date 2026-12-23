//! Reverts detected from content, never from commit messages.

use crate::dag::Dag;
use crate::{CommitIx, Digest, KeyIx};
use std::collections::{HashMap, HashSet};

/// One symbol going from one structural state to another. `None` means "absent".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Transition {
    pub key: KeyIx,
    pub old: Option<Digest>,
    pub new: Option<Digest>,
}

impl Transition {
    #[must_use]
    pub fn inverse(self) -> Transition {
        Transition { key: self.key, old: self.new, new: self.old }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoKind {
    /// Exactly undoes an earlier commit.
    Revert,
    /// Exactly undoes a revert, putting the original change back.
    Reapply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Undo {
    pub by: CommitIx,
    pub of: CommitIx,
    pub kind: UndoKind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reverts {
    /// Whole-commit undos, in history order.
    pub exact: Vec<Undo>,
    /// Commits that put at least one symbol back into an earlier state without being an
    /// exact undo, with the symbols concerned.
    pub partial: Vec<(CommitIx, Vec<KeyIx>)>,
}

/// Scan `commits` (any subset of the DAG, usually trunk) for undone work.
///
/// `transitions[c]` lists what commit `c` changed.
pub fn detect(
    dag: &Dag,
    transitions: &[Vec<Transition>],
    include: impl Fn(CommitIx) -> bool,
) -> Reverts {
    let mut out = Reverts::default();
    // Change set -> commits that made it and have not been undone, latest last.
    let mut open: HashMap<Vec<Transition>, Vec<CommitIx>> = HashMap::new();
    let mut was_revert: HashSet<CommitIx> = HashSet::new();
    let mut past: HashMap<KeyIx, HashSet<Digest>> = HashMap::new();

    for &c in dag.order() {
        let changes = &transitions[c as usize];
        if changes.is_empty() || !include(c) {
            continue;
        }
        let mut forward = changes.clone();
        forward.sort_unstable();
        let mut inverse: Vec<Transition> = changes.iter().map(|t| t.inverse()).collect();
        inverse.sort_unstable();

        let undone = open.get_mut(&inverse).and_then(Vec::pop);
        if let Some(of) = undone {
            let kind = if was_revert.contains(&of) { UndoKind::Reapply } else { UndoKind::Revert };
            if kind == UndoKind::Revert {
                was_revert.insert(c);
            }
            out.exact.push(Undo { by: c, of, kind });
        } else {
            let mut restored: Vec<KeyIx> = forward
                .iter()
                .filter(|t| t.new.is_some_and(|n| past.get(&t.key).is_some_and(|p| p.contains(&n))))
                .map(|t| t.key)
                .collect();
            restored.dedup();
            if !restored.is_empty() {
                out.partial.push((c, restored));
            }
        }
        for t in &forward {
            if let Some(old) = t.old {
                past.entry(t.key).or_default().insert(old);
            }
        }
        open.entry(forward).or_default().push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(n: u32) -> Dag {
        let parents = (0..n).map(|i| if i == 0 { vec![] } else { vec![i - 1] }).collect();
        Dag::new(parents, &vec![0; n as usize]).unwrap()
    }

    fn t(key: u32, old: u128, new: u128) -> Transition {
        let opt = |v| (v != 0).then_some(v);
        Transition { key, old: opt(old), new: opt(new) }
    }

    #[test]
    fn revert_then_reapply() {
        let history =
            [vec![t(1, 0, 10)], vec![t(1, 10, 11)], vec![t(1, 11, 10)], vec![t(1, 10, 11)]];
        let r = detect(&line(4), &history, |_| true);
        assert_eq!(
            r.exact,
            vec![
                Undo { by: 2, of: 1, kind: UndoKind::Revert },
                Undo { by: 3, of: 2, kind: UndoKind::Reapply },
            ]
        );
        assert!(r.partial.is_empty());
    }

    #[test]
    fn partial_restoration_is_not_called_a_revert() {
        let history =
            [vec![t(1, 0, 10), t(2, 0, 20)], vec![t(1, 10, 11), t(2, 20, 21)], vec![t(1, 11, 10)]];
        let r = detect(&line(3), &history, |_| true);
        assert!(r.exact.is_empty());
        assert_eq!(r.partial, vec![(2, vec![1])]);
    }

    #[test]
    fn intervening_edit_blocks_an_exact_match() {
        let history = [vec![t(1, 1, 2)], vec![t(1, 2, 3)], vec![t(1, 3, 1)]];
        let r = detect(&line(3), &history, |_| true);
        assert!(r.exact.is_empty());
        assert_eq!(r.partial, vec![(2, vec![1])]);
    }
}
