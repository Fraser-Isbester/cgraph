//! Everything cgraph knows about programming languages.
//!
//! * [`outline`]: one file's symbols, structural hashes and mentions.
//! * [`highlight`]: what to colour how when showing a file.
//! * [`manifest`]: committed manifests, lockfiles and vendor lists.
//! * [`link`]: whole-tree name resolution into a [`cgraph_core::graph::EdgeSet`].
//!
//! All of it is a pure function of bytes already read from git.

pub mod highlight;
pub mod link;
pub mod manifest;
pub mod outline;
mod stdlib;
