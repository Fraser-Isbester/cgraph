//! Exponentially decayed attention, in fixed-point integers.
//!
//! Floating point would make heat depend on platform and on summation order. Heat is
//! instead a sum of Q32 integers, so accumulating events in any order, in any
//! grouping, on any machine, gives the same bits.

/// 1.0 in Q32.
pub const ONE: u64 = 1 << 32;

/// A commit spreads at most this many units of attention over what it touched.
pub const BREADTH_CAP: u64 = 8;

const STEPS: u64 = 64;

/// `2^(-i/64)` in Q32 for `i` in `0..=64`.
const TABLE: [u64; STEPS as usize + 1] = [
    4294967296, 4248701965, 4202935003, 4157661043, 4112874773, 4068570940, 4024744348, 3981389855,
    3938502376, 3896076880, 3854108391, 3812591987, 3771522796, 3730896002, 3690706840, 3650950594,
    3611622603, 3572718252, 3534232978, 3496162267, 3458501653, 3421246719, 3384393094, 3347936457,
    3311872529, 3276197082, 3240905930, 3205994934, 3171459999, 3137297074, 3103502151, 3070071267,
    3037000500, 3004285971, 2971923842, 2939910317, 2908241642, 2876914102, 2845924021, 2815267765,
    2784941738, 2754942382, 2725266179, 2695909648, 2666869345, 2638141863, 2609723834, 2581611923,
    2553802834, 2526293303, 2499080105, 2472160047, 2445529972, 2419186755, 2393127307, 2367348571,
    2341847524, 2316621173, 2291666561, 2266980759, 2242560872, 2218404036, 2194507417, 2170868212,
    2147483648,
];

/// Attention remaining from one unit spent `age` seconds ago: `2^(-age / half_life)`.
///
/// Events from the future (clock skew) count as happening now. A zero half-life is
/// treated as one second rather than dividing by zero.
pub fn decay(age: i64, half_life: u32) -> u64 {
    let half_life = u64::from(half_life.max(1));
    let age = age.max(0) as u64;
    let halvings = age / half_life;
    if halvings > 32 {
        return 0;
    }
    // (age % half_life) < 2^32, so the products below stay under 2^38.
    let scaled = (age % half_life) * STEPS;
    let step = (scaled / half_life) as usize;
    let within = scaled % half_life;
    let (hi, lo) = (TABLE[step], TABLE[step + 1]);
    // hi - lo < 2^26 and within < 2^32: no overflow.
    let value = hi - (hi - lo) * within / half_life;
    value >> halvings
}

/// Scale one event by how widely its commit was spread.
///
/// Focused commits count in full. A commit touching more than [`BREADTH_CAP`] symbols
/// contributes `BREADTH_CAP` units in total, so a codemod cannot make a repository look
/// uniformly busy.
pub fn breadth(value: u64, touched: u32) -> u64 {
    let touched = u64::from(touched);
    if touched <= BREADTH_CAP { value } else { value.min(ONE) * BREADTH_CAP / touched }
}

/// Q32 to `f64`, for display only.
pub fn to_f64(q32: u64) -> f64 {
    q32 as f64 / ONE as f64
}

/// Heat accumulated by one node, split by the side of the partition it came from.
///
/// `dev` is stored as the *delta*, so "development is a superset of trunk" holds by
/// construction: there is no representable value where it fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Heat {
    /// From commits reachable from trunk.
    pub ci: u64,
    /// From commits that only exist on other branches.
    pub delta: u64,
}

impl Heat {
    /// Heat over all branches.
    pub fn dev(self) -> u64 {
        self.ci.saturating_add(self.delta)
    }

    /// Commutative, associative, with `Heat::default()` as identity.
    #[must_use]
    pub fn merge(self, other: Heat) -> Heat {
        Heat { ci: self.ci.saturating_add(other.ci), delta: self.delta.saturating_add(other.delta) }
    }
}

/// Ratio of recent to longer-run attention: 1.0 is steady, above is heating up.
///
/// Under a constant event rate `r`, heat with half-life `h` settles at `r * h / ln 2`, so
/// `4 * heat(h) / heat(4h)` is 1 whatever the rate is.
pub fn momentum(short: u64, long: u64) -> Option<f64> {
    (long > 0).then_some(4.0 * short as f64 / long as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u32 = 86_400;

    #[test]
    fn halves_exactly_at_each_half_life() {
        for k in 0..32 {
            assert_eq!(decay(i64::from(DAY) * k, DAY), ONE >> k);
        }
    }

    #[test]
    fn tracks_the_real_exponential() {
        for hours in 0..24 * 60 {
            let got = to_f64(decay(hours * 3600, 14 * DAY));
            let want = 2f64.powf(-(hours as f64) / (24.0 * 14.0));
            assert!((got - want).abs() < 2e-5, "{hours}h: {got} vs {want}");
        }
    }

    #[test]
    fn degenerate_inputs() {
        assert_eq!(decay(-500, DAY), ONE);
        assert_eq!(decay(i64::MAX, 1), 0);
        assert_eq!(decay(0, 0), ONE);
        assert_eq!(decay(i64::from(u32::MAX), u32::MAX), ONE / 2);
    }

    #[test]
    fn steady_rate_has_unit_momentum() {
        let sum = |h| (0..2000).map(|d| decay(d * 86_400, h)).sum::<u64>();
        let m = momentum(sum(7 * DAY), sum(28 * DAY)).unwrap();
        assert!((m - 1.0).abs() < 0.06, "{m}");
    }
}
