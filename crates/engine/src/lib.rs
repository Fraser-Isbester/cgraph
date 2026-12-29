//! The part of cgraph that touches git.
//!
//! [`index`] reads a repository into a store, incrementally. [`model`] turns stored facts
//! into the views people ask for. [`verify`] checks that the two agree with a rebuild from
//! nothing. [`survey`] finds the systems in one or more repositories, straight from git.
//! [`wiring`] follows what runs back to the code in them. [`atlas`] says how they fit together.

pub mod atlas;
pub mod diff;
pub mod git;
pub mod index;
pub mod model;
pub mod survey;
pub mod verify;
pub mod views;
pub mod wiring;
