//! Systems, found in repositories built for the purpose.

mod common;

use cgraph_engine::survey::{Activity, Kind, Survey, System, read, sources, survey};
use cgraph_lang::classify::Class;
use common::*;

const MAIN: &str = "package main\n\nfunc main() {}\n";

fn look(s: &Scratch) -> Survey {
    survey(&read(&sources(&[s.path().to_path_buf()]).unwrap()).unwrap())
}

fn system<'a>(s: &'a Survey, dir: &str) -> &'a System {
    s.systems.iter().find(|x| x.dir == dir).unwrap_or_else(|| panic!("no system at {dir:?}"))
}

fn dirs(s: &Survey) -> Vec<&str> {
    let mut dirs: Vec<&str> = s.systems.iter().map(|x| x.dir.as_str()).collect();
    dirs.sort();
    dirs
}

#[test]
fn systems_come_from_manifests_programs_and_images() {
    let s = Scratch::new();
    let tree = files(&[
        ("go.mod", "module example.com/shop\n"),
        ("lib/lib.go", "package lib\n\nfunc F() {}\n"),
        ("cmd/api/main.go", MAIN),
        ("cmd/api/README.md", "# API\n\nAnswers every request that customers make.\n"),
        ("examples/hello/main.go", MAIN),
        ("vendor/x/go.mod", "module x\n"),
        ("vendor/x/main.go", MAIN),
        ("jobs/report/Dockerfile", "FROM python\n"),
        ("jobs/report/run.py", "print(1)\n"),
        ("images/base/Dockerfile", "FROM debian\n"),
        ("web/package.json", "{\"name\": \"web\", \"description\": \"The shop front\"}"),
        ("web/index.ts", "export {}\n"),
        ("mystery.zzz", "?"),
    ]);
    let c = s.commit(&[], &tree, "init");
    s.branch("trunk", c);
    let v = look(&s);
    // An image with no code beside it is not a system, and vendored code is not ours.
    assert_eq!(dirs(&v), ["", "cmd/api", "examples/hello", "jobs/report", "web"]);
    let api = system(&v, "cmd/api");
    assert_eq!((api.kind, api.support, api.lines), (Kind::Program, false, 3));
    let about = api.about.clone().unwrap();
    assert_eq!(about.0, "Answers every request that customers make.");
    assert_eq!(about.1, "cmd/api/README.md");
    assert!(system(&v, "examples/hello").support);
    assert_eq!(system(&v, "").kind, Kind::Package);
    // Its own code only: the programs below it are counted for themselves.
    assert_eq!(system(&v, "").lines, 3);
    assert_eq!(system(&v, "jobs/report").kind, Kind::Program);
    assert_eq!(system(&v, "web").about.as_ref().unwrap().0, "The shop front");
    assert_eq!(v.classes[&Class::Vendored].files, 2);
    assert_eq!(v.unknown, [(".zzz".to_string(), 1)]);
    assert_eq!(v.classes.values().map(|t| t.files).sum::<usize>(), tree.len());
}

#[test]
fn age_and_activity_are_relative_to_the_newest_commit() {
    const DAY: i64 = 86_400;
    let s = Scratch::new();
    let mut tree = files(&[("old/go.mod", "module old\n"), ("old/a.go", "package old\n")]);
    let a = s.commit_at(&[], &tree, "old", START);
    tree.extend(files(&[("new/go.mod", "module new\n"), ("new/a.go", "package new\n")]));
    let b = s.commit_at(&[a], &tree, "new", START + 400 * DAY);
    s.branch("trunk", b);
    let v = look(&s);
    let (old, new) = (system(&v, "old"), system(&v, "new"));
    assert_eq!((old.activity, old.commits, old.recent_commits), (Activity::Dormant, 1, 0));
    assert_eq!((new.activity, new.commits, new.recent_commits), (Activity::Active, 1, 1));
    assert_eq!((old.first, new.first), (Some(START), Some(START + 400 * DAY)));
    assert_eq!(v.as_of, START + 400 * DAY);
}

#[test]
fn a_folder_of_clones_is_one_survey() {
    let (a, b) = (Scratch::new(), Scratch::new());
    for s in [&a, &b] {
        let c = s.commit(&[], &files(&[("go.mod", "module m\n")]), "init");
        s.branch("trunk", c);
    }
    let paths = [a.path().into(), b.dir.path().into(), a.path().into()];
    let v = survey(&read(&sources(&paths).unwrap()).unwrap());
    // Named once each, however often they are given, and never confused with each other.
    let mut ids: Vec<&str> = v.systems.iter().map(|x| x.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["repo:", "repo~2:"]);
    assert!(sources(&[tempfile::tempdir().unwrap().path().into()]).is_err());
}

#[test]
fn an_empty_repository_has_no_systems() {
    assert!(look(&Scratch::new()).systems.is_empty());
}
