//! The server as a client sees it: over a real socket, with nothing mocked.

#[path = "../../engine/tests/common/mod.rs"]
mod common;

use cgraph_engine::index::{Options, index};
use cgraph_server::Config;
use common::{Files, Scratch};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

struct Site {
    scratch: Scratch,
    addr: SocketAddr,
    store: String,
}

fn files(body: &str) -> Files {
    Files::from([
        ("lib.py".into(), format!("def helper(x):\n    {body}\n    return x\n")),
        ("app.py".into(), "from lib import helper\n\ndef main():\n    return helper(1)\n".into()),
        ("<b>.py".into(), "def odd():\n    return '<script>alert(1)</script>'\n".into()),
    ])
}

fn site() -> Site {
    site_with(|_| {})
}

fn site_with(also: impl FnOnce(&mut dyn cgraph_store::Store)) -> Site {
    let scratch = Scratch::new();
    let root = scratch.commit(&[], &files("pass"), "start");
    let tip = scratch.commit(&[root], &files("x += 1"), "count up");
    scratch.branch("trunk", tip);
    let store = scratch.dir.path().join("index.db").to_str().unwrap().to_string();
    let mut writer = cgraph_store::open(&store).unwrap();
    index(writer.as_mut(), scratch.path(), &Options::default(), &|_, _| {}).unwrap();
    also(writer.as_mut());
    drop(writer);

    let addr = serve(&store, None);
    Site { scratch, addr, store }
}

fn serve(store: &str, first: Option<std::path::PathBuf>) -> SocketAddr {
    let config = Config {
        store: store.to_string(),
        addr: "127.0.0.1:0".parse().unwrap(),
        allowed_hosts: vec!["code.example".into()],
        watch: true,
        poll: Duration::from_millis(50),
        first,
    };
    let (send, bound) = std::sync::mpsc::channel();
    std::thread::spawn(move || cgraph_server::serve(config, |a| send.send(a).unwrap()).unwrap());
    bound.recv_timeout(Duration::from_secs(20)).unwrap()
}

struct Reply {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Site {
    fn open(&self, method: &str, path: &str, host: &str) -> TcpStream {
        let mut s = TcpStream::connect(self.addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        write!(s, "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        s
    }

    fn send(&self, method: &str, path: &str, host: &str) -> Reply {
        let mut raw = Vec::new();
        self.open(method, path, host).read_to_end(&mut raw).unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8(raw[..split].to_vec()).unwrap().to_lowercase();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        Reply { status, head, body: raw[split + 4..].to_vec() }
    }

    fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &self.addr.to_string())
    }

    fn json(&self, path: &str) -> Value {
        let r = self.get(path);
        assert_eq!(r.status, 200, "{path}: {}", String::from_utf8_lossy(&r.body));
        serde_json::from_slice(&r.body).unwrap()
    }
}

const ROUTES: [&str; 15] = [
    "/api/overview",
    "/api/map",
    "/api/systems",
    "/api/places",
    "/api/brief",
    "/api/hot",
    "/api/hot?lens=risk&level=dir&limit=3",
    "/api/detail?id=repo:lib.py::helper",
    "/api/source?id=repo:lib.py::helper",
    "/api/neighborhood?id=repo:lib.py::helper&depth=2",
    "/api/search?q=help",
    "/api/timeline",
    "/api/contention",
    "/api/coupling",
    "/api/reverts",
];

#[test]
fn every_route_answers_and_says_what_it_should() {
    let site = site();
    for route in ROUTES {
        site.json(route);
    }
    let hot = site.json("/api/hot");
    assert_eq!(hot[0]["id"], "repo:lib.py::helper");
    let detail = site.json("/api/detail?id=repo:lib.py::helper");
    assert_eq!((&detail["authors"], &detail["people"][0]["name"]), (&1.into(), &"Ada".into()));
    assert_eq!(detail["used_by"][0]["id"], "repo:app.py::main");
    assert_eq!(site.get("/api/detail?id=repo:nope").status, 404);
    assert_eq!(site.get("/api/hot?half_life_days=soon").status, 400);
    assert_eq!(site.get("/api/hot?lens=sideways").status, 400);
    assert_eq!(site.get("/nothing").status, 404);
    assert_eq!(site.get("/../Cargo.toml").status, 404);
}

#[test]
fn systems_are_there_before_the_index_is() {
    let s = Scratch::new();
    s.branch("trunk", s.commit(&[], &files("pass"), "start"));
    let store = s.dir.path().join("index.db").to_str().unwrap().to_string();
    cgraph_store::open(&store).unwrap();
    let site = Site { addr: serve(&store, Some(s.path().to_path_buf())), scratch: s, store };
    let top = site.json("/api/systems");
    assert_eq!(top["nodes"][0]["name"], "repo");
    assert_eq!(site.get("/api/systems?id=repo:nowhere").status, 404);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while site.json("/api/overview")["generated_from"].as_array().unwrap().is_empty() {
        assert!(std::time::Instant::now() < deadline, "never indexed");
        std::thread::sleep(Duration::from_millis(50));
    }
    let inside = site.json("/api/systems?id=repo:.");
    let link = &inside["edges"][0];
    let name = |end: &str| &inside["nodes"][link[end].as_u64().unwrap() as usize]["name"];
    assert_eq!((name("from"), name("to")), (&"app.py".into(), &"lib.py".into()));
}

/// The promise is "no writes over HTTP", so check every verb and compare the store after.
#[test]
fn nothing_sent_over_http_changes_anything() {
    let site = site();
    let digest = || cgraph_store::open_read_only(&site.store).unwrap().generation().unwrap();
    let before = digest();
    for method in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS", "CONNECT", "TRACE", "INDEX"] {
        for route in ROUTES.iter().chain(&["/", "/api/events", "/api/index"]) {
            assert_eq!(site.send(method, route, "localhost").status, 405, "{method} {route}");
        }
    }
    ROUTES.iter().for_each(|r| assert_eq!(site.get(r).status, 200));
    assert_eq!(digest(), before);
}

#[test]
fn unknown_hosts_are_refused_and_headers_are_always_there() {
    let site = site();
    for host in ["evil.example", "localhost.evil.example", "127.0.0.1.evil.example", ""] {
        assert_eq!(site.send("GET", "/api/overview", host).status, 421, "{host:?}");
    }
    for host in ["localhost", "LOCALHOST:7420", "127.0.0.1", "[::1]:80", "code.example"] {
        assert_eq!(site.send("GET", "/api/overview", host).status, 200, "{host:?}");
    }
    for path in ["/", "/app.js", "/api/overview", "/nothing"] {
        let head = site.get(path).head;
        for header in ["content-security-policy: default-src 'none'", "nosniff", "no-referrer"] {
            assert!(head.contains(header), "{path} lacks {header}:\n{head}");
        }
        assert!(!head.contains("script-src 'self' 'unsafe"), "{path} allows inline script");
    }
}

#[test]
fn addresses_of_authors_stay_in_the_index() {
    let site = site();
    let email = site.scratch.repo.head().unwrap().peel_to_commit().unwrap();
    let email = email.author().email().unwrap().to_string();
    for route in ROUTES {
        let body = String::from_utf8(site.get(route).body).unwrap();
        assert!(!body.contains(&email), "{route} leaks {email}");
    }
}

#[test]
fn a_commit_reaches_an_open_page() {
    let site = site();
    let stream = site.open("GET", "/api/events", "localhost");
    let mut lines = BufReader::new(stream).lines().map(Result::unwrap);
    let mut tick = || -> Value {
        let line = lines.find(|l| l.starts_with("data:")).unwrap();
        serde_json::from_str(line.trim_start_matches("data:")).unwrap()
    };
    let first = tick();
    let tip = site.scratch.repo.refname_to_id("refs/heads/trunk").unwrap();
    let next = site.scratch.commit(&[tip], &files("x += 2"), "count faster");
    site.scratch.branch("trunk", next);
    let second = tick();
    assert!(second["generation"].as_i64() > first["generation"].as_i64());
    assert_eq!(second["pulse"], serde_json::json!(["repo:lib.py::helper"]));
}

/// A page that loaded just before a publication has to be able to notice.
#[test]
fn answers_say_which_index_they_came_from() {
    let site = site();
    let line = |head: &str| {
        let found = head.lines().find_map(|l| l.strip_prefix("x-cgraph-generation: "));
        found.unwrap_or_else(|| panic!("{head}")).to_string()
    };
    let now = cgraph_store::open_read_only(&site.store).unwrap().generation().unwrap();
    assert_eq!(line(&site.get("/api/overview").head), now.to_string());
}

#[test]
fn a_missing_clone_does_not_stop_the_others() {
    let gone = Scratch::new();
    gone.branch("trunk", gone.commit(&[], &files("pass"), "a"));
    let site = site_with(|store| {
        let options = Options { name: Some("a-gone".into()), ..Default::default() };
        index(store, gone.path(), &options, &|_, _| {}).unwrap();
        std::fs::remove_dir_all(gone.path()).unwrap();
    });
    let tip = site.scratch.repo.refname_to_id("refs/heads/trunk").unwrap();
    site.scratch.branch("trunk", site.scratch.commit(&[tip], &files("x += 2"), "more"));
    let up_to_date = || {
        site.json("/api/reverts?limit=1").is_array()
            && site.json("/api/detail?id=repo:lib.py::helper")["commits"] == 3
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !up_to_date() {
        assert!(std::time::Instant::now() < deadline, "the watcher gave up");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn an_export_is_complete_and_leaves_nothing_behind() {
    let s = Scratch::new();
    // Hot, but past the rows and nodes a live page asks for.
    let many: String = (0..7_000).map(|i| format!("def f{i}(): return {i}\n")).collect();
    let mut all = files("pass");
    all.insert("many.py".into(), many);
    let root = s.commit(&[], &all, "many");
    s.branch("trunk", root);
    let out = s.dir.path().join("site");
    let read = |name: &str| -> Value {
        serde_json::from_slice(&std::fs::read(out.join("data").join(name)).unwrap()).unwrap()
    };
    cgraph_server::export(&s.model(), &out).unwrap();
    let ids = read("ids.json");
    let ids: Vec<&str> = ids.as_array().unwrap().iter().map(|i| i.as_str().unwrap()).collect();
    assert_eq!(ids.len(), s.model().graph.nodes.len());
    let hot = read("hot-dev-symbol.json");
    assert!(hot.as_array().unwrap().len() > 7_000);
    for row in hot.as_array().unwrap().iter().step_by(500) {
        let id = row["id"].as_str().unwrap();
        let at = ids.iter().position(|i| *i == id).unwrap();
        let shard = read(&format!("detail-{}.json", at / 40));
        assert_eq!(shard[id]["id"], id);
        assert!(shard[id]["authors"].is_number() && shard[id]["people"].is_array());
    }
    // Every change is on the map, however many symbols shared its commit.
    let map = read("map.json");
    assert!(map["events"].as_array().unwrap().iter().all(|e| e[2].as_i64().unwrap() > 0));

    for (i, id) in read("systems-ids.json").as_array().unwrap().iter().enumerate() {
        let shard = read(&format!("systems-{}.json", i / 40));
        assert!(shard[id.as_str().unwrap()]["nodes"].is_array(), "{id}");
    }

    std::fs::write(out.join("data/detail-mine.json"), "kept").unwrap();
    s.branch("trunk", s.commit(&[root], &files("pass"), "fewer"));
    cgraph_server::export(&s.model(), &out).unwrap();
    let left = std::fs::read_dir(out.join("data")).unwrap();
    let mut shards: Vec<String> = left
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.starts_with("detail-"))
        .collect();
    shards.sort();
    assert_eq!(shards, ["detail-0.json", "detail-mine.json"]);
}
