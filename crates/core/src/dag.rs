//! The commit DAG: deterministic ordering and reachability.

use crate::CommitIx;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// A set of commits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitSet {
    words: Vec<u64>,
}

impl CommitSet {
    pub fn new(len: usize) -> Self {
        CommitSet { words: vec![0; len.div_ceil(64)] }
    }

    pub fn contains(&self, ix: CommitIx) -> bool {
        self.words[ix as usize / 64] >> (ix % 64) & 1 == 1
    }

    /// Returns whether `ix` was newly added.
    pub fn insert(&mut self, ix: CommitIx) -> bool {
        let word = &mut self.words[ix as usize / 64];
        let bit = 1 << (ix % 64);
        let fresh = *word & bit == 0;
        *word |= bit;
        fresh
    }

    pub fn len(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|w| *w == 0)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DagError {
    /// A parent index points outside the commit list.
    UnknownParent { commit: CommitIx, parent: CommitIx },
    /// The parent relation has a cycle, so this is not a commit graph.
    Cycle,
}

impl std::fmt::Display for DagError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DagError::UnknownParent { commit, parent } => {
                write!(f, "commit {commit} names parent {parent}, which is not indexed")
            }
            DagError::Cycle => write!(f, "commit graph contains a cycle"),
        }
    }
}

impl std::error::Error for DagError {}

/// Commit graph with a fixed total order.
#[derive(Clone, Debug, Default)]
pub struct Dag {
    parents: Vec<Vec<CommitIx>>,
    order: Vec<CommitIx>,
    rank: Vec<u32>,
}

impl Dag {
    /// `times` breaks ties between unrelated commits. Ancestry always wins over
    /// timestamps, so a wrong clock can never put a commit before its parent.
    pub fn new(parents: Vec<Vec<CommitIx>>, times: &[i64]) -> Result<Dag, DagError> {
        let n = parents.len();
        assert_eq!(n, times.len(), "one timestamp per commit");
        let mut children: Vec<Vec<CommitIx>> = vec![Vec::new(); n];
        let mut waiting = vec![0u32; n];
        for (c, ps) in parents.iter().enumerate() {
            for &p in ps {
                if p as usize >= n {
                    return Err(DagError::UnknownParent { commit: c as u32, parent: p });
                }
                children[p as usize].push(c as u32);
                waiting[c] += 1;
            }
        }
        let mut ready: BinaryHeap<Reverse<(i64, CommitIx)>> =
            (0..n).filter(|&c| waiting[c] == 0).map(|c| Reverse((times[c], c as u32))).collect();
        let mut order = Vec::with_capacity(n);
        let mut rank = vec![0; n];
        while let Some(Reverse((_, c))) = ready.pop() {
            rank[c as usize] = order.len() as u32;
            order.push(c);
            for &child in &children[c as usize] {
                waiting[child as usize] -= 1;
                if waiting[child as usize] == 0 {
                    ready.push(Reverse((times[child as usize], child)));
                }
            }
        }
        if order.len() != n {
            return Err(DagError::Cycle);
        }
        Ok(Dag { parents, order, rank })
    }

    pub fn len(&self) -> usize {
        self.parents.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parents.is_empty()
    }

    pub fn parents(&self, ix: CommitIx) -> &[CommitIx] {
        &self.parents[ix as usize]
    }

    /// Parents before children, then oldest first, then lowest index.
    pub fn order(&self) -> &[CommitIx] {
        &self.order
    }

    /// Position of a commit in [`Dag::order`].
    pub fn rank(&self, ix: CommitIx) -> u32 {
        self.rank[ix as usize]
    }

    /// Everything reachable from `heads`, heads included.
    pub fn reachable(&self, heads: impl IntoIterator<Item = CommitIx>) -> CommitSet {
        let mut seen = CommitSet::new(self.len());
        self.absorb(&mut seen, heads, |_| {});
        seen
    }

    /// Add everything reachable from `heads` to `seen`, visiting only what is new.
    /// `seen` must already be closed under parents.
    pub fn absorb(
        &self,
        seen: &mut CommitSet,
        heads: impl IntoIterator<Item = CommitIx>,
        mut visit: impl FnMut(CommitIx),
    ) {
        let mut stack: Vec<CommitIx> = heads.into_iter().collect();
        while let Some(c) = stack.pop() {
            if seen.insert(c) {
                visit(c);
                stack.extend_from_slice(self.parents(c));
            }
        }
    }

    /// The first-parent chain ending at `head`, oldest first.
    pub fn first_parents(&self, head: CommitIx) -> Vec<CommitIx> {
        let mut chain = vec![head];
        let mut at = head;
        while let Some(&p) = self.parents(at).first() {
            chain.push(p);
            at = p;
        }
        chain.reverse();
        chain
    }
}

/// Answers "had this commit seen that one?" for many pairs.
///
/// Nearly every question is settled by two numbers per commit, measured against one
/// first-parent chain. The rest are about commits that share a side branch, and those get a
/// descendant set each, kept for the next question.
pub struct Ancestry<'a> {
    dag: &'a Dag,
    /// Position on the chain, or `NEVER`.
    position: Vec<u32>,
    /// First position from which the commit can be reached, or `NEVER`.
    landed: Vec<u32>,
    /// How many commits of the chain the commit can reach, itself included.
    seen: Vec<u32>,
    descendants: RefCell<HashMap<CommitIx, CommitSet>>,
}

const NEVER: u32 = u32::MAX;

impl<'a> Ancestry<'a> {
    /// `main` is the tip of the chain to measure against, usually trunk. It affects speed
    /// only, never an answer.
    pub fn new(dag: &'a Dag, main: Option<CommitIx>) -> Self {
        let mut position = vec![NEVER; dag.len()];
        let mut landed = vec![NEVER; dag.len()];
        let mut reached = CommitSet::new(dag.len());
        for (i, c) in main.map(|m| dag.first_parents(m)).into_iter().flatten().enumerate() {
            position[c as usize] = i as u32;
            dag.absorb(&mut reached, [c], |x| landed[x as usize] = i as u32);
        }
        let mut seen = vec![0; dag.len()];
        for &c in dag.order() {
            let own = match position[c as usize] {
                NEVER => 0,
                p => p + 1,
            };
            let inherited = dag.parents(c).iter().map(|&p| seen[p as usize]).max();
            seen[c as usize] = own.max(inherited.unwrap_or(0));
        }
        Ancestry { dag, position, landed, seen, descendants: RefCell::default() }
    }

    /// Whether `c` can reach `a`. Every commit reaches itself.
    pub fn has_seen(&self, c: CommitIx, a: CommitIx) -> bool {
        if a == c || self.landed[a as usize] < self.seen[c as usize] {
            return true;
        }
        let on_chain = |x: CommitIx| self.position[x as usize] != NEVER;
        if on_chain(a) || on_chain(c) || self.dag.rank(a) > self.dag.rank(c) {
            return false;
        }
        self.descendants
            .borrow_mut()
            .entry(a)
            .or_insert_with(|| {
                let mut set = CommitSet::new(self.dag.len());
                set.insert(a);
                for &x in &self.dag.order()[self.dag.rank(a) as usize + 1..] {
                    // A path over the chain was already found above.
                    if !on_chain(x) && self.dag.parents(x).iter().any(|&p| set.contains(p)) {
                        set.insert(x);
                    }
                }
                set
            })
            .contains(c)
    }
}
