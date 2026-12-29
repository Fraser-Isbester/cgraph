//! Oracle tests: the core against naive restatements of its own definitions.

use cgraph_core::dag::{Ancestry, Dag, DagError};
use cgraph_core::graph::{Adjacency, Direction, EdgeKind, EdgeSet, Provenance};
use cgraph_core::heat::{self, ONE};
use cgraph_core::layers;
use cgraph_core::lineage::{Lineage, Move};
use cgraph_core::partition::{Class, Head, partition};
use cgraph_core::revert::{Transition, detect};
use cgraph_core::{coupling, flow};
use proptest::prelude::*;
use std::collections::BTreeSet;

/// Every DAG on `n` nodes whose edges point from higher to lower index.
fn all_dags(n: u32) -> impl Iterator<Item = Vec<Vec<u32>>> {
    let slots: Vec<(u32, u32)> = (0..n).flat_map(|c| (0..c).map(move |p| (c, p))).collect();
    (0..1u32 << slots.len()).map(move |mask| {
        let mut parents = vec![Vec::new(); n as usize];
        for (bit, &(c, p)) in slots.iter().enumerate() {
            if mask >> bit & 1 == 1 {
                parents[c as usize].push(p);
            }
        }
        parents
    })
}

fn naive_reach(parents: &[Vec<u32>], from: u32) -> BTreeSet<u32> {
    let mut out = BTreeSet::from([from]);
    for &p in &parents[from as usize] {
        out.extend(naive_reach(parents, p));
    }
    out
}

/// Every pair in every 5-commit history, measured against every chain and against none.
#[test]
fn ancestry_is_reachability_on_every_small_history() {
    const N: u32 = 5;
    for parents in all_dags(N) {
        let dag = Dag::new(parents.clone(), &[0; N as usize]).unwrap();
        let reach: Vec<_> = (0..N).map(|c| naive_reach(&parents, c)).collect();
        for main in (0..N).map(Some).chain([None]) {
            let ancestry = Ancestry::new(&dag, main);
            for c in 0..N {
                for a in 0..N {
                    let expect = reach[c as usize].contains(&a);
                    assert_eq!(ancestry.has_seen(c, a), expect, "{parents:?} {main:?} {c} {a}");
                }
            }
        }
    }
}

/// The longest run of commits with `c`'s patch, each an ancestor of the next, before `c`.
fn naive_times(parents: &[Vec<u32>], patches: &[Option<u128>], c: u32) -> u32 {
    naive_reach(parents, c)
        .into_iter()
        .filter(|&a| a != c && patches[a as usize] == patches[c as usize])
        .map(|a| naive_times(parents, patches, a) + 1)
        .max()
        .unwrap_or(0)
}

/// Exhaustive over every 5-commit history, trunk position, second head, and an assignment
/// of patches that includes collisions.
#[test]
fn partition_matches_its_definition_on_every_small_history() {
    const N: u32 = 5;
    let patches: Vec<Option<u128>> = vec![Some(1), Some(2), Some(1), Some(3), Some(2)];
    let mut checked = 0;
    for parents in all_dags(N) {
        let dag = Dag::new(parents.clone(), &[0; N as usize]).unwrap();
        for trunk in 0..N {
            for tip in 0..N {
                let heads = [Head { tip, squash_patch: None }];
                let got = partition(
                    &dag,
                    &Ancestry::new(&dag, Some(trunk)),
                    Some(trunk),
                    &heads,
                    &patches,
                );
                let on_trunk = naive_reach(&parents, trunk);
                let on_branch = naive_reach(&parents, tip);
                let times: Vec<u32> = (0..N).map(|c| naive_times(&parents, &patches, c)).collect();
                let twins = |a: u32, b: u32| {
                    let (a, b) = (a as usize, b as usize);
                    patches[a] == patches[b] && times[a] == times[b]
                };
                for c in 0..N {
                    let same_on_trunk = on_trunk.iter().any(|&t| twins(t, c));
                    let ok = match got.class(c) {
                        Class::Trunk => on_trunk.contains(&c),
                        Class::Unreachable => !on_trunk.contains(&c) && !on_branch.contains(&c),
                        Class::Landed { as_commit } => {
                            !on_trunk.contains(&c)
                                && on_branch.contains(&c)
                                && on_trunk.contains(&as_commit)
                                && twins(as_commit, c)
                                && !naive_reach(&parents, c).contains(&as_commit)
                        }
                        Class::Duplicate { of } => {
                            !on_trunk.contains(&c)
                                && !same_on_trunk
                                && got.class(of) == Class::Dev
                                && twins(of, c)
                                && !naive_reach(&parents, c).contains(&of)
                        }
                        Class::Dev => {
                            !on_trunk.contains(&c) && on_branch.contains(&c) && !same_on_trunk
                        }
                    };
                    assert!(
                        ok,
                        "{parents:?} trunk={trunk} tip={tip} commit={c} {:?}",
                        got.class(c)
                    );
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 1024 * 25 * 5);
}

/// Every second of the default half-life's whole support, not a sample. The solver cannot
/// get through this division; brute force does it in about a second.
#[test]
fn decay_never_increases_across_its_entire_range() {
    const FORTNIGHT: u32 = 14 * 86_400;
    let mut previous = ONE;
    for age in 0..=33 * i64::from(FORTNIGHT) + 1 {
        let now = heat::decay(age, FORTNIGHT);
        assert!(now <= previous, "rose at {age}s");
        previous = now;
    }
    assert_eq!(previous, 0);
}

#[test]
fn squashed_branch_counts_once() {
    // 0 --- 3 (squash of 1,2)   trunk
    //  \--- 1 --- 2 --- 4       branch, 4 stacked on top after the squash
    let dag = Dag::new(vec![vec![], vec![0], vec![1], vec![0], vec![2]], &[0, 1, 2, 3, 4]).unwrap();
    let patches = [Some(1), Some(2), Some(3), Some(99), Some(5)];
    let heads = [Head { tip: 2, squash_patch: Some(99) }, Head { tip: 4, squash_patch: Some(7) }];
    let p = partition(&dag, &Ancestry::new(&dag, Some(3)), Some(3), &heads, &patches);
    assert_eq!(p.squashed_as, vec![Some(3), None]);
    assert_eq!(p.class(1), Class::Landed { as_commit: 3 });
    assert_eq!(p.class(2), Class::Landed { as_commit: 3 });
    assert_eq!(p.class(4), Class::Dev, "work stacked on a landed branch is still in flight");

    let a = flow::arrivals(&dag, Some(3), &p, &[0, 10, 20, 30, 40], &[0, 11, 21, 100, 41]);
    assert_eq!(a[1].how, flow::How::Content);
    assert_eq!((a[1].commits, a[1].cycle_time), (2, Some(90)));
}

#[test]
fn merges_attribute_only_what_they_bring() {
    // 0 - 1 - 4 - 6   trunk; 2 merges at 4, 5 (which had merged trunk back) at 6
    let parents = vec![vec![], vec![0], vec![0], vec![2, 1], vec![1, 2], vec![3], vec![4, 5]];
    let dag = Dag::new(parents, &[0, 1, 2, 3, 4, 5, 6]).unwrap();
    let p = partition(&dag, &Ancestry::new(&dag, Some(6)), Some(6), &[], &[None; 7]);
    let t = [0, 10, 20, 30, 40, 50, 60];
    let merges: Vec<_> = flow::arrivals(&dag, Some(6), &p, &t, &t)
        .into_iter()
        .filter(|a| a.how == flow::How::Merge)
        .map(|a| (a.commit, a.commits, a.cycle_time))
        .collect();
    assert_eq!(merges, vec![(4, 1, Some(20)), (6, 2, Some(30))]);
}

#[test]
fn malformed_graphs_are_rejected() {
    let missing = Dag::new(vec![vec![3]], &[0]).unwrap_err();
    assert_eq!(missing, DagError::UnknownParent { commit: 0, parent: 3 });
    assert_eq!(Dag::new(vec![vec![1], vec![0]], &[0, 0]).unwrap_err(), DagError::Cycle);
}

fn arb_dag() -> impl Strategy<Value = (Vec<Vec<u32>>, Vec<i64>)> {
    (1usize..40).prop_flat_map(|n| {
        let parents = (0..n)
            .map(|c| prop::collection::btree_set(0..c.max(1) as u32, 0..3.min(c + 1)))
            .collect::<Vec<_>>()
            .prop_map(|v| {
                v.into_iter()
                    .enumerate()
                    .map(|(c, ps)| ps.into_iter().filter(|&p| (p as usize) < c).collect())
                    .collect()
            });
        (parents, prop::collection::vec(-100i64..100, n))
    })
}

proptest! {
    #[test]
    fn order_respects_ancestry_despite_bad_clocks((parents, times) in arb_dag()) {
        let dag = Dag::new(parents.clone(), &times).unwrap();
        prop_assert_eq!(dag.order().len(), parents.len());
        for (c, ps) in parents.iter().enumerate() {
            for &p in ps {
                prop_assert!(dag.rank(p) < dag.rank(c as u32));
            }
        }
    }

    #[test]
    fn decay_is_monotone(age in 0i64..1 << 40, step in 0i64..1 << 30, h in 1u32..) {
        prop_assert!(heat::decay(age, h) >= heat::decay(age + step, h));
    }

    #[test]
    fn decay_halves(age in 0i64..1 << 34, h in 1u32..1 << 28) {
        prop_assert_eq!(heat::decay(age + i64::from(h), h), heat::decay(age, h) / 2);
    }

    #[test]
    fn breadth_is_monotone(v in 0..=ONE, n in 1u32..100_000) {
        prop_assert!(heat::breadth(v, n) >= heat::breadth(v, n + 1));
    }

    /// Resolution agrees with replaying the moves one by one.
    #[test]
    fn lineage_matches_replay(
        raw in prop::collection::vec((0u32..5, 0u32..5), 0..12),
        key in 0u32..5,
        at in 0u32..12,
    ) {
        let moves: Vec<Move> = raw
            .iter()
            .enumerate()
            .map(|(i, &(from, to))| Move { rank: i as u32, commit: i as u32, from, to })
            .collect();
        let mut expect = key;
        for m in moves.iter().filter(|m| m.rank > at) {
            if m.from == expect {
                expect = m.to;
            }
        }
        prop_assert_eq!(Lineage::new(moves).resolve(key, |m| m > at), expect);
    }

    /// Undoing a random history backwards, commit by commit, is seen as exactly that.
    #[test]
    fn a_fully_undone_history_is_all_reverts(states in prop::collection::vec((0u32..4, 1u128..1000), 1..15)) {
        let mut now = [None; 4];
        let mut history: Vec<Vec<Transition>> = Vec::new();
        for (i, &(key, v)) in states.iter().enumerate() {
            // Unique digests keep every change set distinct.
            let new = Some(v * 100 + i as u128);
            history.push(vec![Transition { key, old: now[key as usize], new }]);
            now[key as usize] = new;
        }
        let undo: Vec<_> = history.iter().rev().map(|c| vec![c[0].inverse()]).collect();
        let n = history.len();
        history.extend(undo);
        let parents = (0..history.len() as u32).map(|i| i.checked_sub(1).into_iter().collect()).collect();
        let dag = Dag::new(parents, &vec![0; history.len()]).unwrap();
        let got = detect(&dag, &Ancestry::new(&dag, None), &history, |_| true);
        prop_assert_eq!(got.exact.len(), n);
        for u in got.exact {
            prop_assert_eq!((u.by + u.of) as usize, 2 * n - 1);
        }
    }

    #[test]
    fn closure_is_reachability(edges in prop::collection::vec((0u32..12, 0u32..12), 0..40), root in 0u32..12) {
        let mut set = EdgeSet::default();
        for &(s, d) in &edges {
            set.observe(s, d, EdgeKind::Calls, Provenance::Syntax);
        }
        let adj = Adjacency::new(12, &set);
        let down = adj.closure(&[root], Direction::Dependencies, u32::MAX);
        // Bellman-Ford as the oracle.
        let mut dist = [u32::MAX; 12];
        dist[root as usize] = 0;
        for _ in 0..12 {
            for &(s, d) in &edges {
                if dist[s as usize] != u32::MAX {
                    dist[d as usize] = dist[d as usize].min(dist[s as usize] + 1);
                }
            }
        }
        for n in 0..12u32 {
            prop_assert_eq!(down.get(&n).copied().unwrap_or(u32::MAX), dist[n as usize]);
            let up = adj.closure(&[n], Direction::Dependents, u32::MAX);
            prop_assert_eq!(down.contains_key(&n), up.contains_key(&root));
        }
    }

    #[test]
    fn a_picture_hides_no_dependency(
        edges in prop::collection::vec((0u32..9, 0u32..9, 1u32..5), 0..30),
    ) {
        let reach = |edges: &[(u32, u32)]| {
            let mut found: BTreeSet<(u32, u32)> = edges.iter().copied().collect();
            loop {
                let more: BTreeSet<_> = found.iter().flat_map(|&(a, b)| {
                    found.iter().filter(move |e| e.0 == b).map(move |e| (a, e.1))
                }).filter(|e| !found.contains(e)).collect();
                if more.is_empty() {
                    return found;
                }
                found.extend(more);
            }
        };
        let got = layers::arrange(9, &edges);
        let pick = |keep: &dyn Fn(usize) -> bool| -> Vec<(u32, u32)> {
            (0..edges.len()).filter(|i| keep(*i)).map(|i| (edges[i].0, edges[i].1)).collect()
        };
        let down = pick(&|i| !got.against[i]);
        for &(a, b) in &down {
            prop_assert!(got.layer[a as usize] < got.layer[b as usize]);
        }
        prop_assert_eq!(reach(&pick(&|i| !got.against[i] && !got.implied[i])), reach(&down));
        for (i, e) in edges.iter().enumerate().filter(|(i, _)| got.against[*i]) {
            let closes = e.0 == e.1 || reach(&down).contains(&(e.1, e.0));
            prop_assert!(closes, "{i} had no reason to point up");
        }
    }

    #[test]
    fn coupling_counts(sets in prop::collection::vec(prop::collection::btree_set(0u32..6, 0..5), 0..30)) {
        let sets: Vec<Vec<u32>> = sets.into_iter().map(|s| s.into_iter().collect()).collect();
        for p in coupling::pairs(sets.iter().map(Vec::as_slice), 10, 1) {
            let both = sets.iter().filter(|s| s.contains(&p.a) && s.contains(&p.b)).count();
            prop_assert_eq!(p.together as usize, both);
            prop_assert!(p.together <= p.of && p.percent() <= 100);
        }
    }
}

#[test]
fn a_change_made_again_is_not_the_squash_of_its_first_time() {
    // Trunk: 0, P, undone. Branch from 0: P, undone, P again.
    let parents = vec![vec![], vec![0], vec![1], vec![0], vec![3], vec![4]];
    let dag = Dag::new(parents, &[0, 1, 2, 3, 4, 5]).unwrap();
    let ancestry = Ancestry::new(&dag, Some(2));
    let (p, undo) = (Some(1), Some(2));
    let patches = [Some(9), p, undo, p, undo, p];
    let heads = [Head { tip: 5, squash_patch: p }];
    let got = partition(&dag, &ancestry, Some(2), &heads, &patches);
    assert_eq!(got.squashed_as, [None]);
    assert_eq!(got.class(3), Class::Landed { as_commit: 1 });
    assert_eq!(got.class(5), Class::Dev);
}
