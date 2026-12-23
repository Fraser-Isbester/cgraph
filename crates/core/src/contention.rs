//! Unlanded branches working on the same code.

use crate::dag::{CommitSet, Dag};
use crate::{CommitIx, KeyIx};
use std::collections::{BTreeMap, BTreeSet};

/// Work in flight on one branch: which unlanded commits touched which symbols.
#[derive(Clone, Debug, Default)]
pub struct BranchWork {
    pub tip: CommitIx,
    pub touched: BTreeMap<KeyIx, Vec<CommitIx>>,
    /// Commits of other branches that this one carries under another id, such as a
    /// cherry-pick. Sharing a change is not a conflict over it.
    pub copies: Vec<CommitIx>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    pub key: KeyIx,
    /// Indices into the `work` slice, sorted. Always at least two.
    pub branches: Vec<u32>,
}

/// One branch changes `callee` while another changes code that uses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Crossing {
    pub callee: KeyIx,
    pub callee_branch: u32,
    pub caller: KeyIx,
    pub caller_branch: u32,
}

struct Independence {
    reach: Vec<CommitSet>,
}

impl Independence {
    fn new(dag: &Dag, work: &[BranchWork]) -> Self {
        let reach = |w: &BranchWork| {
            let mut set = dag.reachable([w.tip]);
            for &c in &w.copies {
                set.insert(c);
            }
            set
        };
        Independence { reach: work.iter().map(reach).collect() }
    }

    /// Both branches have a touching commit the other does not contain. A branch stacked on
    /// another shares its commits and is not in contention with it over them.
    fn holds(&self, a: usize, a_commits: &[CommitIx], b: usize, b_commits: &[CommitIx]) -> bool {
        a != b
            && a_commits.iter().any(|&c| !self.reach[b].contains(c))
            && b_commits.iter().any(|&c| !self.reach[a].contains(c))
    }
}

/// Symbols changed independently by two or more branches, most contended first.
pub fn overlaps(dag: &Dag, work: &[BranchWork]) -> Vec<Overlap> {
    let independent = Independence::new(dag, work);
    let mut by_key: BTreeMap<KeyIx, Vec<usize>> = BTreeMap::new();
    for (i, w) in work.iter().enumerate() {
        for &key in w.touched.keys() {
            by_key.entry(key).or_default().push(i);
        }
    }
    let mut out = Vec::new();
    for (key, branches) in by_key {
        let mut involved = BTreeSet::new();
        for (n, &a) in branches.iter().enumerate() {
            for &b in &branches[n + 1..] {
                if independent.holds(a, &work[a].touched[&key], b, &work[b].touched[&key]) {
                    involved.insert(a as u32);
                    involved.insert(b as u32);
                }
            }
        }
        if !involved.is_empty() {
            out.push(Overlap { key, branches: involved.into_iter().collect() });
        }
    }
    out.sort_by_key(|o| (std::cmp::Reverse(o.branches.len()), o.key));
    out
}

/// Uses that cross branches. `uses` is `(caller, callee)` pairs from the code graph.
pub fn crossings(
    dag: &Dag,
    work: &[BranchWork],
    uses: impl IntoIterator<Item = (KeyIx, KeyIx)>,
) -> Vec<Crossing> {
    let independent = Independence::new(dag, work);
    let mut out = BTreeSet::new();
    for (caller, callee) in uses {
        if caller == callee {
            continue;
        }
        for (a, wa) in work.iter().enumerate() {
            let Some(callee_commits) = wa.touched.get(&callee) else { continue };
            for (b, wb) in work.iter().enumerate() {
                let Some(caller_commits) = wb.touched.get(&caller) else { continue };
                if independent.holds(a, callee_commits, b, caller_commits) {
                    out.insert(Crossing {
                        callee,
                        callee_branch: a as u32,
                        caller,
                        caller_branch: b as u32,
                    });
                }
            }
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(tip: u32, touched: &[(u32, &[u32])]) -> BranchWork {
        BranchWork {
            tip,
            touched: touched.iter().map(|&(k, c)| (k, c.to_vec())).collect(),
            copies: vec![],
        }
    }

    //      1 --- 2      branch A, then B stacked on A
    //    /
    //   0 --- 3         branch C
    fn dag() -> Dag {
        Dag::new(vec![vec![], vec![0], vec![1], vec![0]], &[0, 1, 2, 3]).unwrap()
    }

    #[test]
    fn stacked_branches_do_not_contend_over_shared_commits() {
        let w = [work(1, &[(7, &[1])]), work(2, &[(7, &[1])])];
        assert!(overlaps(&dag(), &w).is_empty());
    }

    #[test]
    fn parallel_branches_do() {
        let w = [work(1, &[(7, &[1])]), work(2, &[(7, &[1]), (8, &[2])]), work(3, &[(7, &[3])])];
        assert_eq!(overlaps(&dag(), &w), vec![Overlap { key: 7, branches: vec![0, 1, 2] }]);
    }

    #[test]
    fn a_cherry_picked_change_is_shared_not_contended() {
        let copy = BranchWork { copies: vec![1], ..work(3, &[(7, &[1])]) };
        assert!(overlaps(&dag(), &[work(1, &[(7, &[1])]), copy]).is_empty());
    }

    #[test]
    fn caller_and_callee_on_different_branches() {
        let w = [work(1, &[(7, &[1])]), work(3, &[(9, &[3])])];
        let got = crossings(&dag(), &w, [(9, 7), (7, 7)]);
        assert_eq!(
            got,
            vec![Crossing { callee: 7, callee_branch: 0, caller: 9, caller_branch: 1 }]
        );
    }
}
