//! How work reaches trunk, from ancestry and content alone.

use crate::CommitIx;
use crate::dag::{CommitSet, Dag};
use crate::partition::{Class, Partition};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// A merge commit: ancestry shows exactly what it brought in.
    Merge,
    /// A squash, rebase or cherry-pick whose source commits are still reachable, matched
    /// by content.
    Content,
    /// A plain commit on trunk. Its source, if any, left no trace in git.
    Direct,
}

/// One arrival on trunk's first-parent chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub commit: CommitIx,
    pub how: How,
    /// Commits it brought in (1 for direct).
    pub commits: u32,
    /// Seconds from the first authored commit to arrival. `None` when git does not hold
    /// the evidence, which is reported rather than guessed.
    pub cycle_time: Option<i64>,
}

pub fn arrivals(
    dag: &Dag,
    trunk: Option<CommitIx>,
    partition: &Partition,
    author_times: &[i64],
    commit_times: &[i64],
) -> Vec<Arrival> {
    let Some(trunk) = trunk else { return Vec::new() };

    let mut sources: BTreeMap<CommitIx, (i64, u32)> = BTreeMap::new();
    for (c, class) in partition.classes.iter().enumerate() {
        // Merge commits inside a squashed branch are not authored work.
        if let Class::Landed { as_commit } = *class
            && dag.parents(c as u32).len() < 2
        {
            let entry = sources.entry(as_commit).or_insert((i64::MAX, 0));
            entry.0 = entry.0.min(author_times[c]);
            entry.1 += 1;
        }
    }

    let mut absorbed = CommitSet::new(dag.len());
    let mut out = Vec::new();
    for c in dag.first_parents(trunk) {
        let (parents, arrived) = (dag.parents(c), commit_times[c as usize]);
        absorbed.insert(c);
        if parents.len() > 1 {
            let (mut first, mut commits) = (i64::MAX, 0);
            dag.absorb(&mut absorbed, parents[1..].iter().copied(), |b| {
                first = first.min(author_times[b as usize]);
                commits += 1;
            });
            if commits > 0 {
                let cycle_time = Some((arrived - first).max(0));
                out.push(Arrival { commit: c, how: How::Merge, commits, cycle_time });
            }
        } else if let Some(&(first, commits)) = sources.get(&c) {
            let cycle_time = Some((arrived - first).max(0));
            out.push(Arrival { commit: c, how: How::Content, commits, cycle_time });
        } else {
            out.push(Arrival { commit: c, how: How::Direct, commits: 1, cycle_time: None });
        }
    }
    out
}

/// Nearest-rank percentile of an unsorted sample.
pub fn percentile(sample: &mut [i64], p: u32) -> Option<i64> {
    if sample.is_empty() {
        return None;
    }
    sample.sort_unstable();
    let rank = (sample.len() * p.min(100) as usize).div_ceil(100).max(1);
    Some(sample[rank - 1])
}
