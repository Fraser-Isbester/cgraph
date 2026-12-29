//! The pure core of cgraph.
//!
//! Nothing here performs I/O, reads a clock, parses source or knows about git,
//! storage or HTTP. Every function is a deterministic function of its arguments.
//! That is what keeps the Kani harnesses (`src/proofs.rs`) and the property tests
//! (`tests/model.rs`) meaningful: they check the code that ships.
//!
//! Commits and symbols are addressed by dense indices. Callers must assign commit
//! indices in object-id order, which makes index comparison a stable tie-break that
//! does not depend on the order in which commits were discovered.

pub mod contention;
pub mod coupling;
pub mod dag;
pub mod flow;
pub mod graph;
pub mod heat;
pub mod layers;
pub mod lineage;
pub mod partition;
pub mod revert;

#[cfg(kani)]
mod proofs;

/// Dense commit index.
pub type CommitIx = u32;
/// Dense symbol-key index.
pub type KeyIx = u32;
/// 128-bit content identity (truncated BLAKE3 in practice; opaque here).
pub type Digest = u128;
