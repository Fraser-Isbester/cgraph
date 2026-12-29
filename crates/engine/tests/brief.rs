//! What the brief picks out of a small repository with a past.

mod common;

use cgraph_engine::atlas::Atlas;
use cgraph_engine::atlas::brief::Brief;
use cgraph_engine::survey::{read, sources};
use common::{Scratch, files, with};

const DAY: i64 = 86_400;

fn brief(s: &Scratch) -> Brief {
    Atlas::new(read(&sources(&[s.path().to_path_buf()]).unwrap()).unwrap()).brief()
}

/// Two programs on a shared library, whose author left after the first year.
fn shop() -> common::Files {
    let mut all = files(&[
        ("README.md", "# Shop\n\nSells things to people.\n\nStart at `lib/money/round.go`.\n"),
        ("go.mod", "module ex.com/shop\n"),
        (
            "cart/main.go",
            "package main\n\nimport \"ex.com/shop/lib/money\"\n\nfunc main() { money.Add() }\n",
        ),
        (
            "pay/main.go",
            "package main\n\nimport \"ex.com/shop/lib/money\"\n\nfunc main() { money.Add() }\n",
        ),
        (
            "lib/money/money.go",
            "// Package money adds and rounds amounts.\npackage money\n\nfunc Add() {}\n",
        ),
        ("lib/money/round.go", "package money\n\nfunc Round() {}\n"),
    ]);
    for i in 0..10 {
        let user = "package web\n\nimport \"ex.com/shop/lib/money\"\n\nvar _ = money.Add\n";
        all.insert(format!("web/w{i}/w.go"), user.into());
    }
    all
}

#[test]
fn picks_with_reasons() {
    let s = Scratch::new();
    let mut at = s.commit_as(&[], &shop(), "start", "Ada", 0);
    let mut now = shop();
    for n in 1..4 {
        let text = format!(
            "// Package money adds and rounds amounts.\npackage money\n\nfunc Add() {{}}\n\nconst N = {n}\n"
        );
        now = with(&now, "lib/money/money.go", &text);
        at = s.commit_as(&[at], &now, "count", "Ada", n * DAY);
    }
    now.remove("lib/money/round.go");
    for n in 1..8 {
        let text = format!(
            "package main\n\nimport \"ex.com/shop/lib/money\"\n\nfunc main() {{ money.Add() }}\n\nconst N = {n}\n"
        );
        now = with(&now, "cart/main.go", &text);
        let said = if n % 2 == 0 { "Fix the count" } else { "Count" };
        at = s.commit_as(&[at], &now, said, "Ben", (400 + n) * DAY);
    }
    s.branch("trunk", at);
    let b = brief(&s);

    assert_eq!(b.about, Some(("Sells things to people.".into(), "README.md".into())));
    assert_eq!(b.documents[0].path, "README.md");
    assert!(b.documents[0].why.contains("out of date"));
    let step =
        |name: &str| b.steps.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("{b:#?}"));
    assert_eq!(step("cart").read[0].path, "cart/main.go");
    assert_eq!(step("cart").ask, ["Ben"]);
    assert!(step("cart").why.iter().any(|w| w.contains("7 commits in 90 days")), "{b:#?}");

    let first = &b.careful[0];
    assert_eq!(
        (first.path.as_str(), first.commits, first.fixes, first.people),
        ("cart/main.go", 7, 3, 1)
    );
    let gone = &b.orphans[0];
    assert_eq!((gone.path.as_str(), gone.users, gone.known), ("lib/money/", 12, 0));
    assert_eq!(gone.authors, ["Ada"]);
    let old = &b.outdated[0];
    assert_eq!((old.path.as_str(), &old.gone[0]), ("README.md", &("lib/money/round.go".into(), 5)));
    assert!(b.gaps.is_empty(), "{:?}", b.gaps);
}

#[test]
fn little_to_go_by_is_no_error() {
    let s = Scratch::new();
    s.branch("trunk", s.commit(&[], &files(&[("notes.md", "Nothing yet.\n")]), "start"));
    let b = brief(&s);
    assert_eq!((b.systems, b.steps.len(), b.careful.len()), (0, 1, 0));
}
