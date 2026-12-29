use cgraph_core::graph::NodeKind;
use cgraph_lang::outline::{Detail, Language, Outline, RefKind, Symbol, outline};

fn parse(language: Language, source: &str) -> Outline {
    outline(language, source.as_bytes(), Detail::Full).unwrap()
}

fn quals(o: &Outline) -> Vec<&str> {
    o.symbols.iter().skip(1).map(|s| s.qual.as_str()).collect()
}

fn get<'a>(o: &'a Outline, qual: &str) -> &'a Symbol {
    o.symbols.iter().find(|s| s.qual == qual).unwrap_or_else(|| panic!("{qual} in {:?}", quals(o)))
}

fn refs(o: &Outline, qual: &str) -> Vec<String> {
    get(o, qual)
        .refs
        .iter()
        .map(|r| match r.kind {
            RefKind::Use => r.path.clone(),
            RefKind::Call => format!("{}()", r.path),
            RefKind::Implements => format!("impl {}", r.path),
        })
        .collect()
}

fn imports(o: &Outline) -> Vec<(&str, &str)> {
    o.imports.iter().map(|i| (i.path.as_str(), i.binds.as_str())).collect()
}

const PY: &str = r#"
import os.path as p, sys
import a.b
from ..x import (y as z, w)
from . import *

@dec(1)
class A(B, m.C, metaclass=M):
    """doc"""
    x: int = 1

    @property
    def f(self, a, *b, c: T=3, **k) -> R:
        for i, j in q:
            a.b.c(i)(d).e(k=1)
        v = self.g()
        helper(v)
        return [n for n in v]

if TYPE_CHECKING:
    def later(): pass
"#;

#[test]
fn python() {
    let o = parse(Language::Python, PY);
    assert_eq!(quals(&o), ["A", "A.f", "later"]);
    assert_eq!(get(&o, "A.f").kind, NodeKind::Method);
    assert_eq!(refs(&o, "A"), ["impl B", "M", "dec()", "int", "impl m.C"]);
    assert_eq!(
        refs(&o, "A.f"),
        [".c()", ".e()", "R", "T", "d", "helper()", "property", "q", "self.g()"]
    );
    assert_eq!(
        imports(&o),
        [
            ("os.path", "p"),
            ("sys", "sys"),
            ("a", "a"),
            ("a.b", ""),
            ("..x.y", "z"),
            ("..x.w", "w"),
            (".", "*")
        ]
    );
}

const GO: &str = r#"package m
import ( "fmt"; q "a.b/c"; "d.e/f/v2"; _ "g" )
type (
  S struct { a int; Base }
  I interface { F() }
)
type A = B
const ( X, Y = 1, 2 )
func init() {}
func init() {}
func (s *S[T]) Run(a, b int, c ...q.T) (r error) {
	x, y := s.a.Foo(1), q.New()
	for i := range x { fmt.Println(i, y) }
	s.stop()
	return help(a)
}
"#;

#[test]
fn go() {
    let o = parse(Language::Go, GO);
    assert_eq!(quals(&o), ["S", "I", "I.F", "A", "X", "init", "init#2", "S.Run"]);
    assert_eq!(o.package.as_deref(), Some("m"));
    let run = get(&o, "S.Run");
    assert_eq!((run.kind, run.parent, run.owner.as_deref()), (NodeKind::Method, 1, Some("S")));
    assert_eq!(
        refs(&o, "S.Run"),
        [
            ".Foo()",
            "S",
            "T",
            "error",
            "fmt.Println()",
            "help()",
            "int",
            "q.New()",
            "q.T",
            "self.stop()"
        ]
    );
    assert_eq!(imports(&o), [("fmt", "fmt"), ("a.b/c", "q"), ("d.e/f/v2", "f"), ("g", "")]);
}

const RS: &str = r#"
use a::{b as c, self, d::*};
pub use crate::k::L;
#[derive(Clone)]
struct S<T>(T);
impl<T> Tr<T> for S<T> where T: X {
    const Q: u8 = 1;
    fn f(&self, (a, b): (u8, m::N)) -> Self {
        let Some(x) = self.g().h() else { return };
        match x { P::Q { r, s: t } => r, MAX => 1 };
        Self::z(|v| v);
        println!("{}", a::b(x), self.y(1), w.len());
        foo::<u8>(b);
    }
}
impl From<A> for S<A> { fn from(a: A) -> Self { S(a) } }
impl From<B> for S<B> { fn from(b: B) -> Self { S(b) } }
trait U: V { fn s(&self); }
mod t { use super::*; fn inner() {} }
macro_rules! mm { () => {} }
"#;

#[test]
fn rust() {
    let o = parse(Language::Rust, RS);
    assert_eq!(
        quals(&o),
        [
            "S",
            "<S as Tr<T>>.Q",
            "<S as Tr<T>>.f",
            "<S as From<A>>.from",
            "<S as From<B>>.from",
            "U",
            "U.s",
            "t",
            "t.inner",
            "mm"
        ]
    );
    assert_eq!(get(&o, "<S as Tr<T>>.f").parent, 1);
    let f = refs(&o, "<S as Tr<T>>.f");
    for want in [
        "MAX",
        "P.Q",
        "Some",
        "a.b()",
        "foo()",
        "m.N",
        "println()",
        "self.y()",
        "self.z()",
        ".len()",
    ] {
        assert!(f.iter().any(|r| r == want), "{want} missing from {f:?}");
    }
    assert!(
        !f.iter().any(|r| r == "x" || r == "t" || r == "v" || r == "b"),
        "locals leaked: {f:?}"
    );
    assert_eq!(refs(&o, "S").iter().filter(|r| r.starts_with("impl")).count(), 2);
    assert!(refs(&o, "U").contains(&"impl V".to_string()));
    assert_eq!(
        imports(&o),
        [("a.b", "c"), ("a", "a"), ("a.d", "*"), ("crate.k.L", "L"), ("super", "*")]
    );
    assert_eq!(o.imports[4].module, "t");
}

/// (qual, hash) pairs that differ between two versions of a file.
fn changed(language: Language, a: &str, b: &str) -> Vec<String> {
    let (a, b) = (parse(language, a), parse(language, b));
    assert_eq!(quals(&a), quals(&b));
    a.symbols
        .iter()
        .zip(&b.symbols)
        .filter(|(x, y)| x.hash != y.hash)
        .map(|(x, _)| x.qual.clone())
        .collect()
}

const TS: &str = "#!/usr/bin/env node
import React, { useState as state, type Kind } from 'react';
import * as path from 'node:path';
export * from './other';
export { state as again };

/** A store. */
export abstract class Store<T> extends Base<T> implements Sink {
  static #count = 0;
  items: Map<string, T> = new Map();
  constructor(private log: Log) { super(); }
  get size(): number { return this.items.size; }
  load(id: string): T;
  load(id: string, or?: T): T { return this.items.get(id) ?? or!; }
  save = async (x: T) => { this.log.write(x); };
  abstract close(): void;
}

export interface Sink { write(x: string): void; label: string }
export type Id = string | number;
export enum Level { Low, High }
export namespace Deep { export function inner() { helper(); } }

const helper = (x: number) => x + LIMIT;
export const LIMIT = 3;
export default function App({ items }: Props) {
  const [open, setOpen] = state(false);
  return <Row onClick={() => setOpen(!open)}>{items.map(row)}</Row>;
}
function row() {}
";

#[test]
fn typescript() {
    let o = parse(Language::Tsx, TS);
    assert!(!o.recovered);
    assert_eq!(
        quals(&o),
        [
            "Store",
            "Store.constructor",
            "Store.size",
            "Store.load",
            "Store.save",
            "Store.close",
            "Sink",
            "Sink.write",
            "Id",
            "Level",
            "Deep",
            "Deep.inner",
            "helper",
            "LIMIT",
            "App",
            "row",
        ]
    );
    // Overloads are part of what they describe.
    let load = get(&o, "Store.load");
    assert_eq!((load.start, load.end), (13, 14));
    assert_eq!(get(&o, "Store").kind, NodeKind::Type);
    assert_eq!(get(&o, "Sink").kind, NodeKind::Interface);
    assert!(get(&o, "App").exported && !get(&o, "row").exported);
    assert!(refs(&o, "Store").contains(&"impl Base".to_string()), "{:?}", refs(&o, "Store"));
    let app = refs(&o, "App");
    assert!(app.contains(&"Row()".to_string()), "{app:?}");
    assert!(!app.iter().any(|r| r.starts_with("setOpen") || r.starts_with("open")), "{app:?}");
    assert_eq!(
        imports(&o),
        [
            ("react", "React"),
            ("react", "state"),
            ("react", "Kind"),
            ("node:path", "path"),
            ("./other", "*"),
            ("", "again"),
            ("", "default"),
        ]
    );
}

#[test]
fn minified_scripts_are_not_source() {
    let source = format!("var a={};{}", 1, "function b(c){return c}".repeat(4000));
    assert!(outline(Language::JavaScript, source.as_bytes(), Detail::Full).is_none());
}

#[test]
fn formatting_and_comments_are_invisible() {
    let none: [&str; 0] = [];
    assert_eq!(
        changed(
            Language::Python,
            "def f(a, b):\n  return g(a, b)\n",
            "# note\ndef f(\n    a,\n    b,\n):\n    \"\"\"Docs.\"\"\"\n    # why\n    return g(\n        a,\n        b,\n    )\n",
        ),
        none
    );
    assert_eq!(
        changed(
            Language::Rust,
            "fn f(a: u8, b: u8) { g(a, b) }",
            "/// Docs\nfn f(\n    a: u8,\n    b: u8,\n) {\n    // why\n    g(a, b)\n}\n",
        ),
        none
    );
    assert_eq!(
        changed(
            Language::Go,
            "package m\nfunc f(a int) { g(a); h(a) }\n",
            "package m\n\n// Docs\nfunc f(a int) {\n\tg(a) // why\n\th(a)\n}\n",
        ),
        none
    );
    assert_eq!(
        changed(
            Language::TypeScript,
            "function f(a: number) { return g(a, 1); }",
            "/** Docs */\nfunction f(\n  a: number,\n) {\n  // why\n  return g(a, 1);\n}\n",
        ),
        none
    );
}

#[test]
fn structure_is_not() {
    // Same tokens, different nesting: only indentation moved.
    assert_eq!(
        changed(
            Language::Python,
            "def f():\n  if a:\n    b()\n    c()\n",
            "def f():\n  if a:\n    b()\n  c()\n"
        ),
        ["f"]
    );
    assert_eq!(changed(Language::Rust, "fn f() { 1 }", "fn f() { 2 }"), ["f"]);
    assert_eq!(changed(Language::Rust, "struct S;", "#[derive(Clone)] struct S;"), ["S"]);
}

#[test]
fn edits_land_on_the_innermost_symbol() {
    assert_eq!(
        changed(
            Language::Python,
            "class A:\n  def f(self): return 1\n",
            "class A:\n  def f(self): return 2\n"
        ),
        ["A.f"]
    );
    assert_eq!(
        changed(
            Language::Go,
            "package m\nimport \"a\"\nfunc f(){}",
            "package m\nimport \"b\"\nfunc f(){}"
        ),
        [""]
    );
}

#[test]
fn a_new_sibling_does_not_touch_its_container() {
    let same = |language, a: &str, b: &str, qual: &str| {
        assert_eq!(get(&parse(language, a), qual).hash, get(&parse(language, b), qual).hash, "{b}");
    };
    same(Language::Python, "class A:\n  x = 1\n", "class A:\n  x = 1\n  def f(self): pass\n", "A");
    same(Language::Rust, "fn a() {}", "fn a() {}\n#[test]\nfn b() {}", "");
    same(
        Language::Go,
        "package m\nfunc a() {}",
        "package m\ntype T int\nconst (\n A = 1\n)\nfunc a() {}",
        "",
    );
}

#[test]
fn hash_survives_a_rename_but_not_an_edit() {
    let hash = |src: &str| parse(Language::Go, src).symbols[1].hash;
    assert_eq!(hash("package m\nfunc a() { x() }"), hash("package z\nfunc b() { x() }"));
    assert_ne!(hash("package m\nfunc a() { x() }"), hash("package m\nfunc a() { y() }"));
}

#[test]
fn hostile_input_is_survivable() {
    assert!(outline(Language::Rust, b"\xff\xfe", Detail::Full).is_none());
    assert!(outline(Language::Rust, b"fn a() {\0}", Detail::Full).is_none());
    assert!(outline(Language::Go, &vec![b' '; 2 << 20], Detail::Full).is_none());
    let deep = format!("x = {}1{}\n", "(".repeat(50_000), ")".repeat(50_000));
    outline(Language::Python, deep.as_bytes(), Detail::Full);
    let deep = format!("fn f() {{ m!{}{} }}", "(".repeat(20_000), ")".repeat(20_000));
    outline(Language::Rust, deep.as_bytes(), Detail::Full);
    let deep = format!("const x = {}1{};", "[".repeat(50_000), "]".repeat(50_000));
    outline(Language::TypeScript, deep.as_bytes(), Detail::Full);
    let deep = format!("{}{}", "function f() {".repeat(5_000), "}".repeat(5_000));
    outline(Language::TypeScript, deep.as_bytes(), Detail::Full);
    let o = parse(Language::Python, "def ok(): pass\ndef broken(:\n  x = \ndef also_ok(): pass\n");
    assert!(o.recovered);
    assert!(quals(&o).contains(&"ok"));
}

#[test]
fn generated_files_are_marked() {
    assert!(parse(Language::Go, "// Code generated by x. DO NOT EDIT.\npackage m\n").generated);
    assert!(!parse(Language::Go, "package m\n// about generated code\n").generated);
}

#[test]
fn an_f_string_runs_code_and_a_docstring_does_not() {
    let hash = |statement: &str| {
        let o = parse(Language::Python, &format!("def f():\n    {statement}\n    return 1\n"));
        (get(&o, "f").hash, refs(&o, "f"))
    };
    assert_eq!(hash("'one'"), hash("'two'"));
    assert_eq!(hash("f'one'"), hash("'two'"));
    assert_ne!(hash("f'{charge()}'").0, hash("f'{refund()}'").0);
    assert_eq!(hash("f'{charge()}'").1, ["charge()"]);
}

#[test]
fn every_character_of_a_string_counts() {
    let cases = [
        (Language::Python, "def f():\n    return $\n", "'"),
        (Language::Python, "def f(x):\n    return f$ + g(x)\n", "'"),
        (Language::Go, "package p\nfunc f() string { return $ }\n", "\""),
        (Language::Go, "package p\nfunc f() string { return $ }\n", "`"),
        (Language::Rust, "fn f() -> &'static str { $ }\n", "\""),
    ];
    for (language, source, quote) in cases {
        let hash = |text: &str| {
            let source = source.replace('$', &format!("{quote}{text}{quote}"));
            get(&parse(language, &source), "f").hash
        };
        for (a, b) in [(" ", "  "), ("", " "), ("a\\nb", "c\\nb"), ("a\\nb", "a\\nc"), (" a", "a")]
        {
            assert_ne!(hash(a), hash(b), "{language:?} {a:?} {b:?}");
        }
    }
}

#[test]
fn a_local_hides_a_name_only_where_it_can_be_seen() {
    // How often the body still calls or uses the outer `h`.
    let rust = [
        ("h(); { let h = 1; g(h); } h();", 2),
        ("let h = h(); g(h);", 1),
        ("if let Some(h) = h() { g(h) } else { h() }", 2),
        ("while let Some(h) = h() { g(h) } h();", 2),
        ("for h in h() { g(h) } h();", 2),
        ("match h() { Some(h) if h > 0 => g(h), _ => h() }", 2),
        ("g(|h| h + 1); h();", 1),
        ("{ let h = 1; g!(h); } g!(h());", 1),
        ("let h = 1; { let h = 2; g(h); } g(h);", 0),
    ];
    let go = [
        ("h(); { h := 1; g(h) }; h()", 2),
        ("h := h(); g(h)", 1),
        ("if h := h(); h { g(h) } else { g(h) }; h()", 2),
        ("for h := h(); h; { g(h) }; h()", 2),
        ("for _, h := range h() { g(h) }; h()", 2),
        ("switch h := h(); h { case 1: g(h) }; h()", 2),
        ("switch { case true: h := 1; g(h); default: h() }", 1),
        ("select { case h := <-h(): g(h) }; h()", 2),
        ("g(func(h int) { g(h) }); h()", 1),
        ("var h = h(); g(h)", 1),
        ("var f func(h int); f(h)", 1),
    ];
    let count = |language, source: &str| -> u32 {
        let o = parse(language, source);
        get(&o, "f").refs.iter().filter(|r| r.path == "h").map(|r| r.count).sum()
    };
    for (body, outer) in rust {
        assert_eq!(count(Language::Rust, &format!("fn f() {{ {body} }}")), outer, "Rust: {body}");
    }
    for (body, outer) in go {
        let source = format!("package p\nfunc f() {{ {body} }}\n");
        assert_eq!(count(Language::Go, &source), outer, "Go: {body}");
    }
    let python = [
        ("h(); h = 1", 0),
        ("(lambda h: h)(1); h()", 1),
        ("(lambda x=h(): x)(1)", 1),
        ("(lambda h=h(): h)(1)", 1),
        ("[h for h in h()]; h()", 2),
        ("{h: 1 for a in h() for h in g(h) if h}; h()", 2),
        ("[(h := a) for a in b]; h()", 0),
        ("with a as h: h()", 0),
    ];
    for (body, outer) in python {
        assert_eq!(count(Language::Python, &format!("def f():\n    {body}\n")), outer, "{body}");
    }
}
