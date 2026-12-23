//! Things that change together.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair {
    pub a: u32,
    pub b: u32,
    /// Commits that touched both.
    pub together: u32,
    /// Commits that touched the less frequently changed of the two.
    pub of: u32,
}

impl Pair {
    /// Share of the rarer item's changes that also touched the other, in percent.
    pub fn percent(&self) -> u32 {
        self.together * 100 / self.of.max(1)
    }
}

/// Count co-changes. `sets` holds the sorted, distinct items of each commit.
///
/// Commits touching more than `max_items` are skipped: they say nothing specific about
/// any pair and would cost quadratic work.
pub fn pairs<'a>(
    sets: impl IntoIterator<Item = &'a [u32]>,
    max_items: usize,
    min_together: u32,
) -> Vec<Pair> {
    let mut single: BTreeMap<u32, u32> = BTreeMap::new();
    let mut both: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    for set in sets {
        if set.len() > max_items {
            continue;
        }
        for (i, &a) in set.iter().enumerate() {
            *single.entry(a).or_default() += 1;
            for &b in &set[i + 1..] {
                *both.entry((a, b)).or_default() += 1;
            }
        }
    }
    let mut out: Vec<Pair> = both
        .into_iter()
        .filter(|&(_, n)| n >= min_together.max(1))
        .map(|((a, b), together)| Pair { a, b, together, of: single[&a].min(single[&b]) })
        .collect();
    out.sort_by_key(|p| std::cmp::Reverse((p.percent() * p.together, p.together)));
    out
}
