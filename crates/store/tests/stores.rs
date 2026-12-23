//! Both stores against one contract. Postgres runs when `CGRAPH_TEST_POSTGRES` names a
//! database that may be wiped.

use cgraph_core::graph::NodeKind;
use cgraph_lang::manifest;
use cgraph_lang::outline::{Detail, Language, outline};
use cgraph_store::{Change, Commit, File, Head, Oid, Publication, Repo, Sqlite, Store};

fn oid(n: u8) -> Oid {
    Oid([n; 20])
}

fn commit(n: u8, parents: &[u8], changes: Vec<Change>) -> Commit {
    Commit {
        oid: oid(n),
        parents: parents.iter().map(|p| oid(*p)).collect(),
        author: "Zoë \"Q\" O'Neil".into(),
        email: "z@example.com".into(),
        author_time: -5,
        commit_time: 1 << 40,
        subject: "多字节 \\ subject".into(),
        patch: n.is_multiple_of(2).then_some(u128::MAX - u128::from(n)),
        boundary: n == 1,
        changes,
    }
}

fn change(path: &str, qual: &str, old: Option<u128>, new: Option<u128>) -> Change {
    Change { path: path.into(), qual: qual.into(), kind: NodeKind::Function, from: None, old, new }
}

fn publication(name: &str, tip: u8, files: Vec<File>, pruned: Vec<Oid>) -> Publication {
    Publication {
        repo: Repo {
            name: name.into(),
            location: "/x".into(),
            extractor: 7,
            trunk_name: "t".into(),
            trunk_pinned: true,
            trunk: Some(oid(tip)),
            boundary: vec![oid(1)],
            heads: vec![
                Head { name: "B".into(), oid: oid(2), squash_patch: Some(1) },
                Head { name: "a".into(), oid: oid(tip), squash_patch: None },
            ],
        },
        changed_files: files,
        removed_files: vec![],
        pruned,
        replaced: vec![],
        staged_as: None,
    }
}

fn file(path: &str, text: &str) -> File {
    File {
        path: path.into(),
        blob: oid(text.len() as u8),
        outline: Language::of_path(path).and_then(|l| outline(l, text.as_bytes(), Detail::Full)),
        manifest: manifest::is_manifest(path)
            .then(|| manifest::parse(path, text.as_bytes()).unwrap()),
    }
}

fn contract(store: &mut dyn Store) {
    assert!(store.repos().unwrap().is_empty());
    assert!(store.load("r").unwrap().is_none());
    let g0 = store.generation().unwrap();

    let mut moved = change("b.py", "g", Some(3), Some(4));
    moved.from = Some(("a.py".into(), "f".into()));
    let history = vec![
        commit(1, &[], vec![change("a.py", "f", None, Some(3))]),
        commit(2, &[1], vec![moved, change("a.py", "", Some(u128::MAX), None)]),
        commit(3, &[1, 2], vec![]),
    ];
    store.append("r", &history).unwrap();
    assert!(store.load("r").unwrap().is_none(), "unpublished work is invisible");
    assert_eq!(store.generation().unwrap(), g0);
    assert_eq!(store.commit_ids("r").unwrap().len(), 3);
    assert!(store.commit_ids("r").unwrap()[&oid(1)]);

    let files = vec![
        file("Z.py", "import os\nclass A(B):\n  def f(self): self.g()\n"),
        file("a.md", "hi"),
        file("go.mod", "module x\nrequire a.b/c v1.0.0\n"),
    ];
    store.publish(&publication("r", 3, files.clone(), vec![])).unwrap();
    assert!(store.generation().unwrap() > g0);
    let s = store.load("r").unwrap().unwrap();
    assert_eq!(s.repo.trunk, Some(oid(3)));
    assert!(s.repo.trunk_pinned);
    assert_eq!(s.repo.heads.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["B", "a"]);
    let mut expected = history.clone();
    expected.iter_mut().for_each(|c| c.changes.sort());
    assert_eq!(s.commits, expected);
    assert_eq!(s.files, files);
    let digest = s.digest();

    assert_eq!(s.repo.boundary, [oid(1)]);

    // Staged commits stay out of sight, but the next run can see that it has them.
    store.append("r", &[commit(4, &[3], vec![change("a.py", "h", None, Some(9))])]).unwrap();
    assert_eq!(store.load("r").unwrap().unwrap().digest(), digest);
    assert_eq!(store.commit_ids("r").unwrap().len(), 4);

    // Facts that readers already see change only when published.
    let mut p = publication("r", 3, vec![], vec![oid(4)]);
    p.replaced.push(commit(2, &[], vec![]));
    store.publish(&p).unwrap();
    let s = store.load("r").unwrap().unwrap();
    assert_eq!(s.commits.len(), 3);
    assert!(s.commits[1].parents.is_empty() && s.commits[1].changes.is_empty());

    // Replace a file, drop another, prune a commit.
    let mut p = publication("r", 2, vec![file("Z.py", "x = 1\n")], vec![oid(3)]);
    p.removed_files.push("a.md".into());
    store.publish(&p).unwrap();
    let s = store.load("r").unwrap().unwrap();
    assert_eq!(s.commits.len(), 2);
    assert_eq!(s.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["Z.py", "go.mod"]);
    assert_eq!(store.file_ids("r").unwrap()["Z.py"], oid(6));
    assert_ne!(s.digest(), digest);

    // A rebuild replaces the whole repository in one step.
    let before = store.load("r").unwrap().unwrap().digest();
    store.append("r:rebuild", &history).unwrap();
    assert_eq!(store.load("r").unwrap().unwrap().digest(), before);
    let mut p = publication("r", 3, files.clone(), vec![]);
    p.staged_as = Some("r:rebuild".into());
    store.publish(&p).unwrap();
    assert_eq!(store.load("r").unwrap().unwrap().digest(), digest);
    assert_eq!(store.repos().unwrap().len(), 1);

    store.append("other", &history).unwrap();
    store.publish(&publication("other", 3, vec![], vec![])).unwrap();
    store.remove("r").unwrap();
    assert_eq!(store.repos().unwrap().len(), 1);
    assert!(store.commit_ids("r").unwrap().is_empty());
    assert_eq!(store.load("other").unwrap().unwrap().commits.len(), 3);
    drop(store.lock().unwrap());
    drop(store.lock().unwrap());
}

#[test]
fn sqlite_in_memory() {
    contract(&mut Sqlite::in_memory().unwrap());
}

#[test]
fn sqlite_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deep/er/index.db");
    contract(&mut Sqlite::open(&path).unwrap());

    let mut reader = Sqlite::open_read_only(&path).unwrap();
    assert_eq!(reader.repos().unwrap().len(), 1);
    assert!(reader.remove("other").is_err(), "the database refuses writes");
}

#[test]
fn sqlite_rejects_what_it_cannot_read() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Sqlite::open_read_only(&dir.path().join("absent.db")).is_err());
    let path = dir.path().join("junk.db");
    std::fs::write(&path, "not a database, but long enough to look at").unwrap();
    assert!(Sqlite::open_read_only(&path).is_err());
}

#[test]
fn a_reader_sees_whole_publications_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    let mut writer = Sqlite::open(&path).unwrap();
    writer.append("r", &[commit(1, &[], vec![]), commit(2, &[1], vec![])]).unwrap();
    writer.publish(&publication("r", 2, vec![], vec![])).unwrap();
    let mut reader = Sqlite::open_read_only(&path).unwrap();
    let before = reader.load("r").unwrap().unwrap().digest();
    // A crash here would leave exactly this.
    writer.append("r", &[commit(4, &[2], vec![])]).unwrap();
    let mid = reader.load("r").unwrap().unwrap();
    assert_eq!(mid.digest(), before);
    assert_eq!(mid.violations(), Vec::<String>::new());
}

/// A rebuild replaces the repository row, which must never show as an error or a gap.
fn listing_during_rebuilds(writer: &mut impl Store, reader: &mut impl Store) {
    writer.append("r", &[commit(1, &[], vec![])]).unwrap();
    writer.publish(&publication("r", 1, vec![], vec![])).unwrap();
    std::thread::scope(|threads| {
        let rebuilds = threads.spawn(move || {
            for _ in 0..200 {
                writer.append("r:rebuild", &[commit(1, &[], vec![])]).unwrap();
                let mut p = publication("r", 1, vec![], vec![]);
                p.staged_as = Some("r:rebuild".into());
                writer.publish(&p).unwrap();
            }
        });
        while !rebuilds.is_finished() {
            assert_eq!(reader.repos().unwrap().iter().filter(|r| r.name == "r").count(), 1);
        }
    });
}

#[test]
fn a_listing_is_whole_while_a_repository_is_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.db");
    let mut writer = Sqlite::open(&path).unwrap();
    listing_during_rebuilds(&mut writer, &mut Sqlite::open_read_only(&path).unwrap());
}

#[cfg(feature = "postgres")]
#[test]
fn postgres() {
    use cgraph_store::Postgres;
    let Ok(url) = std::env::var("CGRAPH_TEST_POSTGRES") else {
        eprintln!("skipped: CGRAPH_TEST_POSTGRES is not set");
        return;
    };
    let mut store = Postgres::open(&url).unwrap();
    for r in ["r", "other"] {
        store.remove(r).unwrap();
    }
    contract(&mut store);
    let mut reader = Postgres::open_read_only(&url).unwrap();
    assert!(reader.remove("other").is_err(), "the session refuses writes");

    // Same facts, same digest, whichever database holds them.
    let mut lite = Sqlite::in_memory().unwrap();
    for s in [&mut store as &mut dyn Store, &mut lite] {
        s.remove("other").unwrap();
        s.append(
            "r",
            &[commit(1, &[], vec![change("ß.py", "f", None, Some(1))]), commit(2, &[1], vec![])],
        )
        .unwrap();
        s.publish(&publication("r", 2, vec![file("Z.py", "x = 1\n"), file("a.py", "")], vec![]))
            .unwrap();
    }
    let digest = |s: &mut dyn Store| s.load("r").unwrap().unwrap().digest();
    assert_eq!(digest(&mut store), digest(&mut lite));
    store.remove("r").unwrap();
    listing_during_rebuilds(&mut store, &mut reader);
    store.remove("r").unwrap();
}
