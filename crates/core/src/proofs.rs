//! Bounded model checking of the core, run with `cargo kani -p cgraph-core`.
//!
//! These quantify over *every* input in range, where the property tests sample. They cover
//! the integer arithmetic and the merge algebra. The graph algorithms allocate and hash,
//! which bounded model checking handles badly, so `tests/model.rs` enumerates every DAG up
//! to a small size instead.

use crate::graph::{Evidence, Provenance, join};
use crate::heat::{self, BREADTH_CAP, Heat, ONE};

#[kani::proof]
fn decay_is_bounded_and_total() {
    let (age, half_life): (i64, u32) = (kani::any(), kani::any());
    // Any input at all: no panic, no overflow, never more than what was spent.
    assert!(heat::decay(age, half_life) <= ONE);
}

#[kani::proof]
fn a_commit_never_spends_more_than_the_cap() {
    let (value, touched): (u64, u16) = (kani::any(), kani::any());
    kani::assume(value <= ONE);
    let each = heat::breadth(value, u32::from(touched));
    assert!(each <= value);
    assert!(each * u64::from(touched) <= BREADTH_CAP * ONE);
}

fn any_heat() -> Heat {
    Heat { ci: kani::any(), delta: kani::any() }
}

#[kani::proof]
fn heat_is_a_commutative_monoid() {
    let (a, b, c) = (any_heat(), any_heat(), any_heat());
    assert!(a.merge(b) == b.merge(a));
    assert!(a.merge(b).merge(c) == a.merge(b.merge(c)));
    assert!(a.merge(Heat::default()) == a);
}

#[kani::proof]
fn dev_is_never_colder_than_ci() {
    let h = any_heat();
    assert!(h.dev() >= h.ci);
}

fn any_evidence() -> Evidence {
    let provenance = match kani::any::<u8>() % 5 {
        0 => Provenance::Inferred,
        1 => Provenance::Syntax,
        2 => Provenance::Lockfile,
        3 => Provenance::Vendor,
        _ => Provenance::Index,
    };
    Evidence { provenance, count: kani::any() }
}

/// Adding a provider is order-independent, repeatable, and cannot downgrade an edge.
#[kani::proof]
fn evidence_join_is_a_semilattice() {
    let (a, b, c) = (any_evidence(), any_evidence(), any_evidence());
    assert!(join(a, b) == join(b, a));
    assert!(join(join(a, b), c) == join(a, join(b, c)));
    assert!(join(a, a) == a);
    assert!(join(a, b).provenance >= a.provenance && join(a, b).count >= a.count);
}
