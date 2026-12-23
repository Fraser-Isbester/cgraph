//! What cgraph concludes from specific histories.

mod common;

use cgraph_core::partition::Class;
use cgraph_engine::index::{Options, index};
use cgraph_engine::model::Model;
use cgraph_engine::views::{HotQuery, HotRow, Lens, Level};
use cgraph_store::Sqlite;
use common::{Files, HOUR, START, Scratch, files, with};

fn hot(m: &Model, lens: Lens) -> Vec<HotRow> {
    m.hot(&HotQuery { lens, limit: 1000, ..Default::default() })
}

fn row(rows: &[HotRow], id: &str) -> HotRow {
    let ids = || rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    rows.iter().find(|r| r.id == id).cloned().unwrap_or_else(|| panic!("{id} not in {:?}", ids()))
}

fn body(name: &str, n: u32) -> String {
    format!(
        "def {name}(x):\n    total = x + {n}\n    for i in range(total):\n        print(i, total)\n    return total\n"
    )
}

fn base() -> Files {
    files(&[("app.py", &(body("alpha", 1) + &body("beta", 1))), ("other.py", &body("gamma", 1))])
}

#[test]
fn work_is_split_between_trunk_and_branches() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let t = s.commit(&[root], &with(&base(), "other.py", &body("gamma", 2)), "trunk work");
    let b = s.commit(
        &[root],
        &with(&base(), "app.py", &(body("alpha", 9) + &body("beta", 1) + &body("fresh", 5))),
        "branch work",
    );
    s.branch("trunk", t);
    s.branch("zzz", b);
    let m = s.model();
    let delta = hot(&m, Lens::Delta);
    let ids: Vec<&str> = delta.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["repo:app.py::alpha", "repo:app.py::fresh"]);
    assert!(row(&delta, "repo:app.py::fresh").pending, "not on trunk yet");
    let dev = hot(&m, Lens::Dev);
    for r in &dev {
        assert!(r.dev >= r.ci);
    }
    assert_eq!(row(&dev, "repo:other.py::gamma").delta, 0.0);
}

#[test]
fn a_rebased_commit_is_counted_once() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let change = |f: &Files| with(f, "app.py", &(body("alpha", 9) + &body("beta", 1)));
    let on_branch = s.commit(&[root], &change(&base()), "work");
    let moved = with(&base(), "other.py", &body("gamma", 2));
    let t = s.commit(&[root], &moved, "meanwhile");
    let landed = s.commit(&[t], &change(&moved), "work, rebased");
    s.branch("trunk", landed);
    s.branch("feature", on_branch);
    let m = s.model();
    assert!(hot(&m, Lens::Delta).is_empty());
    let r = &m.repos[0];
    let class = r.partition.class(r.find(cgraph_engine::git::oid(on_branch)).unwrap());
    assert_eq!(
        class,
        Class::Landed { as_commit: r.find(cgraph_engine::git::oid(landed)).unwrap() }
    );
}

#[test]
fn a_squash_merge_lands_the_whole_branch_and_has_a_cycle_time() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let one = with(&base(), "app.py", &(body("alpha", 9) + &body("beta", 1)));
    let two = with(&one, "other.py", &body("gamma", 7));
    let b1 = s.commit(&[root], &one, "one");
    let b2 = s.commit(&[b1], &two, "two");
    let squash = s.commit(&[root], &two, "feature (#1)");
    s.branch("trunk", squash);
    s.branch("feature", b2);
    let m = s.model();
    assert!(hot(&m, Lens::Delta).is_empty());
    let o = m.overview(86_400);
    assert_eq!((o.flow.by_content, o.flow.cycle_p50), (1, Some(2 * HOUR)));
    assert_eq!((o.branches.active, o.branches.landed), (0, 1));
}

#[test]
fn reformatting_is_not_activity() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let noisy = "# header\n".to_string()
        + &body("alpha", 1).replace(
            "print(i, total)",
            "print(\n            i,\n            total,\n        )  # show",
        )
        + "\n\n"
        + &body("beta", 1);
    let t = s.commit(&[root], &with(&base(), "app.py", &noisy), "black");
    s.branch("trunk", t);
    let m = s.model();
    assert_eq!(row(&hot(&m, Lens::Dev), "repo:app.py::alpha").commits, 1);
    assert_eq!(m.repos[0].quiet_commits, 1);
}

#[test]
fn history_follows_renames_and_moves() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let edited = with(&base(), "app.py", &(body("alpha", 2) + &body("beta", 1)));
    let a = s.commit(&[root], &edited, "edit alpha");
    // alpha becomes omega, and other.py moves with an edit to nothing.
    let mut renamed = with(&edited, "app.py", &(body("omega", 2) + &body("beta", 1)));
    let other = renamed.remove("other.py").unwrap();
    renamed.insert("pkg/moved.py".into(), other);
    let b = s.commit(&[a], &renamed, "reorganise");
    s.branch("trunk", b);
    let m = s.model();
    let rows = hot(&m, Lens::Ci);
    assert_eq!(row(&rows, "repo:app.py::omega").commits, 2, "both earlier commits came along");
    assert_eq!(row(&rows, "repo:pkg/moved.py::gamma").commits, 1);
    assert!(rows.iter().all(|r| !r.id.contains("alpha")));
}

#[test]
fn reverts_are_found_whatever_the_message_says() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let changed = with(&base(), "app.py", &(body("alpha", 2) + &body("beta", 3)));
    let a = s.commit(&[root], &changed, "improve things");
    let b = s.commit(&[a], &base(), "improve things further");
    let c = s.commit(&[b], &changed, "third time lucky");
    s.branch("trunk", c);
    let rows = s.model().reverts(10);
    let got: Vec<_> = rows.iter().map(|r| (r.kind, r.by.subject.as_str())).collect();
    assert_eq!(got, [("reapply", "third time lucky"), ("revert", "improve things further")]);
    assert_eq!(rows[1].of.as_ref().unwrap().subject, "improve things");
}

#[test]
fn contention_between_branches() {
    let s = Scratch::new();
    let caller = "from app import alpha\n\ndef uses(x):\n    return alpha(x)\n";
    let start = with(&base(), "caller.py", caller);
    let root = s.commit(&[], &start, "init");
    let a = s.commit(&[root], &with(&start, "app.py", &(body("alpha", 5) + &body("beta", 1))), "a");
    let b = s.commit(&[root], &with(&start, "app.py", &(body("alpha", 6) + &body("beta", 1))), "b");
    let c = s.commit(
        &[root],
        &with(&start, "caller.py", &caller.replace("alpha(x)", "alpha(x) + 1")),
        "c",
    );
    let stacked =
        s.commit(&[a], &with(&start, "app.py", &(body("alpha", 5) + &body("beta", 7))), "a2");
    for (n, o) in [("trunk", root), ("a", a), ("b", b), ("c", c), ("stacked", stacked)] {
        s.branch(n, o);
    }
    let got = s.model().contention();
    assert_eq!(got.overlaps.len(), 1);
    assert_eq!(got.overlaps[0].id, "repo:app.py::alpha");
    let mut on = got.overlaps[0].branches.clone();
    on.sort();
    assert_eq!(on, ["a", "b", "stacked"]);
    assert!(got.crossings.iter().any(|x| x.callee == "repo:app.py::alpha"
        && x.changed_on == "b"
        && x.caller == "repo:caller.py::uses"
        && x.used_on == "c"));
}

#[test]
fn trunk_comes_from_git_not_from_a_name() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let x = s.commit(&[root], &with(&base(), "other.py", &body("gamma", 3)), "x");
    s.branch("main", x);
    s.branch("trunk", root);
    let mut store = s.fresh();
    let trunk = |store: &mut Sqlite| Model::load(store).unwrap().repos[0].repo.trunk_name.clone();
    assert_eq!(trunk(&mut store), "trunk", "HEAD, even though a branch is called main");

    s.repo.reference("refs/remotes/origin/dev", x, true, "").unwrap();
    s.repo.remote("origin", "file:///nowhere").unwrap();
    s.repo
        .reference_symbolic("refs/remotes/origin/HEAD", "refs/remotes/origin/dev", true, "")
        .unwrap();
    s.index(&mut store);
    assert_eq!(trunk(&mut store), "origin/dev", "the remote knows better");

    let pin = Options { trunk: Some("trunk".into()), ..Default::default() };
    index(&mut store, s.path(), &pin, &|_, _| {}).unwrap();
    s.index(&mut store);
    assert_eq!(trunk(&mut store), "trunk", "a pin outlives the run that made it");
    let auto = Options { trunk: Some("auto".into()), ..Default::default() };
    index(&mut store, s.path(), &auto, &|_, _| {}).unwrap();
    assert_eq!(trunk(&mut store), "origin/dev");
}

#[test]
fn heat_can_be_asked_about_the_past() {
    let s = Scratch::new();
    let root = s.commit_at(&[], &base(), "init", START);
    let later = START + 60 * 86_400;
    let t = s.commit_at(&[root], &with(&base(), "other.py", &body("gamma", 2)), "later", later);
    s.branch("trunk", t);
    let m = s.model();
    let q = HotQuery { as_of: Some(START), limit: 50, ..Default::default() };
    assert_eq!(row(&m.hot(&q), "repo:other.py::gamma").ci, 1.0);
    let now = m.hot(&HotQuery { limit: 50, ..Default::default() });
    let (gamma, alpha) = (row(&now, "repo:other.py::gamma"), row(&now, "repo:app.py::alpha"));
    assert!(gamma.ci > 1.0 && alpha.ci < 0.06);
    assert!(gamma.momentum.unwrap() > 1.0 && alpha.momentum.unwrap() < 1.0);
}

#[test]
fn directories_add_up_and_noise_stays_out() {
    let s = Scratch::new();
    let f = files(&[
        ("a/x.py", &body("x", 1)),
        ("a/y.py", &body("y", 1)),
        ("a/data.csv", "1,2\n"),
        ("a/gen.go", "// Code generated by hand. DO NOT EDIT.\npackage a\nfunc G() {}\n"),
    ]);
    s.branch("trunk", s.commit(&[], &f, "init"));
    let m = s.model();
    let dirs = |everything| {
        let q = HotQuery { level: Level::Directory, everything, ..Default::default() };
        row(&m.hot(&q), "repo:a").ci
    };
    assert_eq!(dirs(false), 4.0, "two functions and two file tops");
    assert_eq!(dirs(true), 7.0);
}

#[test]
fn empty_and_unborn_repositories() {
    let s = Scratch::new();
    let mut store = Sqlite::in_memory().unwrap();
    let r = s.index(&mut store);
    assert_eq!(r.total_commits, 0);
    let m = Model::load(&mut store).unwrap();
    assert!(hot(&m, Lens::Dev).is_empty());
    m.overview(86_400);
    m.timeline();
    m.map(100);
    m.contention();
}

#[test]
fn a_shared_method_name_admits_that_calls_are_missing() {
    let s = Scratch::new();
    let class = |name: &str| format!("class {name}:\n    def render(self):\n        return 1\n");
    let mut files = with(&Files::new(), "a.py", &class("A"));
    files = with(&files, "use.py", "def show(x):\n    return x.render()\n");
    let one = s.commit(&[], &files, "one");
    s.branch("trunk", one);
    let detail = |m: &Model| m.detail(m.find("A.render").unwrap(), 86_400, 0);
    let alone = detail(&s.model());
    assert_eq!((alone.used_by.len(), alone.calls_may_be_missing), (1, false));
    let two = s.commit(&[one], &with(&files, "b.py", &class("B")), "two");
    s.branch("trunk", two);
    let shared = detail(&s.model());
    assert_eq!((shared.used_by.len(), shared.calls_may_be_missing), (0, true));
}
