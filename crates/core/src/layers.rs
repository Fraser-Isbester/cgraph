//! Arranging a small graph of dependencies for reading: users above what they use.

/// What [`arrange`] finds, by node and by edge. Costs grow with the cube of the number of
/// nodes, which is fine for as many as fit on a screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrangement {
    /// 0 for nodes nobody uses. Otherwise one more than the lowest of its users.
    pub layer: Vec<u32>,
    /// The edge closes a cycle with heavier ones, so it is the one that points up.
    pub against: Vec<bool>,
    /// The edge adds nothing to a longer way down that is there too. A picture can leave it out
    /// without hiding who depends on whom.
    pub implied: Vec<bool>,
}

/// Edges are `(user, used, weight)`. All but those `against` point down.
pub fn arrange(nodes: usize, edges: &[(u32, u32, u32)]) -> Arrangement {
    let words = nodes.div_ceil(64);
    let mut reach = vec![0u64; nodes * words];
    let has = |reach: &[u64], a: usize, b: usize| reach[a * words + b / 64] >> (b % 64) & 1 == 1;
    let ends: Vec<(usize, usize)> =
        edges.iter().map(|&(a, b, _)| (a as usize, b as usize)).collect();

    // Most cycles are a strong habit and a few exceptions. Taking the heaviest edges first
    // leaves the exceptions to point the wrong way.
    let mut order: Vec<usize> = (0..edges.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(edges[i].2), edges[i].0, edges[i].1));
    let mut against = vec![false; edges.len()];
    for i in order {
        let (a, b) = ends[i];
        if a == b || has(&reach, b, a) {
            against[i] = true;
        } else if !has(&reach, a, b) {
            let mut gained = reach[b * words..(b + 1) * words].to_vec();
            gained[b / 64] |= 1 << (b % 64);
            for above in 0..nodes {
                if above == a || has(&reach, above, a) {
                    for (w, bits) in gained.iter().enumerate() {
                        reach[above * words + w] |= bits;
                    }
                }
            }
        }
    }
    let down = || ends.iter().zip(&against).filter(|(_, up)| !**up).map(|(e, _)| *e);
    let mut layer = vec![0u32; nodes];
    loop {
        let mut moved = false;
        for (a, b) in down() {
            if layer[b] <= layer[a] {
                layer[b] = layer[a] + 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    let implied = ends
        .iter()
        .zip(&against)
        .map(|(&(a, b), up)| {
            !up && down().any(|(from, via)| from == a && via != b && has(&reach, via, b))
        })
        .collect();
    Arrangement { layer, against, implied }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_come_first() {
        let a = arrange(5, &[(0, 1, 1), (1, 2, 1), (2, 3, 1), (0, 3, 1)]);
        assert_eq!(a.layer, [0, 1, 2, 3, 0]);
        assert_eq!(a.implied, [false, false, false, true]);
    }

    #[test]
    fn the_lighter_side_of_a_cycle_gives_way() {
        let a = arrange(3, &[(0, 1, 2), (1, 0, 90), (1, 2, 5), (2, 2, 9)]);
        assert_eq!(a.layer, [1, 0, 1]);
        assert_eq!(a.against, [true, false, false, true]);
    }

    #[test]
    fn nothing() {
        assert!(arrange(0, &[]).layer.is_empty());
    }
}
