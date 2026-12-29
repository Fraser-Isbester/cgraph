//! Everything cgraph knows about programming languages.
//!
//! * [`outline`]: one file's symbols, structural hashes and mentions.
//! * [`highlight`]: what to colour how when showing a file.
//! * [`manifest`]: committed manifests, lockfiles and vendor lists.
//! * [`classify`]: what each file is for.
//! * [`docs`]: the paths that documents mention.
//! * [`mod@unit`]: packages and programs, the pieces a repository is made of.
//! * [`uses`]: imports and services in more languages, line by line.
//! * [`deploy`]: images, what builds them and what runs them.
//! * [`scip`]: what a compiler's index says about files.
//! * [`link`]: whole-tree name resolution into a [`cgraph_core::graph::EdgeSet`].
//!
//! All of it is a pure function of bytes already read from git.

pub mod classify;
pub mod deploy;
pub mod docs;
pub mod highlight;
pub mod link;
pub mod manifest;
pub mod outline;
pub mod scip;
mod stdlib;
pub mod unit;
pub mod uses;
mod value;
