//! What cgraph concludes from specific histories.

mod common;

use cgraph_core::partition::Class;
use cgraph_engine::index::{Options, index, is_stale};
use cgraph_engine::model::Model;
use cgraph_engine::views::{HotQuery, HotRow, Lens, Level};
use cgraph_store::{Sqlite, Store};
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

#[test]
fn two_repositories_cannot_share_a_name_by_accident() {
    let (a, b) = (Scratch::new(), Scratch::new());
    a.branch("trunk", a.commit(&[], &base(), "a"));
    b.branch("trunk", b.commit(&[], &files(&[("z.py", &body("zeta", 1))]), "b"));
    let mut store = a.fresh();
    let run = |store: &mut Sqlite, name: Option<&str>, rebuild| {
        let options = Options { name: name.map(Into::into), rebuild, ..Default::default() };
        index(store, b.path(), &options, &|_, _| {})
    };
    let error = run(&mut store, None, false).unwrap_err().to_string();
    assert!(error.contains("--name"), "{error}");
    assert!(Model::load(&mut store).unwrap().find("app.py").is_ok(), "the first is untouched");
    run(&mut store, Some("other"), false).unwrap();
    assert_eq!(store.repos().unwrap().len(), 2);
    run(&mut store, None, true).unwrap();
    assert!(Model::load(&mut store).unwrap().find("app.py").is_err(), "asked for, so replaced");
    assert!(run(&mut store, Some("a:b"), false).is_err());

    // The same repository in a new place is not a stranger.
    let mut store = a.fresh();
    let moved = a.dir.path().join("elsewhere/repo");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(a.path(), &moved).unwrap();
    assert!(index(&mut store, &moved, &Options::default(), &|_, _| {}).unwrap().new_commits == 0);
}

#[test]
fn history_can_be_cut_short_and_deepened_again() {
    let s = Scratch::new();
    let a = s.commit(&[], &base(), "a");
    let b = s.commit(&[a], &with(&base(), "other.py", &body("gamma", 2)), "b");
    let c = s.commit(&[b], &with(&base(), "other.py", &body("gamma", 3)), "c");
    s.branch("trunk", c);
    let mut store = s.fresh();
    let same = |store: &mut Sqlite, commits: usize| {
        let ours = store.load("repo").unwrap().unwrap();
        assert_eq!(ours.violations(), Vec::<String>::new());
        assert_eq!(ours.commits.len(), commits);
        assert_eq!(ours.digest(), s.fresh().load("repo").unwrap().unwrap().digest());
    };
    let shallow = s.repo.path().join("shallow");
    for (at, commits) in [(Some(b), 2), (Some(c), 1), (None, 3)] {
        match at {
            Some(at) => std::fs::write(&shallow, format!("{at}\n")).unwrap(),
            None => std::fs::remove_file(&shallow).unwrap(),
        }
        assert!(is_stale(&store.repos().unwrap()[0]).unwrap(), "no ref moved, but history did");
        s.index(&mut store);
        same(&mut store, commits);
        assert!(!is_stale(&store.repos().unwrap()[0]).unwrap());
    }
}

#[test]
fn work_started_before_a_rename_follows_it() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let renamed = with(&base(), "app.py", &(body("omega", 1) + &body("beta", 1)));
    let t = s.commit(&[root], &renamed, "rename alpha");
    // Later by the clock, but written by someone who had not seen the rename.
    let edited = with(&base(), "app.py", &(body("alpha", 7) + &body("beta", 1)));
    let side = s.commit(&[root], &edited, "edit alpha");
    let both = with(&base(), "app.py", &(body("omega", 7) + &body("beta", 1)));
    s.branch("trunk", t);
    s.branch("side", side);
    let delta = hot(&s.model(), Lens::Delta);
    assert_eq!(delta.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["repo:app.py::omega"]);
    s.branch("trunk", s.commit(&[t, side], &both, "merge"));
    assert_eq!(row(&hot(&s.model(), Lens::Ci), "repo:app.py::omega").commits, 2);
}

#[test]
fn a_rename_on_a_branch_keeps_the_history_from_that_branch() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let one = with(&base(), "new.py", &body("draft", 1));
    let a = s.commit(&[root], &one, "add");
    let b = s.commit(&[a], &with(&base(), "new.py", &body("draft", 2)), "edit");
    let c = s.commit(&[b], &with(&base(), "new.py", &body("final", 2)), "rename");
    s.branch("trunk", root);
    s.branch("feature", c);
    let m = s.model();
    assert_eq!(row(&hot(&m, Lens::Delta), "repo:new.py::final").commits, 2);
    assert!(m.find("repo:new.py::draft").is_err(), "the branch does not have it any more");
}

#[test]
fn a_symbol_lives_while_any_branch_has_it() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let added = s.commit(&[root], &with(&base(), "new.py", &body("kept", 1)), "add");
    let dropped = s.commit(&[added], &base(), "drop it again");
    s.branch("trunk", root);
    s.branch("keeps", added);
    s.branch("drops", dropped);
    let m = s.model();
    assert!(m.pending.contains(&m.find("repo:new.py::kept").unwrap()));
}

#[test]
fn deleted_code_still_happened() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let a =
        s.commit(&[root], &with(&base(), "app.py", &(body("alpha", 5) + &body("beta", 1))), "a");
    let b = s.commit(&[a], &with(&base(), "app.py", &body("beta", 1)), "drop alpha");
    let mut rest = with(&base(), "app.py", &body("beta", 1));
    rest.remove("other.py");
    s.branch("trunk", s.commit(&[b], &rest, "drop other"));
    let m = s.model();
    let level = |level| m.hot(&HotQuery { level, limit: 50, ..Default::default() });
    assert_eq!(row(&level(Level::File), "repo:app.py").commits, 3);
    assert_eq!(row(&level(Level::Directory), "repo:").commits, 4);
    let symbols = level(Level::Symbol);
    let top = row(&symbols, "repo:app.py");
    assert_eq!(top.commits, 1, "a file's own code is not charged for functions it lost");
    assert!(symbols.iter().all(|r| !r.id.contains("alpha")));
    let history = m.detail(m.find("repo:app.py").unwrap(), 86_400, 10).history;
    let got: Vec<_> = history.iter().map(|h| (h.commit.subject.as_str(), h.verb)).collect();
    assert_eq!(got[..2], [("drop alpha", "modified"), ("a", "modified")]);
}

#[test]
fn a_cherry_pick_between_branches_is_in_flight_on_both() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let change = |f: &Files| with(f, "app.py", &(body("alpha", 9) + &body("beta", 1)));
    let a = s.commit(&[root], &change(&base()), "fix");
    let own = with(&base(), "other.py", &body("gamma", 4));
    let b1 = s.commit(&[root], &own, "other work");
    let b2 = s.commit(&[b1], &change(&own), "fix, picked");
    let c = s.commit(&[root], &change(&base()), "fix, picked, alone");
    for (n, o) in [("trunk", root), ("a", a), ("b", b2), ("c", c)] {
        s.branch(n, o);
    }
    let m = s.model();
    let got = m.contention();
    let mut ahead: Vec<_> =
        got.branches.iter().map(|b| (b.name.as_str(), b.state, b.ahead, b.symbols)).collect();
    ahead.sort_unstable();
    assert_eq!(ahead, [("a", "active", 1, 1), ("b", "active", 2, 2), ("c", "active", 1, 1)]);
    assert!(got.overlaps.is_empty(), "they agree: {:?}", got.overlaps);
    assert_eq!(row(&hot(&m, Lens::Delta), "repo:app.py::alpha").commits, 2, "init and one fix");
}

#[test]
fn crossings_reach_over_repositories() {
    let (lib, app) = (Scratch::new(), Scratch::new());
    let start = files(&[("shared.py", &body("alpha", 1))]);
    let l = lib.commit(&[], &start, "lib");
    lib.branch("trunk", l);
    lib.branch("rework", lib.commit(&[l], &with(&start, "shared.py", &body("alpha", 2)), "rework"));
    let caller = "from shared import alpha\n\ndef uses(x):\n    return alpha(x)\n";
    let start = files(&[("caller.py", caller)]);
    let a = app.commit(&[], &start, "app");
    app.branch("trunk", a);
    let changed = with(&start, "caller.py", &caller.replace("alpha(x)", "alpha(x) + 1"));
    app.branch("feature", app.commit(&[a], &changed, "feature"));
    let mut store = Sqlite::in_memory().unwrap();
    for (s, name) in [(&lib, "lib"), (&app, "app")] {
        let options = Options { name: Some(name.into()), ..Default::default() };
        index(&mut store, s.path(), &options, &|_, _| {}).unwrap();
    }
    let crossings = Model::load(&mut store).unwrap().contention().crossings;
    assert_eq!(crossings.len(), 1);
    let x = &crossings[0];
    assert_eq!((x.callee.as_str(), x.changed_on.as_str()), ("lib:shared.py::alpha", "lib:rework"));
    assert_eq!((x.caller.as_str(), x.used_on.as_str()), ("app:caller.py::uses", "app:feature"));
}

#[test]
fn a_neighbouring_edit_does_not_hide_that_a_branch_landed() {
    let s = Scratch::new();
    let text = |alpha: &str, beta: &str| {
        format!("def alpha():\n    return {alpha}\n\ndef beta():\n    return {beta}\n")
    };
    let root = s.commit(&[], &files(&[("a.py", &text("1", "1"))]), "init");
    let b = s.commit(&[root], &files(&[("a.py", &text("1", "2"))]), "beta");
    // Two lines above, inside what git would hash as context.
    let t = s.commit(&[root], &files(&[("a.py", &text("9", "1"))]), "alpha");
    let landed = s.commit(&[t], &files(&[("a.py", &text("9", "2"))]), "beta, rebased");
    s.branch("feature", b);
    s.branch("trunk", landed);
    assert_eq!(s.model().overview(86_400).branches.landed, 1);
    // The very same line, but in the other function: not the same work.
    let x = s.commit(&[root], &files(&[("a.py", &text("2", "1"))]), "alpha");
    s.branch("trunk", x);
    let branches = s.model().overview(86_400).branches;
    assert_eq!((branches.active, branches.landed), (1, 0));
}

#[test]
fn work_done_again_is_work() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let changed = with(&base(), "app.py", &(body("alpha", 9) + &body("beta", 1)));
    let t1 = s.commit(&[root], &changed, "change");
    let t2 = s.commit(&[t1], &base(), "revert");
    let retry = s.commit(&[t2], &changed, "try again");
    // The same three steps on one branch that trunk knows nothing of.
    let other = with(&base(), "other.py", &body("gamma", 9));
    let b1 = s.commit(&[root], &other, "own change");
    let b2 = s.commit(&[b1], &base(), "own revert");
    let b3 = s.commit(&[b2], &other, "own retry");
    s.branch("trunk", t2);
    s.branch("retry", retry);
    s.branch("back-and-forth", b3);
    let m = s.model();
    let delta = hot(&m, Lens::Delta);
    assert!(row(&delta, "repo:app.py::alpha").delta > 0.0, "the retry is not on trunk");
    let r = &m.repos[0];
    let class = |c| r.partition.class(r.find(cgraph_engine::git::oid(c)).unwrap());
    assert_eq!([retry, b1, b2, b3].map(class), [Class::Dev; 4]);

    let landed = s.commit(&[t2], &changed, "try again, picked");
    s.branch("trunk", landed);
    let m = s.model();
    let r = &m.repos[0];
    let at = |c| r.find(cgraph_engine::git::oid(c)).unwrap();
    assert_eq!(r.partition.class(at(retry)), Class::Landed { as_commit: at(landed) });
}

#[test]
fn new_methods_are_inside_their_new_class() {
    // Commits are read by id, so which one comes first is chance: try several.
    for n in 0..8 {
        let s = Scratch::new();
        let root = s.commit(&[], &base(), "init");
        let class = |v: u32| {
            format!("class Box:\n    size = {n}\n\n    def open(self):\n        return {v}\n")
        };
        let a = s.commit(&[root], &with(&base(), "box.py", &class(1)), "add");
        let b = s.commit(&[a], &with(&base(), "box.py", &class(2)), "edit");
        s.branch("trunk", root);
        s.branch("feature", b);
        let m = s.model();
        let detail = m.detail(m.find("repo:box.py::Box").unwrap(), 86_400, 10);
        let inside: Vec<_> = detail.children.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(inside, ["repo:box.py::Box.open"]);
    }
}

#[test]
fn a_partial_restoration_names_only_what_came_back() {
    let s = Scratch::new();
    let app = |alpha, beta| with(&base(), "app.py", &(body("alpha", alpha) + &body("beta", beta)));
    let a = s.commit(&[], &app(1, 1), "init");
    let b = s.commit(&[a], &app(2, 1), "change alpha");
    let c = s.commit(&[b], &app(1, 9), "put alpha back, change beta");
    s.branch("trunk", c);
    let rows = s.model().reverts(10);
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].kind, &rows[0].symbols), ("partial", &vec!["repo:app.py::alpha".into()]));
}

#[test]
fn a_shallow_clone_counts_the_symbols_it_began_with() {
    let s = Scratch::new();
    let a = s.commit(&[], &base(), "a");
    let b = s.commit(&[a], &with(&base(), "app.py", &body("alpha", 1)), "delete beta");
    s.branch("trunk", b);
    let whole = s.model().timeline().buckets.last().unwrap().symbols;
    std::fs::write(s.repo.path().join("shallow"), format!("{a}\n")).unwrap();
    assert_eq!(s.model().timeline().buckets.last().unwrap().symbols, whole);
    assert!(whole > 0);
}

#[test]
fn renames_going_back_and_forth_do_not_break_the_revert_rate() {
    let s = Scratch::new();
    let named = |path: &str| files(&[(path, &body("alpha", 1))]);
    let mut at = s.commit(&[], &named("a.py"), "init");
    for path in ["b.py", "a.py", "b.py", "a.py"] {
        at = s.commit(&[at], &named(path), "rename");
    }
    s.branch("trunk", at);
    let reverts = s.model().overview(86_400).reverts;
    assert_eq!((reverts.exact, reverts.reapplied), (2, 1));
    assert!((reverts.rate - 0.4).abs() < 1e-9, "{}", reverts.rate);
}

#[test]
fn a_link_is_as_sure_as_its_best_evidence() {
    let lib = "class Box:\n    def unpack_all(self):\n        return 1\n";
    let app = "from lib import Box\n\ndef sure():\n    return Box.unpack_all(1)\n\ndef unsure(x):\n    return x.unpack_all()\n";
    let s = Scratch::new();
    s.branch("trunk", s.commit(&[], &files(&[("lib.py", lib), ("app.py", app)]), "init"));
    let m = s.model();
    let uses = |id: &str| {
        let uses = m.detail(m.find(id).unwrap(), 86_400, 1).uses;
        let link = uses.iter().find(|l| l.name.contains("unpack_all"));
        link.map(|l| (l.provenance, l.count))
    };
    assert_eq!(uses("repo:app.py::sure"), Some(("syntax", 1)));
    assert_eq!(uses("repo:app.py::unsure"), Some(("inferred", 1)));
    for _ in 0..16 {
        assert_eq!(uses("repo:app.py"), Some(("syntax", 2)));
    }
}

#[test]
fn a_small_map_keeps_what_is_used_most_as_well_as_what_is_hot() {
    let s = Scratch::new();
    let users: String =
        (0..12).map(|i| format!("def user{i}(x):\n    return hub(x) + {i}\n")).collect();
    let quiet = (0..12).map(|i| format!("def quiet{i}(x):\n    return {i}\n")).collect::<String>();
    let all = |n: u32| {
        let app = format!("from lib import hub\n{users}{}", body("busy", n));
        files(&[("lib.py", "def hub(x):\n    return x\n"), ("app.py", &app), ("q.py", &quiet)])
    };
    let mut at = s.commit(&[], &all(0), "init");
    for n in 1..4 {
        at = s.commit(&[at], &all(n), "busy");
    }
    s.branch("trunk", at);
    let m = s.model();
    let map = m.map(7);
    let names: Vec<_> = map.nodes.iter().map(|n| n.name.as_str()).collect();
    assert!(names.contains(&"hub") && names.contains(&"busy"), "{names:?}");
    assert_eq!(map.nodes.len() + map.omitted, m.graph.nodes.len());
}

#[test]
fn deleting_the_last_file_leaves_its_history_in_the_repository() {
    let s = Scratch::new();
    let a = s.commit(&[], &base(), "a");
    s.branch("trunk", s.commit(&[a], &Default::default(), "nothing left"));
    let m = s.model();
    assert!(!m.events.is_empty());
    let root = m.graph.find("repo:").unwrap();
    assert!(m.events.iter().all(|e| e.node == root));
}

#[test]
fn what_two_branches_add_alike_is_born_once_and_when_it_lands() {
    let s = Scratch::new();
    let root = s.commit(&[], &base(), "init");
    let more = with(&base(), "new.py", &body("same", 1));
    let (one, two) = (s.commit(&[root], &more, "one"), s.commit(&[root], &more, "two"));
    let merge = s.commit(&[root, one], &more, "merge one");
    let last = s.commit(&[merge, two], &more, "merge two");
    s.branch("trunk", last);
    let m = s.model();
    let r = &m.repos[0];
    let births: Vec<(i64, i32)> = r.births.iter().map(|b| (b.time, b.delta)).collect();
    let at = |subject| r.commits.iter().find(|c| c.subject == subject).unwrap().commit_time;
    assert_eq!(births[1..], [(at("merge one"), 1)]);
    assert_eq!(births[0].0, at("init"));
}
