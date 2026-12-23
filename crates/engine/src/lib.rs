//! The part of cgraph that touches git.
//!
//! [`index`] reads a repository into a store, incrementally. [`model`] turns stored facts
//! into the views people ask for. [`verify`] checks that the two agree with a rebuild from
//! nothing.

pub mod diff;
pub mod git;
pub mod index;
pub mod model;
pub mod verify;
pub mod views;
