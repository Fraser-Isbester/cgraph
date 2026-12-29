#![allow(dead_code)]
//! A scratch repository driven directly through libgit2: no `git` binary, no user config,
//! and full control over timestamps.

use cgraph_engine::index::{Options, Report, index};
use cgraph_engine::model::Model;
use cgraph_store::{Sqlite, Store};
use git2::{Oid, Repository, Signature, Time};
use std::collections::BTreeMap;
use std::path::Path;

pub type Files = BTreeMap<String, String>;

pub struct Scratch {
    pub dir: tempfile::TempDir,
    pub repo: Repository,
    clock: std::cell::Cell<i64>,
}

pub const START: i64 = 1_700_000_000;
pub const HOUR: i64 = 3600;

impl Scratch {
    pub fn new() -> Scratch {
        Scratch::named("repo")
    }

    pub fn named(name: &str) -> Scratch {
        let dir = tempfile::tempdir().unwrap();
        let mut o = git2::RepositoryInitOptions::new();
        let repo =
            Repository::init_opts(dir.path().join(name), o.initial_head("trunk").unwrap()).unwrap();
        Scratch { dir, repo, clock: START.into() }
    }

    pub fn path(&self) -> &Path {
        self.repo.workdir().unwrap()
    }

    pub fn files(&self, commit: Oid) -> Files {
        let mut out = Files::new();
        let tree = self.repo.find_commit(commit).unwrap().tree().unwrap();
        tree.walk(git2::TreeWalkMode::PreOrder, |dir, e| {
            if e.kind() == Some(git2::ObjectType::Blob) {
                let blob = self.repo.find_blob(e.id()).unwrap();
                let text = String::from_utf8(blob.content().to_vec()).unwrap();
                out.insert(format!("{dir}{}", e.name().unwrap()), text);
            }
            git2::TreeWalkResult::Ok
        })
        .unwrap();
        out
    }

    pub fn commit(&self, parents: &[Oid], files: &Files, message: &str) -> Oid {
        self.clock.set(self.clock.get() + HOUR);
        self.commit_at(parents, files, message, self.clock.get())
    }

    pub fn commit_at(&self, parents: &[Oid], files: &Files, message: &str, time: i64) -> Oid {
        self.write(parents, files, message, "Ada", time)
    }

    /// `after` is in seconds since the first possible commit.
    pub fn commit_as(
        &self,
        parents: &[Oid],
        files: &Files,
        message: &str,
        who: &str,
        after: i64,
    ) -> Oid {
        self.write(parents, files, message, who, START + after)
    }

    fn write(&self, parents: &[Oid], files: &Files, message: &str, who: &str, time: i64) -> Oid {
        let mut index = git2::Index::new().unwrap();
        for (path, text) in files {
            let id = self.repo.blob(text.as_bytes()).unwrap();
            let zero = git2::IndexTime::new(0, 0);
            index
                .add(&git2::IndexEntry {
                    ctime: zero,
                    mtime: zero,
                    dev: 0,
                    ino: 0,
                    mode: 0o100644,
                    uid: 0,
                    gid: 0,
                    file_size: text.len() as u32,
                    id,
                    flags: 0,
                    flags_extended: 0,
                    path: path.clone().into_bytes(),
                })
                .unwrap();
        }
        let tree = self.repo.find_tree(index.write_tree_to(&self.repo).unwrap()).unwrap();
        let who = {
            let address = format!("{}@example.com", who.to_lowercase());
            Signature::new(who, &address, &Time::new(time, 0))
        }
        .unwrap();
        let parents: Vec<_> = parents.iter().map(|p| self.repo.find_commit(*p).unwrap()).collect();
        let parents: Vec<_> = parents.iter().collect();
        self.repo.commit(None, &who, &who, message, &tree, &parents).unwrap()
    }

    pub fn branch(&self, name: &str, at: Oid) {
        self.repo.reference(&format!("refs/heads/{name}"), at, true, "test").unwrap();
    }

    pub fn delete(&self, name: &str) {
        self.repo.find_reference(&format!("refs/heads/{name}")).unwrap().delete().unwrap();
    }

    pub fn index(&self, store: &mut dyn Store) -> Report {
        index(store, self.path(), &Options::default(), &|_, _| {}).unwrap()
    }

    pub fn fresh(&self) -> Sqlite {
        let mut store = Sqlite::in_memory().unwrap();
        self.index(&mut store);
        store
    }

    pub fn model(&self) -> Model {
        Model::load(&mut self.fresh()).unwrap()
    }
}

pub fn files(list: &[(&str, &str)]) -> Files {
    list.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect()
}

pub fn with(base: &Files, path: &str, text: &str) -> Files {
    let mut out = base.clone();
    out.insert(path.into(), text.into());
    out
}
