//! The central promise: however a store was brought up to date, it equals one built from
//! nothing. Random histories, with rewrites and deletions, indexed at random moments.

mod common;

use cgraph_engine::model::Model;
use cgraph_engine::verify::verify;
use cgraph_engine::views::{HotQuery, Lens};
use cgraph_store::{Sqlite, Store};
use common::{Files, Scratch};
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Op {
    /// Change one function on a branch.
    Edit {
        branch: u8,
        file: u8,
        function: u8,
        value: u8,
    },
    /// Drop a function, or add it back.
    Toggle {
        branch: u8,
        file: u8,
        function: u8,
    },
    MoveFile {
        branch: u8,
        file: u8,
    },
    Binary {
        branch: u8,
        value: u8,
    },
    Fork {
        from: u8,
        to: u8,
    },
    Merge {
        from: u8,
        into: u8,
    },
    Squash {
        from: u8,
        into: u8,
    },
    /// Undo the last commit's effect.
    Revert {
        branch: u8,
    },
    /// Force-push a branch back to its parent.
    Rewind {
        branch: u8,
    },
    Delete {
        branch: u8,
    },
    /// Cut history off at trunk's parent, or make it whole again.
    Shallow {
        cut: bool,
    },
    /// Index incrementally at this point.
    Index,
}

fn op() -> impl Strategy<Value = Op> {
    let b = || 0u8..4;
    prop_oneof![
        6 => (b(), 0u8..3, 0u8..3, any::<u8>()).prop_map(|(branch, file, function, value)| Op::Edit { branch, file, function, value }),
        2 => (b(), 0u8..3, 0u8..3).prop_map(|(branch, file, function)| Op::Toggle { branch, file, function }),
        1 => (b(), 0u8..3).prop_map(|(branch, file)| Op::MoveFile { branch, file }),
        1 => (b(), any::<u8>()).prop_map(|(branch, value)| Op::Binary { branch, value }),
        3 => (b(), b()).prop_map(|(from, to)| Op::Fork { from, to }),
        2 => (b(), b()).prop_map(|(from, into)| Op::Merge { from, into }),
        2 => (b(), b()).prop_map(|(from, into)| Op::Squash { from, into }),
        1 => b().prop_map(|branch| Op::Revert { branch }),
        1 => b().prop_map(|branch| Op::Rewind { branch }),
        1 => b().prop_map(|branch| Op::Delete { branch }),
        1 => any::<bool>().prop_map(|cut| Op::Shallow { cut }),
        3 => Just(Op::Index),
    ]
}

const LANGS: [&str; 3] = ["py", "go", "rs"];

fn function(lang: usize, f: u8, value: u8) -> String {
    match lang {
        0 => format!("def f{f}(x):\n    return f{}(x + {value}) * {f}\n", (f + 1) % 3),
        1 => format!("func f{f}(x int) int {{\n\treturn f{}(x + {value}) * {f}\n}}\n", (f + 1) % 3),
        _ => format!("fn f{f}(x: u8) -> u8 {{\n    f{}(x + {value}) * {f}\n}}\n", (f + 1) % 3),
    }
}

/// Which functions a generated file holds is read back from its text, so that edits compose
/// across branches and merges.
fn edit(files: &mut Files, file: u8, f: u8, value: Option<u8>) {
    let lang = file as usize;
    let suffix = format!(".{}", LANGS[lang]);
    let path = files.keys().find(|p| p.ends_with(&suffix)).cloned().unwrap_or(format!("m{suffix}"));
    let old = files.remove(&path).unwrap_or_default();
    let heads = ["def f", "func f", "fn f"];
    let mut have: Vec<(u8, String)> = Vec::new();
    for chunk in old.split(heads[lang]).skip(1) {
        have.push((chunk.as_bytes()[0] - b'0', format!("{}{chunk}", heads[lang])));
    }
    let present = have.iter().any(|h| h.0 == f);
    have.retain(|h| h.0 != f);
    if value.is_some() || !present {
        have.push((f, function(lang, f, value.unwrap_or(0))));
    }
    have.sort();
    let header = if lang == 1 { "package m\n" } else { "" };
    files.insert(path, header.to_string() + &have.into_iter().map(|h| h.1).collect::<String>());
}

struct World {
    s: Scratch,
    tips: [Option<git2::Oid>; 4],
}

impl World {
    fn new() -> World {
        let s = Scratch::new();
        let mut f = Files::new();
        (0..3).for_each(|file| (0..3).for_each(|func| edit(&mut f, file, func, Some(func))));
        let root = s.commit(&[], &f, "init");
        s.branch("trunk", root);
        World { s, tips: [Some(root), None, None, None] }
    }

    fn set(&mut self, b: u8, to: git2::Oid) {
        self.tips[b as usize] = Some(to);
        self.s.branch(if b == 0 { "trunk" } else { ["", "x", "y", "z"][b as usize] }, to);
    }

    fn change(&mut self, b: u8, f: impl FnOnce(&mut Files)) {
        let Some(tip) = self.tips[b as usize] else { return };
        let mut files = self.s.files(tip);
        f(&mut files);
        let c = self.s.commit(&[tip], &files, "change");
        self.set(b, c);
    }

    fn apply(&mut self, op: &Op) {
        match *op {
            Op::Edit { branch, file, function, value } => {
                self.change(branch, |f| edit(f, file, function, Some(value)));
            }
            Op::Toggle { branch, file, function } => {
                self.change(branch, |f| edit(f, file, function, None));
            }
            Op::MoveFile { branch, file } => self.change(branch, |f| {
                let suffix = format!(".{}", LANGS[file as usize]);
                if let Some(p) = f.keys().find(|p| p.ends_with(&suffix)).cloned() {
                    let text = f.remove(&p).unwrap();
                    f.insert(format!("d/{p}").replace("d/d/d/", ""), text);
                }
            }),
            Op::Binary { branch, value } => self.change(branch, |f| {
                f.insert("blob.bin".into(), format!("\0{value}"));
            }),
            Op::Fork { from, to } if to != 0 => {
                if let Some(t) = self.tips[from as usize] {
                    self.set(to, t);
                }
            }
            Op::Merge { from, into } | Op::Squash { from, into } => {
                let (Some(a), Some(b)) = (self.tips[into as usize], self.tips[from as usize])
                else {
                    return;
                };
                if a == b {
                    return;
                }
                // "Theirs" for every file, which is as good a resolution as any.
                let mut files = self.s.files(a);
                files.extend(self.s.files(b));
                let merge = matches!(op, Op::Merge { .. });
                let parents = if merge { vec![a, b] } else { vec![a] };
                let c = self.s.commit(&parents, &files, "join");
                self.set(into, c);
            }
            Op::Revert { branch } => {
                let Some(tip) = self.tips[branch as usize] else { return };
                let parent = self.s.repo.find_commit(tip).unwrap().parent_ids().next();
                if let Some(p) = parent {
                    let c = self.s.commit(&[tip], &self.s.files(p), "undo");
                    self.set(branch, c);
                }
            }
            Op::Rewind { branch } => {
                let Some(tip) = self.tips[branch as usize] else { return };
                let parent = self.s.repo.find_commit(tip).unwrap().parent_ids().next();
                if let Some(p) = parent {
                    self.set(branch, p);
                }
            }
            Op::Delete { branch } if branch != 0 && self.tips[branch as usize].is_some() => {
                self.tips[branch as usize] = None;
                self.s.delete(["", "x", "y", "z"][branch as usize]);
            }
            Op::Shallow { cut } => {
                let file = self.s.repo.path().join("shallow");
                let tip = self.s.repo.find_commit(self.tips[0].unwrap()).unwrap();
                match (cut, tip.parent_ids().next()) {
                    (true, Some(p)) => std::fs::write(file, format!("{p}\n")).unwrap(),
                    _ => drop(std::fs::remove_file(file)),
                }
            }
            _ => {}
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: std::env::var("CGRAPH_FUZZ_CASES").ok().and_then(|n| n.parse().ok()).unwrap_or(64),
        failure_persistence: None,
        ..Default::default()
    })]

    #[test]
    fn incremental_equals_rebuild(ops in prop::collection::vec(op(), 1..40)) {
        let mut w = World::new();
        let mut store = Sqlite::in_memory().unwrap();
        for o in &ops {
            match o {
                Op::Index => { w.s.index(&mut store); }
                _ => w.apply(o),
            }
        }
        w.s.index(&mut store);
        let ours = store.load("repo").unwrap().unwrap();
        prop_assert_eq!(ours.violations(), Vec::<String>::new());
        let theirs = w.s.fresh().load("repo").unwrap().unwrap();
        prop_assert_eq!(&ours.commits, &theirs.commits);
        prop_assert_eq!(&ours.files, &theirs.files);
        prop_assert_eq!(ours.digest(), theirs.digest());

        for check in verify(&mut store, true, &|_, _| {}).unwrap() {
            prop_assert!(check.passed(), "{}: {:?}", check.name, check.problems);
        }
        let again = w.s.index(&mut store);
        prop_assert!(again.unchanged, "indexing twice must be a no-op: {:?}", again);

        // The views must hold up on arbitrary histories too.
        let m = Model::build(vec![ours]).unwrap();
        for lens in [Lens::Ci, Lens::Dev, Lens::Delta, Lens::Risk] {
            for r in m.hot(&HotQuery { lens, limit: 100, everything: true, ..Default::default() }) {
                prop_assert!(r.dev >= r.ci);
                m.detail(m.find(&r.id).unwrap(), 86_400, 10);
            }
        }
        m.contention();
        m.overview(86_400);
        let t = m.timeline();
        let counted: u32 = t.buckets.iter().map(|b| b.ci + b.delta).sum();
        prop_assert_eq!(counted as usize, m.events.len());
        // Every symbol on trunk was born there, and every other was retired.
        let alive = m.graph.nodes.iter().enumerate()
            .filter(|(i, n)| !n.qual.is_empty() && !m.pending.contains(&(*i as u32)))
            .count() as i64;
        let merges = m.repos[0].partition.trunk.len()
            - m.repos[0].commits.iter().filter(|c| c.parents.len() < 2)
                .filter(|c| m.repos[0].partition.trunk.contains(m.repos[0].find(c.oid).unwrap())).count();
        let whole = m.repos[0].commits.iter().all(|c| {
            !c.boundary || !m.repos[0].partition.trunk.contains(m.repos[0].find(c.oid).unwrap())
        });
        // Without a change there is no time to show anything at.
        if let Some(last) = t.buckets.last() && (merges == 0 || !whole) {
            prop_assert_eq!(last.symbols, alive);
        }
        m.map(20);
    }
}
