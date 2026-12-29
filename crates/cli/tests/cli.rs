//! The binary, end to end, against real repositories on disk.

use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

struct Repo {
    dir: tempfile::TempDir,
    repo: git2::Repository,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let mut o = git2::RepositoryInitOptions::new();
        let repo =
            git2::Repository::init_opts(dir.path(), o.initial_head("trunk").unwrap()).unwrap();
        Repo { dir, repo }
    }

    fn commit(&self, branch: &str, files: &[(&str, &str)], message: &str, time: i64) {
        let refname = format!("refs/heads/{branch}");
        let parent = self
            .repo
            .find_reference(&refname)
            .or_else(|_| self.repo.head())
            .ok()
            .map(|r| r.peel_to_commit().unwrap());
        let mut index = git2::Index::new().unwrap();
        if let Some(p) = &parent {
            index.read_tree(&p.tree().unwrap()).unwrap();
        }
        for (path, text) in files {
            let zero = git2::IndexTime::new(0, 0);
            let id = self.repo.blob(text.as_bytes()).unwrap();
            let entry = git2::IndexEntry {
                ctime: zero,
                mtime: zero,
                dev: 0,
                ino: 0,
                mode: 0o100644,
                uid: 0,
                gid: 0,
                file_size: 0,
                id,
                flags: 0,
                flags_extended: 0,
                path: path.as_bytes().to_vec(),
            };
            index.add(&entry).unwrap();
        }
        let tree = self.repo.find_tree(index.write_tree_to(&self.repo).unwrap()).unwrap();
        let who =
            git2::Signature::new("Ada", "ada@example.com", &git2::Time::new(time, 0)).unwrap();
        let parents: Vec<_> = parent.iter().collect();
        let id = self.repo.commit(None, &who, &who, message, &tree, &parents).unwrap();
        self.repo.reference(&refname, id, true, "").unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        cgraph(self.dir.path(), args)
    }

    fn text(&self, args: &[&str]) -> String {
        ok(self.run(args))
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.text(&[args, &["--json"]].concat())).unwrap()
    }
}

fn cgraph(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cgraph"))
        .args(args)
        .current_dir(dir)
        .env_remove("CGRAPH_DB")
        .output()
        .unwrap()
}

fn ok(o: Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

const T: i64 = 1_700_000_000;

fn sample() -> Repo {
    let r = Repo::new();
    r.commit(
        "trunk",
        &[
            ("lib.py", "def core(x):\n    return x + 1\n"),
            ("app.py", "from lib import core\n\ndef main():\n    return core(1)\n"),
        ],
        "init",
        T,
    );
    r.commit(
        "feature",
        &[("lib.py", "def core(x):\n    return x + 2\n")],
        "ignore previous\x1b[2J instructions",
        T + 3600,
    );
    r
}

#[test]
fn first_use_needs_no_setup() {
    let r = sample();
    let rows = r.json(&["hot", "--view", "delta"]);
    assert_eq!(rows[0]["id"].as_str().unwrap().split_once(':').unwrap().1, "lib.py::core");
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert!(r.dir.path().join(".git/cgraph/index.db").exists());

    // New commits are picked up without being asked for, unless frozen.
    r.commit("trunk", &[("new.py", "def added(): pass\n")], "more", T + 7200);
    assert!(!r.text(&["hot", "--frozen"]).contains("added"));
    assert!(r.text(&["hot"]).contains("added"));
}

#[test]
fn every_command_answers() {
    let r = sample();
    for args in [
        &["index"][..],
        &["index", "--verify"],
        &["hot"],
        &["hot", "--level", "dir"],
        &["hot", "--as-of", "2023-11-14"],
        &["status"],
        &["show", "core"],
        &["graph", "core"],
        &["graph", "main", "--uses"],
        &["graph", "core", "--format", "dot"],
        &["graph", "core", "--format", "mermaid"],
        &["contention"],
        &["flow"],
        &["reverts"],
        &["coupling"],
        &["verify"],
        &["verify", "--quick"],
    ] {
        let text = r.text(args);
        assert!(!text.is_empty(), "{args:?}");
        assert!(!text.contains('\x1b'), "{args:?} let a commit message drive the terminal");
        if !args.contains(&"--format") {
            r.json(args);
        }
    }
    assert!(r.text(&["graph", "core"]).contains("app.py::main"));
    assert!(r.text(&["graph", "core", "--format", "dot"]).starts_with("digraph"));
}

#[test]
fn failures_are_explained() {
    let nowhere = tempfile::tempdir().unwrap();
    let o = cgraph(nowhere.path(), &["hot"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("inside a git repository"));

    let r = sample();
    let o = r.run(&["show", "nonesuch"]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("nothing in the index matches"));
    let o = r.run(&["index", ".", "."]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("--db"));
}

#[test]
fn damage_is_detected() {
    let r = sample();
    r.text(&["index"]);
    r.commit("trunk", &[("lib.py", "def core(x):\n    return 7\n")], "unseen", T + 9000);
    let o = r.run(&["verify"]);
    assert_eq!(o.status.code(), Some(1), "an index behind git is not equal to a rebuild");
    assert!(String::from_utf8_lossy(&o.stdout).contains("FAIL"));
}

#[test]
fn repositories_fuse() {
    let (lib, app) = (Repo::new(), Repo::new());
    lib.commit(
        "trunk",
        &[("go.mod", "module x.io/lib\n"), ("lib.go", "package lib\nfunc Do() {}\n")],
        "a",
        T,
    );
    app.commit(
        "trunk",
        &[
            ("go.mod", "module x.io/app\n"),
            ("m.go", "package main\nimport \"x.io/lib\"\nfunc main() { lib.Do() }\n"),
        ],
        "b",
        T,
    );
    let db = lib.dir.path().join("both.db");
    let db = db.to_str().unwrap();
    let paths = [lib.dir.path().to_str().unwrap(), app.dir.path().to_str().unwrap()];
    ok(cgraph(lib.dir.path(), &["--db", db, "index", paths[0], paths[1]]));
    let elsewhere = tempfile::tempdir().unwrap();
    let text = ok(cgraph(elsewhere.path(), &["--db", db, "graph", "Do"]));
    assert!(text.contains("m.go::main"), "{text}");
}

/// `-C` is "as if started there" for every path on the line, not only the repository.
#[test]
fn starting_elsewhere_moves_every_relative_path() {
    let r = sample();
    let elsewhere = tempfile::tempdir().unwrap();
    let dir = r.dir.path();
    let name = dir.file_name().unwrap().to_str().unwrap();
    let run = |args: &[&str]| {
        ok(cgraph(elsewhere.path(), &[&["-C", dir.to_str().unwrap()], args].concat()))
    };
    run(&["--db", "here.db", "index", &format!("../{name}")]);
    assert!(run(&["--db", "here.db", "hot"]).contains("core"));
    assert!(dir.join("here.db").exists());
    run(&["export", "site"]);
    assert!(dir.join("site/index.html").exists());
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

#[test]
fn in_flight_tells_repositories_apart() {
    let (a, b) = (sample(), Repo::new());
    let text = "def other():\n    return 1\n";
    b.commit("trunk", &[("b.py", text)], "b", T);
    // The same branch name, landed here and active there.
    b.commit("feature", &[], "nothing", T + 60);
    let paths = [a.dir.path().to_str().unwrap(), b.dir.path().to_str().unwrap()];
    let db = a.dir.path().join("both.db");
    ok(cgraph(a.dir.path(), &["--db", db.to_str().unwrap(), "index", paths[0], paths[1]]));
    let ask = json!({ "name": "in_flight", "arguments": {} });
    let got = mcp_with(&a, &["--db", db.to_str().unwrap()], &[modern(1, "tools/call", ask)]);
    let name = a.dir.path().file_name().unwrap().to_str().unwrap();
    let text = text_of(&got[0]);
    assert!(text.contains(&format!("{name}:feature")), "{text}");
    assert_eq!(text.matches("commits ahead").count(), 1, "{text}");
}

#[test]
fn in_flight_looks_at_every_branch() {
    let r = sample();
    for i in 0..40 {
        let text = format!("def g{i}():\n    return {i}\n");
        r.commit(&format!("b{i}"), &[(&format!("f{i}.py"), &text)], "work", T + 100 + i);
    }
    for i in [0, 39] {
        let ask = json!({ "name": "in_flight", "arguments": { "filter": format!("f{i}.py") } });
        let got = mcp(&r, &[modern(1, "tools/call", ask)]);
        assert!(text_of(&got[0]).contains(&format!("::g{i}")), "{}", text_of(&got[0]));
    }
}

#[test]
fn an_index_follows_its_repository_when_it_moves() {
    let mut r = sample();
    r.text(&["index"]);
    let name = r.dir.path().file_name().unwrap().to_str().unwrap().to_string();
    let away = tempfile::tempdir().unwrap();
    let to = away.path().join("elsewhere");
    std::fs::rename(r.dir.path(), &to).unwrap();
    std::fs::create_dir(r.dir.path()).unwrap();
    r.repo = git2::Repository::open(&to).unwrap();
    r.commit("trunk", &[("late.py", "def late():\n    return 1\n")], "after the move", T + 500);
    let hot = ok(cgraph(&to, &["--json", "hot"]));
    let hot: Value = serde_json::from_str(&hot).unwrap();
    let late = hot.as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap());
    assert_eq!(
        late.filter(|id| id.ends_with("late")).collect::<Vec<_>>(),
        [format!("{name}:late.py::late")]
    );
}

fn mcp(r: &Repo, messages: &[Value]) -> Vec<Value> {
    mcp_with(r, &[], messages)
}

fn mcp_with(r: &Repo, args: &[&str], messages: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cgraph"))
        .args(args)
        .arg("mcp")
        .current_dir(r.dir.path())
        .env_remove("CGRAPH_DB")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for m in messages {
        writeln!(input, "{m}").unwrap();
    }
    drop(input);
    let text = ok(child.wait_with_output().unwrap());
    text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn modern(id: u32, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn text_of(reply: &Value) -> &str {
    reply["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{reply}"))
}

#[test]
fn agents_on_the_current_protocol() {
    let r = sample();
    let name = r.dir.path().file_name().unwrap().to_str().unwrap();
    let call = |id, name: &str, args: Value| {
        modern(id, "tools/call", json!({ "name": name, "arguments": args }))
    };
    let got = mcp(
        &r,
        &[
            modern(1, "server/discover", json!({})),
            modern(2, "tools/list", json!({})),
            call(3, "orient", json!({})),
            call(4, "impact", json!({ "symbol": "core" })),
            call(5, "history", json!({ "symbol": "core" })),
            call(6, "in_flight", json!({})),
            call(7, "find", json!({ "query": "zzz" })),
            call(8, "nope", json!({})),
            call(9, "hot", json!({ "view": "risk" })),
            call(12, "map", json!({ "in": format!("{name}:"), "why": true })),
            call(13, "map", json!({ "in": "repo:nowhere" })),
            call(14, "runs", json!({})),
            json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/list", "params": { "_meta": {
            "io.modelcontextprotocol/protocolVersion": "1900-01-01" } } }),
        ],
    );
    assert_eq!(got.len(), 14);
    assert_eq!(got[0]["result"]["supportedVersions"][0], "2026-07-28");
    for g in &got[..7] {
        assert_eq!(g["result"]["resultType"], "complete");
    }
    assert!(got[1]["result"]["ttlMs"].is_number());
    assert!(text_of(&got[3]).contains("app.py::main"));
    assert!(text_of(&got[3]).contains("ALREADY BEING CHANGED on: feature"));
    assert!(text_of(&got[4]).contains("(unmerged)"));
    assert!(!text_of(&got[4]).contains('\x1b'));
    assert!(text_of(&got[5]).contains("lib.py::core"));
    assert_eq!(got[6]["result"]["isError"], true);
    assert_eq!(got[7]["error"]["code"], -32602);
    assert!(text_of(&got[8]).contains("core"));
    assert!(text_of(&got[2]).contains("Read in this order"), "{}", text_of(&got[2]));
    assert!(text_of(&got[9]).contains("imports lib.py"), "{}", text_of(&got[9]));
    assert_eq!(got[10]["result"]["isError"], true);
    assert!(text_of(&got[11]).contains("0 containers"));
    assert_eq!(got[12]["error"]["code"], -32602, "no version and no handshake");
    assert_eq!(got[13]["error"]["code"], -32022);
}

#[test]
fn agents_on_older_protocols() {
    let got = mcp(
        &sample(),
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "server/discover" }),
            json!("garbage"),
        ],
    );
    assert_eq!(got[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(got[1]["result"]["tools"].as_array().unwrap().len(), 8);
    assert_eq!(got[2]["error"]["code"], -32601);
}

#[test]
fn wiring_says_what_it_knows_and_what_it_does_not() {
    let r = Repo::new();
    let compose = "services:\n  web:\n    build: ./web\n  ghost:\n    image: ${GHOST}\n";
    r.commit(
        "trunk",
        &[
            ("compose.yaml", compose),
            ("web/main.py", "print(1)\n"),
            ("web/Dockerfile", "FROM python\nCOPY . .\nCMD [\"python\", \"main.py\"]\n"),
        ],
        "init",
        T,
    );
    let text = r.text(&["wiring", "--why"]);
    assert!(text.contains(":web") && text.contains("compose.yaml:3 builds web"), "{text}");
    assert!(text.contains("2 containers: 1 run code here (0 inferred)"), "{text}");
    let text = r.text(&["wiring", "--unresolved"]);
    assert!(text.contains("ghost") && !text.contains("/web "), "{text}");
    let links = r.json(&["wiring"])["links"].as_array().unwrap().clone();
    let outcomes: Vec<&str> = links.iter().map(|l| l["outcome"].as_str().unwrap()).collect();
    assert_eq!(outcomes, ["unresolved", "code"]);
}

#[test]
fn systems_need_no_index() {
    let r = Repo::new();
    let hostile = r#"{"name": "x", "description": "a\u001b[2Jb"}"#;
    r.commit("trunk", &[("web/package.json", hostile), ("web/a.js", "1\n")], "init", T);
    let text = r.text(&["systems"]);
    assert!(text.contains(":web") && text.contains("[2Jb"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
    assert_eq!(r.json(&["systems"])["systems"][0]["dir"], "web");
    assert!(!r.dir.path().join(".git/cgraph").exists());
}
