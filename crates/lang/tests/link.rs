use cgraph_core::graph::{Adjacency, Direction, EdgeKind, EdgeSet, Provenance};
use cgraph_lang::link::{CodeGraph, EdgeProvider, ProjectFile, SourceFile, link};
use cgraph_lang::manifest;
use cgraph_lang::outline::{Detail, Language, outline};
use std::sync::Arc;

/// `("repo:path", source)` pairs.
fn sources(tree: &[(&str, &str)]) -> (Vec<SourceFile>, Vec<ProjectFile>) {
    let (mut files, mut projects) = (Vec::new(), Vec::new());
    for (id, text) in tree {
        let (repo, path) = id.split_once(':').unwrap();
        let (repo, path) = (repo.to_string(), path.to_string());
        if manifest::is_manifest(&path) {
            let manifest = Arc::new(manifest::parse(&path, text.as_bytes()).unwrap());
            projects.push(ProjectFile { repo: repo.clone(), path: path.clone(), manifest });
        }
        let outline = Language::of_path(&path)
            .and_then(|l| outline(l, text.as_bytes(), Detail::Full))
            .map(Arc::new);
        files.push(SourceFile { repo, path, outline });
    }
    (files, projects)
}

fn graph(tree: &[(&str, &str)]) -> CodeGraph {
    let (files, projects) = sources(tree);
    link(&files, &projects, &[])
}

/// Non-containment edges as text.
fn edges(g: &CodeGraph) -> Vec<String> {
    let mut out: Vec<String> = g
        .edges
        .iter()
        .filter(|e| e.2 != EdgeKind::Contains)
        .map(|(s, d, k, e)| {
            let mark = if e.provenance == Provenance::Syntax { "" } else { e.provenance.name() };
            format!(
                "{} -{}{}> {}",
                g.node(s).id(),
                k.name(),
                if mark.is_empty() { String::new() } else { format!("/{mark}") },
                g.node(d).id()
            )
        })
        .collect();
    out.sort();
    out
}

#[track_caller]
fn has(g: &CodeGraph, wanted: &[&str]) {
    let all = edges(g);
    for w in wanted {
        assert!(all.iter().any(|e| e == w), "missing {w}\nhave:\n{}", all.join("\n"));
    }
}

#[test]
fn python_packages() {
    let g = graph(&[
        ("r:src/app/__init__.py", "from .core import run as go\n"),
        (
            "r:src/app/core.py",
            "from . import util\nfrom .base import Base\nimport requests, os\n\nclass Impl(Base):\n    def work(self):\n        self.shared()\n        return util.help_me(1)\n\ndef run():\n    Impl().work()\n    os.getcwd()\n    requests.get('x')\n",
        ),
        ("r:src/app/util.py", "def help_me(x): return x\n"),
        ("r:src/app/base.py", "class Base:\n    def shared(self): pass\n"),
        (
            "r:tests/test_app.py",
            "import app\nfrom app import go\n\ndef test():\n    go()\n    app.core.run()\n",
        ),
        ("r:requirements.txt", "requests==2.31.0\n"),
    ]);
    has(
        &g,
        &[
            "r:src/app/__init__.py -imports> r:src/app/core.py",
            "r:src/app/core.py -imports> r:src/app/util.py",
            "r:src/app/core.py -imports/lockfile> ext/pypi:requests",
            "r:src/app/core.py::Impl -implements> r:src/app/base.py::Base",
            "r:src/app/core.py::Impl.work -calls> r:src/app/base.py::Base.shared",
            "r:src/app/core.py::Impl.work -calls> r:src/app/util.py::help_me",
            "r:src/app/core.py::run -calls> r:src/app/core.py::Impl",
            "r:src/app/core.py::run -calls/inferred> r:src/app/core.py::Impl.work",
            "r:src/app/core.py::run -calls/lockfile> ext/pypi:requests",
            "r:tests/test_app.py::test -calls> r:src/app/core.py::run",
            "r: -depends_on/lockfile> ext/pypi:requests",
        ],
    );
    assert!(!edges(&g).iter().any(|e| e.contains(":os")), "standard library is not a dependency");
}

#[test]
fn python_private_and_retired_modules_are_not_external_packages() {
    let g = graph(&[(
        "r:main.py",
        "import _thread, _io, _sqlite3, cgi, telnetlib, audioop, distutils, __future__, _third_party\n",
    )]);
    assert!(g.find("ext/pypi:_third_party").is_some());
    for name in
        ["_thread", "_io", "_sqlite3", "cgi", "telnetlib", "audioop", "distutils", "__future__"]
    {
        assert!(g.find(&format!("ext/pypi:{name}")).is_none(), "{name}");
    }
}

#[test]
fn go_modules_and_vendoring() {
    let g = graph(&[
        ("r:go.mod", "module x.io/app\nrequire v.io/dep v1.0.0\nrequire n.io/far/v2 v2.1.0\n"),
        (
            "r:main.go",
            "package main\nimport (\n \"fmt\"\n \"x.io/app/srv\"\n \"v.io/dep/sub\"\n far \"n.io/far/v2/pkg\"\n)\nfunc main() { s := srv.New(); s.Serve(); fmt.Println(sub.Do()); far.X() }\n",
        ),
        (
            "r:srv/a.go",
            "package srv\ntype Server struct{}\nfunc New() *Server { return &Server{} }\n",
        ),
        (
            "r:srv/b.go",
            "package srv\nfunc (s *Server) Serve() { s.listen(); New() }\nfunc (s *Server) listen() {}\n",
        ),
        ("r:vendor/modules.txt", "# v.io/dep v1.0.0\n## explicit\nv.io/dep/sub\n"),
        ("r:vendor/v.io/dep/sub/s.go", "package sub\nfunc Do() int { return 1 }\n"),
    ]);
    has(
        &g,
        &[
            "r:main.go -imports> r:srv",
            "r:main.go::main -calls> r:srv/a.go::New",
            "r:main.go::main -calls/inferred> r:srv/b.go::Server.Serve",
            "r:main.go::main -calls/vendor> r:vendor/v.io/dep/sub/s.go::Do",
            "r:main.go::main -calls/lockfile> ext/go:n.io/far/v2",
            "r:srv/b.go::Server.Serve -calls> r:srv/b.go::Server.listen",
            "r:srv/b.go::Server.Serve -calls> r:srv/a.go::New",
            "r:srv/b.go::Server.Serve -references> r:srv/a.go::Server",
            "r: -depends_on/vendor> ext/go:v.io/dep",
        ],
    );
}

#[test]
fn rust_crates() {
    let g = graph(&[
        ("r:a/Cargo.toml", "[package]\nname = \"my-a\"\n[dependencies]\nserde = \"1\"\n"),
        ("r:a/src/lib.rs", "pub mod deep;\nmod other;\npub use deep::inner::Thing;\n"),
        ("r:a/src/deep/mod.rs", "pub mod inner;\n"),
        (
            "r:a/src/deep/inner.rs",
            "use crate::other::helper;\npub struct Thing;\nimpl Thing {\n pub fn new() -> Self { helper(); Self::build() }\n fn build() -> Thing { super::super::other::helper(); Thing }\n}\n#[cfg(test)]\nmod tests { use super::*; fn t() { Thing::new(); } }\n",
        ),
        (
            "r:a/src/other.rs",
            "use serde::Serialize;\npub trait Tr {}\nimpl Tr for crate::Thing {}\nimpl crate::Thing { pub fn later(&self) { serde::x(); } }\npub fn helper() {}\n",
        ),
        ("r:b/Cargo.toml", "[package]\nname = \"b\"\n[dependencies]\nmy-a = { path = \"../a\" }\n"),
        (
            "r:b/src/main.rs",
            "use my_a::{Thing, deep::inner};\nfn main() { let t = Thing::new(); t.later(); my_a::deep::inner::Thing::new(); assert_eq!(inner::Thing::new(), t); }\n",
        ),
        (
            "r:Cargo.lock",
            "[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry\"\ndependencies = [\"serde_core\"]\n[[package]]\nname = \"serde_core\"\nversion = \"1.0.0\"\nsource = \"registry\"\n",
        ),
    ]);
    has(
        &g,
        &[
            "r:a/src/deep/inner.rs::Thing.new -calls> r:a/src/other.rs::helper",
            "r:a/src/deep/inner.rs::Thing.new -calls> r:a/src/deep/inner.rs::Thing.build",
            "r:a/src/deep/inner.rs::Thing.build -calls> r:a/src/other.rs::helper",
            "r:a/src/deep/inner.rs::tests.t -calls> r:a/src/deep/inner.rs::Thing.new",
            "r:a/src/other.rs -imports/lockfile> ext/crates:serde",
            "r:b/src/main.rs -imports> r:a/src/deep/inner.rs",
            "r:b/src/main.rs::main -calls> r:a/src/deep/inner.rs::Thing.new",
            "r:b/src/main.rs::main -calls/inferred> r:a/src/other.rs::Thing.later",
            "ext/crates:serde -depends_on/lockfile> ext/crates:serde_core",
            "r:a -depends_on/lockfile> ext/crates:serde",
        ],
    );
    assert!(
        !edges(&g).iter().any(|e| e.contains("ext/crates:my_a")),
        "a crate that is here is not external"
    );
}

#[test]
fn fused_repositories_link_to_each_other() {
    let g = graph(&[
        ("lib:go.mod", "module x.io/lib\n"),
        ("lib:lib.go", "package lib\nfunc Do() {}\n"),
        ("app:go.mod", "module x.io/app\nrequire x.io/lib v1.0.0\n"),
        ("app:main.go", "package main\nimport \"x.io/lib\"\nfunc main() { lib.Do() }\n"),
    ]);
    has(&g, &["app:main.go::main -calls> lib:lib.go::Do", "app:main.go -imports> lib:"]);
    let adj = Adjacency::new(g.nodes.len(), &g.edges);
    let blast = adj.closure(&[g.find("lib:lib.go::Do").unwrap()], Direction::Dependents, 9);
    assert!(blast.contains_key(&g.find("app:main.go::main").unwrap()));
}

#[test]
fn ambiguity_is_left_unresolved() {
    let g = graph(&[
        ("a:util.py", "def f(): pass\n"),
        ("b:util.py", "def f(): pass\n"),
        ("c:main.py", "from util import f\nf()\n"),
        (
            "d:x.py",
            "class A:\n  def go_far(self): pass\nclass B:\n  def go_far(self): pass\ndef t(v): v.go_far()\n",
        ),
    ]);
    assert!(edges(&g).is_empty(), "{:?}", edges(&g));
}

/// What a SCIP ingester will look like: it knows positions, not cgraph's names, and it can
/// describe packages whose source is absent.
struct FakeScip;

impl EdgeProvider for FakeScip {
    fn edges(&self, graph: &mut CodeGraph) -> EdgeSet {
        let mut out = EdgeSet::default();
        let from = graph.at_line("r", "m.py", 5).unwrap();
        let to = graph.at_line("r", "m.py", 2).unwrap();
        out.observe(from, to, EdgeKind::Calls, Provenance::Index);
        let ext = graph.external(manifest::Ecosystem::Pypi, "numpy");
        out.observe(from, ext, EdgeKind::Calls, Provenance::Index);
        out
    }
}

#[test]
fn a_module_claimed_by_two_repositories_is_nobodys() {
    let lib = "package lib\n\nfunc Do() {}\n";
    let user = "package app\n\nimport \"example.com/lib\"\n\nfunc Run() { lib.Do() }\n";
    let own = "package cmd\n\nimport \"example.com/lib\"\n\nfunc Main() { lib.Do() }\n";
    let g = graph(&[
        ("fork:go.mod", "module example.com/lib\n"),
        ("fork:lib.go", lib),
        ("fork:cmd/main.go", own),
        ("lib:go.mod", "module example.com/lib\n"),
        ("lib:lib.go", lib),
        ("app:go.mod", "module example.com/app\n\nrequire example.com/lib v1.0.0\n"),
        ("app:run.go", user),
    ]);
    has(&g, &["fork:cmd/main.go::Main -calls> fork:lib.go::Do"]);
    has(&g, &["app:run.go::Run -calls> ext/go:example.com/lib"]);
}

#[test]
fn an_index_provider_only_strengthens_the_graph() {
    let tree = [("r:m.py", "class A:\n  def go_far(self): pass\n\ndef t(v):\n  v.go_far()\n")];
    let (files, projects) = sources(&tree);
    let plain = link(&files, &projects, &[]);
    let indexed = link(&files, &projects, &[&FakeScip]);
    has(&plain, &["r:m.py::t -calls/inferred> r:m.py::A.go_far"]);
    has(
        &indexed,
        &["r:m.py::t -calls/index> r:m.py::A.go_far", "r:m.py::t -calls/index> ext/pypi:numpy"],
    );
    for (s, d, k, before) in plain.edges.iter() {
        let after = indexed.edges.get(s, d, k).expect("no edge is lost");
        assert!(after.provenance >= before.provenance && after.count >= before.count);
    }
}

#[test]
fn input_order_does_not_matter() {
    let tree = [
        ("r:a.py", "from b import g\ndef f(): g()\n"),
        ("r:b.py", "import a\ndef g(): a.f()\n"),
        ("r:c.txt", ""),
    ];
    let mut reversed = tree;
    reversed.reverse();
    let (x, y) = (graph(&tree), graph(&reversed));
    assert_eq!(x.nodes, y.nodes);
    assert_eq!(x.edges, y.edges);
}

#[test]
fn rust_crates_without_a_use_and_under_another_name() {
    let g = graph(&[
        ("r:Cargo.toml", "[workspace.dependencies]\nshort = { package = \"long-name\" }\n"),
        ("r:dep/Cargo.toml", "[package]\nname = \"dep\"\n"),
        ("r:dep/src/lib.rs", "pub fn work() {}\npub mod deep { pub fn dig() {} }\n"),
        (
            "r:app/Cargo.toml",
            "[package]\nname = \"app\"\n[dependencies]\ndep = { path = \"../dep\" }\nother = { package = \"dep\" }\nshort.workspace = true\njson = { package = \"serde_json\" }\n",
        ),
        (
            "r:app/src/main.rs",
            "use other::deep::dig;\nfn main() { dep::work(); dig(); other::work(); }\nfn ext() { json::to_string(1); short::x(); app::own(); }\n",
        ),
        ("r:app/src/lib.rs", "pub fn own() {}\n"),
        ("r:loose/Cargo.toml", "[package]\nname = \"loose\"\n"),
        ("r:loose/src/lib.rs", "fn no() { dep::work(); }\n"),
    ]);
    has(
        &g,
        &[
            "r:app/src/main.rs::main -calls> r:dep/src/lib.rs::work",
            "r:app/src/main.rs::main -calls> r:dep/src/lib.rs::deep.dig",
            "r:app/src/main.rs -imports> r:dep/src/lib.rs",
            "r:app/src/main.rs::ext -calls> ext/crates:serde_json",
            "r:app/src/main.rs::ext -calls> ext/crates:long_name",
            "r:app/src/main.rs::ext -calls> r:app/src/lib.rs::own",
        ],
    );
    let all = edges(&g);
    assert!(!all.iter().any(|e| e.contains("loose/src")), "not in its manifest: {all:?}");
    assert!(!all.iter().any(|e| e.contains("ext/crates:short") || e.contains("crates:json")));
}

#[test]
fn go_packages_are_called_what_they_call_themselves() {
    let g = graph(&[
        ("r:go.mod", "module a.b/c\n"),
        ("r:go-yaml/y.go", "package yaml\nfunc Load() {}\n"),
        ("r:go-yaml/y_test.go", "package yaml_test\n"),
        ("r:json/j.go", "package fast\nfunc Load() {}\n"),
        (
            "r:main.go",
            "package main\nimport (\n\t\"a.b/c/go-yaml\"\n\t\"a.b/c/json\"\n)\nfunc main() { yaml.Load(); fast.Load() }\n",
        ),
        ("r:x/x.go", "package x\nimport json \"a.b/c/json\"\nfunc X() { json.Load() }\n"),
    ]);
    has(
        &g,
        &[
            "r:main.go::main -calls> r:go-yaml/y.go::Load",
            "r:main.go::main -calls> r:json/j.go::Load",
            "r:x/x.go::X -calls> r:json/j.go::Load",
        ],
    );
}

#[test]
fn go_packages_in_one_directory_are_kept_apart() {
    let g = graph(&[
        ("r:go.mod", "module a.b/c\n"),
        (
            "r:p/a_test.go",
            "package p_test\nimport \"a.b/c/p\"\nfunc Encode() {}\nfunc TestIt() { p.Encode(); Encode() }\n",
        ),
        ("r:p/b_gen.go", "package main\nfunc Encode() {}\nfunc main() { Encode() }\n"),
        ("r:p/c_test.go", "package p\nfunc TestInside() { Encode() }\n"),
        ("r:p/z.go", "package p\nfunc Encode() {}\n"),
        ("r:main.go", "package main\nimport \"a.b/c/p\"\nfunc main() { p.Encode() }\n"),
    ]);
    let calls: Vec<String> = edges(&g).into_iter().filter(|e| e.contains("-calls>")).collect();
    assert_eq!(
        calls,
        [
            "r:main.go::main -calls> r:p/z.go::Encode",
            "r:p/a_test.go::TestIt -calls> r:p/a_test.go::Encode",
            "r:p/a_test.go::TestIt -calls> r:p/z.go::Encode",
            "r:p/b_gen.go::main -calls> r:p/b_gen.go::Encode",
            "r:p/c_test.go::TestInside -calls> r:p/z.go::Encode",
        ]
    );
}

#[test]
fn an_import_inside_a_function_stays_there() {
    let g = graph(&[
        ("r:a.py", "def load(): pass\n"),
        ("r:b.py", "def load(): pass\n"),
        (
            "r:use.py",
            "def one():\n    from a import load\n    load()\n\ndef two():\n    from b import load\n    load()\n\ndef three():\n    load()\n",
        ),
        ("r:Cargo.toml", "[package]\nname = \"k\"\n"),
        (
            "r:src/lib.rs",
            "mod m { pub fn go() {} }\nfn a() { use crate::m::go; go() }\nfn b() { go() }\nfn c() { use m::*; go() }\n",
        ),
    ]);
    has(
        &g,
        &[
            "r:use.py::one -calls> r:a.py::load",
            "r:use.py::two -calls> r:b.py::load",
            "r:use.py -imports> r:a.py",
            "r:src/lib.rs::a -calls> r:src/lib.rs::m.go",
            "r:src/lib.rs::c -calls> r:src/lib.rs::m.go",
        ],
    );
    let all = edges(&g);
    assert!(!all.iter().any(|e| e.contains("::three") || e.contains("lib.rs::b ")), "{all:?}");
}

#[test]
fn methods_written_above_their_type_belong_to_it() {
    let g = graph(&[
        ("r:t.go", "package p\nfunc (t *T) A() { t.B() }\nfunc (t *T) B() {}\ntype T struct{}\n"),
        ("r:l.rs", "impl S { fn a(&self) { self.b() } fn b(&self) {} }\nstruct S;\n"),
    ]);
    has(&g, &["r:t.go::T.A -calls> r:t.go::T.B", "r:l.rs::S.a -calls> r:l.rs::S.b"]);
    for (method, ty) in [("r:t.go::T.A", "r:t.go::T"), ("r:l.rs::S.b", "r:l.rs::S")] {
        assert_eq!(g.node(g.find(method).unwrap()).parent, g.find(ty), "{method}");
    }
}

#[test]
fn go_imports_with_the_same_last_element_do_not_displace_each_other() {
    let g = graph(&[
        ("r:a/go.mod", "module a.example\n"),
        ("r:a/foo/x.go", "package left\nfunc Run() {}\n"),
        ("r:b/go.mod", "module b.example\n"),
        ("r:b/foo/x.go", "package right\nfunc Run() {}\n"),
        ("r:go.mod", "module m\n"),
        (
            "r:main.go",
            "package main\nimport (\n\"a.example/foo\"\n\"b.example/foo\"\n)\nfunc one() { left.Run() }\nfunc two() { right.Run() }\n",
        ),
    ]);
    has(
        &g,
        &["r:main.go::one -calls> r:a/foo/x.go::Run", "r:main.go::two -calls> r:b/foo/x.go::Run"],
    );
}

#[test]
fn a_python_stub_does_not_hide_its_implementation() {
    let user = ("r:use.py", "import util\ndef go(): util.run()\n");
    let stub = ("r:util.pyi", "def run() -> None: ...\n");
    let g = graph(&[("r:util.py", "def run(): pass\n"), stub, user]);
    has(&g, &["r:use.py::go -calls> r:util.py::run"]);
    has(&graph(&[stub, user]), &["r:use.py::go -calls> r:util.pyi::run"]);
}

#[test]
fn a_file_name_cannot_pass_for_a_symbol() {
    let g = graph(&[("r:a.py", "def f(): pass\n"), ("r:a.py::f", "text"), ("r:a.py%3A%3Af", "")]);
    let paths: Vec<_> = g.nodes.iter().map(|n| (n.path.as_str(), n.qual.as_str())).collect();
    for node in [("a.py", "f"), ("a.py::f", ""), ("a.py%3A%3Af", "")] {
        assert!(paths.contains(&node), "{paths:?}");
    }
}
