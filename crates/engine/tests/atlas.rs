//! How systems are found to be linked, on small repositories.

mod common;

use cgraph_engine::atlas::{Atlas, BoxKind, LinkKind, View};
use cgraph_engine::survey::{read, sources};
use cgraph_engine::wiring::Certainty;
use common::{Scratch, files, with};

fn atlas(s: &Scratch) -> Atlas {
    Atlas::new(read(&sources(&[s.path().to_path_buf()]).unwrap()).unwrap())
}

fn links(v: &View) -> Vec<String> {
    let of = |e: &cgraph_engine::atlas::Edge| {
        let kind = format!("{:?}", e.kind).to_lowercase();
        let sure = if e.certainty == Certainty::Declared { "" } else { "?" };
        format!("{} {kind}{sure} {}", v.nodes[e.from].name, v.nodes[e.to].name)
    };
    v.edges.iter().map(of).collect()
}

const MANIFESTS: &str = "\
apiVersion: v1
kind: Service
metadata: {name: cart}
spec: {selector: {app: cart}}
---
apiVersion: v1
kind: Service
metadata: {name: cache}
spec: {selector: {app: cache}}
---
apiVersion: v1
kind: ConfigMap
metadata: {name: shared}
data: {CART_ADDR: 'cart:80', UNUSED_ADDR: 'cache:6379'}
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: cart}
spec:
  template:
    metadata: {labels: {app: cart}}
    spec:
      containers:
      - {name: c, image: shop/cart, env: [{name: CACHE_URL, value: 'redis://cache:6379'}]}
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: web}
spec:
  template:
    metadata: {labels: {app: web}}
    spec:
      containers:
      - {name: c, image: shop/web, envFrom: [{configMapRef: {name: shared}}]}
---
apiVersion: apps/v1
kind: Deployment
metadata: {name: cache}
spec:
  template:
    metadata: {labels: {app: cache}}
    spec: {containers: [{name: c, image: 'redis:7'}]}
";

fn shop() -> common::Files {
    files(&[
        ("go.mod", "module ex.com/shop\n"),
        ("proto/cart.proto", "package shop;\nservice Cart {}\n"),
        ("lib/money/money.go", "package money\n"),
        (
            "web/main.go",
            "package main\n\nimport (\n\t\"ex.com/shop/lib/money\"\n\t\"os\"\n)\n\nvar a = os.Getenv(\"CART_ADDR\")\n\nfunc main() {\n\tpb.NewCartClient(a)\n}\n",
        ),
        ("web/Dockerfile", "FROM golang\nCOPY . .\nRUN go build -o /web .\nCMD [\"/web\"]\n"),
        ("cart/pyproject.toml", "[project]\nname = 'cart'\n"),
        ("cart/main.py", "from cart_store import get\npb.add_CartServicer_to_server(X(), s)\n"),
        ("cart/cart_store.py", "import redis\n"),
        ("cart/Dockerfile", "FROM python\nCOPY . .\nCMD [\"python\", \"main.py\"]\n"),
        ("k8s.yaml", MANIFESTS),
    ])
}

#[test]
fn systems_are_linked_by_code_contract_and_configuration() {
    let s = Scratch::named("shop");
    let tip = s.commit(&[], &shop(), "Open");
    s.branch("trunk", tip);
    let v = atlas(&s).view(None, false).unwrap();
    assert_eq!(
        links(&v),
        ["cart reaches? redis", "web imports shop", "web calls cart", "web reaches? cart"],
        "which image is whose is known by name only"
    );
    let layer = |name: &str| v.nodes.iter().find(|n| n.name == name).unwrap().layer;
    assert_eq!([layer("web"), layer("cart"), layer("redis")], [0, 1, 2]);
    let redis = v.nodes.iter().find(|n| n.name == "redis").unwrap();
    assert_eq!(redis.kind, BoxKind::External);
    let calls = v.edges.iter().find(|e| e.kind == LinkKind::Calls).unwrap();
    assert_eq!(calls.evidence, ["Cart (web/main.go:11)"]);
}

#[test]
fn a_system_opens_into_its_files() {
    let s = Scratch::named("shop");
    let tip = s.commit(&[], &shop(), "Open");
    s.branch("trunk", tip);
    let atlas = atlas(&s);
    let top = atlas.view(None, false).unwrap();
    let opens = |name: &str| top.nodes.iter().find(|n| n.name == name).unwrap().opens.clone();
    assert_eq!(opens("cart").as_deref(), Some("shop:cart"));
    assert_eq!(opens("shop").as_deref(), Some("shop:."), "without the systems in it");

    let v = atlas.view(Some("shop:cart"), false).unwrap();
    assert_eq!(links(&v), ["main.py imports cart_store.py"]);
    let ends = |list: &[cgraph_engine::atlas::Outside]| {
        list.iter().map(|o| format!("{:?} {}", o.kind, o.name)).collect::<Vec<_>>()
    };
    assert_eq!(ends(&v.used_by), ["Calls web", "Reaches web"]);
    assert_eq!(ends(&v.uses), ["Reaches redis"]);
    assert!(atlas.view(Some("nope:x"), false).is_err());
    assert!(atlas.view(Some("shop:nope"), false).is_err());
}

#[test]
fn systems_that_change_together() {
    let s = Scratch::named("shop");
    let mut files = shop();
    let mut last = s.commit(&[], &files, "Open");
    for i in 0..6 {
        files = with(&files, "web/main.go", &format!("package main\n// {i}\nfunc main() {{}}\n"));
        files = with(&files, "cart/main.py", &format!("x = {i}\n"));
        last = s.commit(&[last], &files, "Both");
    }
    s.branch("trunk", last);
    let v = atlas(&s).view(None, false).unwrap();
    let e = v.edges.iter().find(|e| e.kind == LinkKind::Together).unwrap();
    assert_eq!((e.count, e.certainty), (7, Certainty::Inferred));
}

#[test]
fn many_systems_become_groups() {
    let s = Scratch::named("big");
    let mut list = common::Files::new();
    for i in 0..60 {
        let dir = if i < 50 { "plugins" } else { "apps" };
        list.insert(format!("{dir}/p{i}/package.json"), format!("{{\"name\": \"p{i}\"}}"));
        list.insert(format!("{dir}/p{i}/index.ts"), "import { x } from 'p0';\n".into());
    }
    let tip = s.commit(&[], &list, "Open");
    s.branch("trunk", tip);
    let atlas = atlas(&s);
    let v = atlas.view(None, false).unwrap();
    assert!(v.nodes.len() <= 36);
    let group = v.nodes.iter().find(|n| n.kind == BoxKind::Group).unwrap();
    assert_eq!((group.name.as_str(), group.holds), ("plugins/", 50));
    assert!(links(&v).contains(&"p55 imports plugins/".to_string()));
    let inner = atlas.view(group.opens.as_deref(), false).unwrap();
    let held: usize = inner.nodes.iter().map(|n| n.holds).sum();
    assert_eq!((inner.nodes.len(), held), (36, 50));
}
