//! Everything cgraph knows about programming languages.
//!
//! * [`outline`]: one file's symbols, structural hashes and mentions.
//! * [`highlight`]: what to colour how when showing a file.
//! * [`manifest`]: committed manifests, lockfiles and vendor lists.
//! * [`classify`]: what each file is for.
//! * [`unit`]: packages and programs, the pieces a repository is made of.
//! * [`link`]: whole-tree name resolution into a [`cgraph_core::graph::EdgeSet`].
//!
//! All of it is a pure function of bytes already read from git.

pub mod classify;
pub mod highlight;
pub mod link;
pub mod manifest;
pub mod outline;
mod stdlib;
pub mod unit;
