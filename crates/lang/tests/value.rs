//! Links that depend on what a value is.

mod common;

use common::{edges, graph, has, lacks};

#[test]
fn go_values() {
    let g = graph(&[
        ("r:go.mod", "module x\n"),
        (
            "r:store/store.go",
            "package store\n\ntype Store struct{ log *Log }\ntype Log struct{}\n\nfunc (l *Log) Write() {}\nfunc (s *Store) Log() *Log { return s.log }\nfunc (s *Store) Close() error { return nil }\nfunc Open(p string) (*Store, error) { return nil, nil }\nvar Default = &Store{}\n",
        ),
        (
            "r:main.go",
            "package main\n\nimport \"x/store\"\n\ntype app struct {\n\tdb    *store.Store\n\tby    map[string]*store.Log\n\t*store.Log\n}\n\nfunc (a *app) field() { a.db.Close() }\nfunc (a *app) embedded() { a.Write() }\nfunc (a *app) ranged() {\n\tfor _, l := range a.by {\n\t\tl.Write()\n\t}\n}\nfunc result() {\n\ts, err := store.Open(\"p\")\n\t_ = err\n\ts.Log().Write()\n}\nfunc global() { store.Default.Close() }\nfunc parameter(l store.Log) { l.Write() }\nfunc unknown(x interface{ Close() error }) { x.Close() }\n",
        ),
    ]);
    has(
        &g,
        &[
            "r:main.go::app.field -calls> r:store/store.go::Store.Close",
            "r:main.go::app.embedded -calls> r:store/store.go::Log.Write",
            "r:main.go::app.ranged -calls> r:store/store.go::Log.Write",
            "r:main.go::result -calls> r:store/store.go::Store.Log",
            "r:main.go::result -calls> r:store/store.go::Log.Write",
            "r:main.go::global -calls> r:store/store.go::Store.Close",
            "r:main.go::parameter -calls> r:store/store.go::Log.Write",
        ],
    );
    // Only one method in sight is called `Close`, which makes it likely and no more than that.
    lacks(&g, "r:main.go::unknown -calls");
}

#[test]
fn go_types_have_the_interfaces_that_their_methods_add_up_to() {
    let g = graph(&[
        ("r:go.mod", "module x\n"),
        (
            "r:a.go",
            "package x\n\nimport \"context\"\n\ntype Runner interface {\n\tRun(ctx context.Context, n int) error\n\tStop()\n}\n\ntype good struct{}\n\nfunc (g *good) Run(c context.Context, times int) error { return nil }\nfunc (g *good) Stop() {}\n\ntype half struct{}\n\nfunc (h half) Stop() {}\n\ntype other struct{}\n\nfunc (o other) Run(c context.Context, times string) error { return nil }\nfunc (o other) Stop() {}\n",
        ),
    ]);
    has(
        &g,
        &[
            "r:a.go::good -implements/inferred> r:a.go::Runner",
            "r:a.go::good.Run -implements/inferred> r:a.go::Runner.Run",
        ],
    );
    lacks(&g, "half -implements");
    lacks(&g, "other -implements");
}

#[test]
fn python_values() {
    let g = graph(&[
        (
            "r:app/store.py",
            "class Log:\n    def write(self): pass\n\nclass Store:\n    log: Log\n    def __init__(self, path):\n        self.path = path\n    def __enter__(self):\n        return self\n    def close(self): pass\n    @property\n    def tail(self) -> Log: ...\n    @classmethod\n    def open(cls, p) -> 'Store': ...\n",
        ),
        ("r:app/__init__.py", ""),
        (
            "r:app/main.py",
            "from typing import Optional\nfrom app.store import Store\n\nSHARED = Store('x')\n\nclass App:\n    def __init__(self, db: Store):\n        self.db = db\n    def field(self):\n        self.db.close()\n    def through(self):\n        self.db.tail.write()\n    def reads(self):\n        return self.db.tail\n\ndef made():\n    s = Store('p')\n    s.log.write()\n\ndef opened():\n    with Store.open('p') as s:\n        s.close()\n\ndef shared():\n    SHARED.close()\n\ndef maybe(s: Optional[Store] = None):\n    s.close()\n\ndef many(all: list[Store]):\n    for s in all:\n        s.close()\n",
        ),
    ]);
    has(
        &g,
        &[
            "r:app/main.py::App.field -calls> r:app/store.py::Store.close",
            "r:app/main.py::App.through -calls> r:app/store.py::Log.write",
            "r:app/main.py::App.reads -references> r:app/store.py::Store.tail",
            "r:app/main.py::made -calls> r:app/store.py::Log.write",
            "r:app/main.py::opened -calls> r:app/store.py::Store.close",
            "r:app/main.py::shared -calls> r:app/store.py::Store.close",
            "r:app/main.py::maybe -calls> r:app/store.py::Store.close",
            "r:app/main.py::many -calls> r:app/store.py::Store.close",
        ],
    );
}

#[test]
fn a_variable_that_is_given_two_things_is_neither() {
    let g = graph(&[(
        "r:m.py",
        "class A:\n    def go_far(self): pass\n\nclass B:\n    def go_far(self): pass\n\ndef f(x):\n    v = A()\n    if x:\n        v = B()\n    v.go_far()\n",
    )]);
    lacks(&g, "f -calls> r:m.py::A.go_far");
    lacks(&g, "f -calls> r:m.py::B.go_far");
}

#[test]
fn rust_values() {
    let g = graph(&[
        ("r:Cargo.toml", "[package]\nname = \"x\"\n"),
        (
            "r:src/lib.rs",
            "pub mod store;\nuse store::{Log, Store};\nuse std::sync::Arc;\n\npub struct App { db: Arc<Store>, close: bool }\n\nimpl App {\n    fn field(&self) { self.db.close(); }\n    fn close(&self) {}\n    fn reads(&self) -> bool { self.close }\n}\n\nfn result() -> Option<()> {\n    let s = Store::open()?;\n    s.log().write();\n    None\n}\n\nfn bound<T: store::Sink>(t: &T) { t.flush_all(); }\nfn dynamic(t: Box<dyn store::Sink>) { t.flush_all(); }\nfn slice(all: &[Log]) { for l in all { l.write(); } }\n\n#[cfg(store)]\nfn gated() {}\n",
        ),
        (
            "r:src/store.rs",
            "pub struct Log;\nimpl Log { pub fn write(&self) {} }\npub struct Store { log: Log }\nimpl Store {\n    pub fn open() -> Option<Self> { None }\n    pub fn log(&self) -> &Log { &self.log }\n    pub fn close(&self) {}\n}\npub trait Sink { fn flush_all(&self); }\nimpl Sink for Log { fn flush_all(&self) {} }\n",
        ),
    ]);
    has(
        &g,
        &[
            "r:src/lib.rs::App.field -calls> r:src/store.rs::Store.close",
            "r:src/lib.rs::result -calls> r:src/store.rs::Store.log",
            "r:src/lib.rs::result -calls> r:src/store.rs::Log.write",
            "r:src/lib.rs::bound -calls> r:src/store.rs::Sink.flush_all",
            "r:src/lib.rs::dynamic -calls> r:src/store.rs::Sink.flush_all",
            "r:src/lib.rs::slice -calls> r:src/store.rs::Log.write",
            "r:src/store.rs::<Log as Sink>.flush_all -implements> r:src/store.rs::Sink.flush_all",
        ],
    );
    // A field and a method can share a name.
    lacks(&g, "App.reads -references> r:src/lib.rs::App.close");
    lacks(&g, "gated -");
}

#[test]
fn one_rust_name_for_several_things() {
    let g = graph(&[
        ("r:a/Cargo.toml", "[package]\nname = \"a\"\n[dependencies]\na-macros = \"1\"\n"),
        (
            "r:a/src/lib.rs",
            "mod t;\npub use t::Load;\npub use a_macros::Load;\n\npub struct S;\nimpl Load for S {}\n",
        ),
        ("r:a/src/t.rs", "pub trait Load {}\n"),
        ("r:a-macros/Cargo.toml", "[package]\nname = \"a-macros\"\n"),
        (
            "r:a-macros/src/lib.rs",
            "mod load;\nuse Kind::Load;\nenum Kind { Load }\npub fn load() { load::expand(); }\n",
        ),
        ("r:a-macros/src/load.rs", "pub fn expand() {}\n"),
    ]);
    has(
        &g,
        &[
            "r:a/src/lib.rs::S -implements> r:a/src/t.rs::Load",
            "r:a-macros/src/lib.rs::load -calls> r:a-macros/src/load.rs::expand",
        ],
    );
}

#[test]
fn each_rust_test_is_a_crate_of_its_own() {
    let g = graph(&[
        ("r:Cargo.toml", "[package]\nname = \"x\"\n"),
        ("r:src/lib.rs", ""),
        (
            "r:tests/a.rs",
            "mod helper { pub fn make() {} }\nmod common;\n#[test]\nfn t() { helper::make(); common::deep::down(); }\n",
        ),
        ("r:tests/b.rs", "mod helper { pub fn make() {} }\n#[test]\nfn t() { helper::make(); }\n"),
        ("r:tests/common/mod.rs", "pub mod deep;\n"),
        ("r:tests/common/deep.rs", "pub fn down() {}\n"),
    ]);
    has(
        &g,
        &[
            "r:tests/a.rs::t -calls> r:tests/a.rs::helper.make",
            "r:tests/a.rs::t -calls> r:tests/common/deep.rs::down",
            "r:tests/b.rs::t -calls> r:tests/b.rs::helper.make",
        ],
    );
}

#[test]
fn typescript_modules() {
    let g = graph(&[
        (
            "r:package.json",
            r#"{"name":"root","dependencies":{"zod":"^3"},"workspaces":["packages/*"]}"#,
        ),
        (
            "r:package-lock.json",
            r#"{"packages":{"node_modules/zod":{"version":"3.1.0"},"node_modules/express":{"version":"4.0.0"}}}"#,
        ),
        (
            "r:tsconfig.json",
            "{ // comments are fine\n \"compilerOptions\": {\"paths\": {\"@/*\": [\"./src/*\"]}},}",
        ),
        ("r:packages/core/package.json", r#"{"name":"@x/core"}"#),
        (
            "r:packages/core/src/index.ts",
            "export * from './run.js';\nexport { hidden as shown } from './more';\nexport { default as Main } from './main';\n",
        ),
        (
            "r:packages/core/src/run.ts",
            "import { stop } from './more';\nexport function run() { stop(); }\nfunction helper() {}\nexport type Client = string;\n",
        ),
        (
            "r:packages/core/src/more.ts",
            "export const hidden = () => 1;\nexport function stop() {}\n",
        ),
        ("r:packages/core/src/main.ts", "export default class Main { start() {} }\n"),
        // Named after what it shows. Nobody else means it by that.
        ("r:samples/express/package.json", r#"{"name":"express"}"#),
        ("r:samples/express/index.ts", "export const x = 1;\n"),
        (
            "r:src/util.ts",
            "export default function () { return 1 }\nexport const load = async () => 2;\n",
        ),
        (
            "r:src/app.tsx",
            "import { run, shown, Main, stop } from '@x/core';\nimport * as util from '@/util';\nimport { z } from 'zod';\nimport express from 'express';\nimport fs from 'node:fs';\n\nexport function App() {\n  run(); shown(); util.load();\n  new Main().start();\n  z.string(); express(); fs.readFileSync('x');\n  stop();\n  return <Widget name=\"a\" />;\n}\nconst Widget = () => <div/>;\n",
        ),
        (
            "r:old.js",
            "const { load } = require('./src/util');\nmodule.exports = function go() { load(); };\n",
        ),
    ]);
    has(
        &g,
        &[
            "r:src/app.tsx::App -calls> r:packages/core/src/run.ts::run",
            "r:src/app.tsx::App -calls> r:packages/core/src/more.ts::hidden",
            "r:src/app.tsx::App -calls> r:packages/core/src/main.ts::Main.start",
            "r:src/app.tsx::App -calls> r:src/util.ts::load",
            "r:src/app.tsx::App -calls/lockfile> ext/npm:zod",
            "r:src/app.tsx::App -calls> r:src/app.tsx::Widget",
            "r:src/app.tsx -imports/lockfile> ext/npm:zod",
        ],
    );
    // `run.ts` imports `stop` for itself, and `export *` does not pass that on.
    lacks(&g, "App -calls> r:packages/core/src/more.ts::stop");
    lacks(&g, "samples/express/index.ts\n");
    assert!(!edges(&g).iter().any(|e| e.starts_with("r:src/app.tsx") && e.contains("samples")));
}

#[test]
fn typescript_values() {
    let g = graph(&[
        (
            "r:store.ts",
            "export interface Sink { write(x: string): void }\nexport class Log implements Sink {\n  write(x: string): void;\n  write(x: number): void;\n  write(x: any) {}\n}\nexport class Store {\n  constructor(private readonly log: Log, public name = 'x') {}\n  get tail(): Log { return this.log; }\n  close() { this.log.write('bye'); }\n  static open(p: string): Promise<Store> { throw 0; }\n}\nexport const api = { fetch() { return new Store(null!); } };\nexport type State = { open: boolean };\nexport const State = { close() {} };\n",
        ),
        (
            "r:app.ts",
            "import { api, Log, Sink, State, Store } from './store';\n\nexport class App extends Store {\n  private sinks: Sink[] = [];\n  field() { for (const s of this.sinks) s.write('a'); }\n  inherited() { super.close(); this.tail.write('b'); }\n  reads() { return this.tail; }\n}\nexport async function awaited() {\n  const s = await Store.open('p');\n  s.close();\n}\nexport const made = () => api.fetch().close();\nexport function typed(s: State) { State.close(); }\ntype Props = { log: Log };\nexport function narrowed({ log }: Props, other?: Store) {\n  log.write('c');\n  other?.close();\n}\n",
        ),
    ]);
    has(
        &g,
        &[
            "r:store.ts::Store.close -calls> r:store.ts::Log.write",
            "r:store.ts::Log -implements> r:store.ts::Sink",
            "r:store.ts::Log.write -implements> r:store.ts::Sink.write",
            "r:app.ts::App.field -calls> r:store.ts::Sink.write",
            "r:app.ts::App.inherited -calls> r:store.ts::Store.close",
            "r:app.ts::App.inherited -calls> r:store.ts::Log.write",
            "r:app.ts::App.reads -references> r:store.ts::Store.tail",
            "r:app.ts::awaited -calls> r:store.ts::Store.open",
            "r:app.ts::awaited -calls> r:store.ts::Store.close",
            "r:app.ts::made -calls> r:store.ts::api.fetch",
            "r:app.ts::made -calls> r:store.ts::Store.close",
            "r:app.ts::typed -calls> r:store.ts::State#2.close",
            "r:app.ts::narrowed -calls> r:store.ts::Log.write",
            "r:app.ts::narrowed -calls> r:store.ts::Store.close",
        ],
    );
}

#[test]
fn tangled_types_and_modules_end() {
    // Every class extends the two after it, around in a circle, and none has what is looked for.
    let class = |i: usize| {
        let (a, b) = ((i + 1) % 40, (i + 2) % 40);
        format!("export interface C{i} extends C{a}, C{b} {{ own{i}(): C{a} }}\n")
    };
    let classes: String = (0..40).map(class).collect();
    let mut files = vec![
        ("r:types.ts".to_string(), classes),
        ("r:main.ts".to_string(), "import { C0, missing } from './m0';\nexport function f(c: C0) { c.nothing(); c.own7().own9(); missing(); }\n".to_string()),
    ];
    for i in 0..40 {
        let globs = (0..40).map(|j| format!("export * from './m{j}';\n")).collect::<String>();
        files.push((
            format!("r:m{i}.ts"),
            globs + if i == 39 { "export * from './types';\n" } else { "" },
        ));
    }
    files.push(("r:Cargo.toml".into(), "[package]\nname = \"x\"\n".into()));
    let mods: String = (0..40).map(|i| format!("pub mod n{i};\n")).collect();
    files.push(("r:src/lib.rs".into(), mods + "pub fn deep() {}\n"));
    for i in 0..40 {
        let globs: String = (0..40).map(|j| format!("use super::n{j}::*;\n")).collect();
        let own = "use super::*;\npub fn go() { deep(); nowhere(); }\n";
        files.push((format!("r:src/n{i}.rs"), globs + own));
    }
    files.push((
        "r:odd.py".into(),
        "class A(A.B): pass\nclass B(A.C): pass\nclass C(B, A): pass\ndef f(): A().far()\n".into(),
    ));
    let tree: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let g = graph(&tree);
    has(
        &g,
        &[
            "r:src/n3.rs::go -calls> r:src/lib.rs::deep",
            "r:main.ts::f -calls> r:types.ts::C7.own7",
            "r:main.ts::f -calls> r:types.ts::C9.own9",
        ],
    );
}
