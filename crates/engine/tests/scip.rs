//! Links taken from a compiler's index.

mod common;

use cgraph_core::graph::{EdgeKind, Provenance};
use cgraph_engine::index::{Options, index};
use cgraph_engine::model::Model;
use cgraph_engine::verify;
use cgraph_store::Sqlite;
use common::{Scratch, files, with};
use std::path::PathBuf;

/// A field of a protobuf message. Everything here is shorter than 128 bytes or needs two.
fn field(number: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![number << 3 | 2];
    match bytes.len() {
        n @ 0..128 => out.push(n as u8),
        n => out.extend([n as u8 | 128, (n >> 7) as u8]),
    }
    out.extend(bytes);
    out
}

/// `(line, start, end, symbol, defines)`, lines and columns from zero.
type Names<'a> = &'a [(u8, u8, u8, &'a str, bool)];

fn scip(documents: &[(&str, Names)]) -> Vec<u8> {
    let mut out = field(1, &field(3, b"file:///elsewhere"));
    for (path, names) in documents {
        let mut document = field(1, path.as_bytes());
        for &(line, start, end, symbol, defines) in *names {
            let mut occurrence = field(1, &[line, start, end]);
            occurrence.extend(field(2, format!("s npm p 1 {symbol}").as_bytes()));
            occurrence.extend([3 << 3, u8::from(defines)]);
            document.extend(field(2, &occurrence));
        }
        out.extend(field(2, &document));
    }
    out
}

const A: &str = "def far_away():\n    pass\n";
const B: &str = "from a import *\n\ndef run(x):\n    x.far_away()\n    getattr(x, 'go')()\n";

fn known() -> Vec<u8> {
    scip(&[
        ("a.py", &[(0, 4, 12, "a/far_away().", true)]),
        ("b.py", &[(2, 4, 7, "b/run().", true), (4, 16, 18, "a/far_away().", false)]),
    ])
}

struct Case {
    s: Scratch,
    store: Sqlite,
    index: PathBuf,
}

impl Case {
    fn new() -> Case {
        let s = Scratch::new();
        let index = s.dir.path().join("index.scip");
        std::fs::write(&index, known()).unwrap();
        Case { s, store: Sqlite::in_memory().unwrap(), index }
    }

    fn take(&mut self) -> anyhow::Result<(usize, usize)> {
        let options = Options { scip: vec![self.index.clone()], ..Options::default() };
        let r = index(&mut self.store, self.s.path(), &options, &|_, _| {})?;
        Ok((r.named_files, r.strange_files))
    }

    fn link(&mut self) -> Option<(EdgeKind, Provenance)> {
        let model = Model::load(&mut self.store).unwrap();
        let find = |id| model.graph.find(id).unwrap();
        let (from, to) = (find("repo:b.py::run"), find("repo:a.py::far_away"));
        let edge = model.graph.edges.iter().find(|e| (e.0, e.1) == (from, to));
        edge.map(|e| (e.2, e.3.provenance))
    }
}

#[test]
fn an_index_supplies_links_until_a_file_changes() {
    let mut c = Case::new();
    let one = files(&[("a.py", A), ("b.py", B)]);
    let first = c.s.commit(&[], &one, "one");
    c.s.branch("trunk", first);
    c.s.index(&mut c.store);
    assert_eq!(c.link(), None);

    assert_eq!(c.take().unwrap(), (2, 0));
    assert_eq!(c.link(), Some((EdgeKind::Calls, Provenance::Index)));

    // Another file changes: what is known of these two still holds.
    let two = with(&one, "c.py", "x = 1\n");
    let second = c.s.commit(&[first], &two, "two");
    c.s.branch("trunk", second);
    c.s.index(&mut c.store);
    assert_eq!(c.link(), Some((EdgeKind::Calls, Provenance::Index)));
    // The index adds to what is in the repository. It is no difference from a rebuild.
    let checks = verify::verify(&mut c.store, true, &|_, _| {}).unwrap();
    assert!(checks.iter().all(verify::Check::passed), "{checks:?}");

    let three = with(&two, "b.py", &B.replace("def run", "\ndef run"));
    let third = c.s.commit(&[second], &three, "three");
    c.s.branch("trunk", third);
    c.s.index(&mut c.store);
    assert_eq!(c.link(), None);
    // The index is still that of the old file.
    assert_eq!(c.take().unwrap(), (1, 1));
    assert_eq!(c.link(), None);
}

#[test]
fn an_index_of_something_else_is_refused() {
    let mut c = Case::new();
    let first = c.s.commit(&[], &files(&[("z.py", A)]), "one");
    c.s.branch("trunk", first);
    let error = c.take().unwrap_err().to_string();
    assert!(error.contains("describes none of the files"), "{error}");
    std::fs::write(&c.index, "not an index").unwrap();
    let error = c.take().unwrap_err().to_string();
    assert!(error.contains("is not a SCIP index"), "{error}");
}
