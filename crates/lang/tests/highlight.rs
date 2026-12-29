use cgraph_lang::highlight::{Class, highlight};
use cgraph_lang::outline::Language;

/// The parts of `source` that have a class, each with the first letter of it.
fn classes(language: Language, source: &str) -> Vec<String> {
    let units: Vec<u16> = source.encode_utf16().collect();
    let runs = highlight(language, source.as_bytes()).unwrap();
    assert_eq!(runs.iter().map(|r| r.0 as usize).sum::<usize>(), units.len());
    let mut at = 0;
    let mut out = Vec::new();
    for (length, class) in runs {
        let part = String::from_utf16(&units[at..at + length as usize]).unwrap();
        at += length as usize;
        if class != Class::Plain {
            out.push(format!("{}:{part}", &format!("{class:?}")[..1]));
        }
    }
    out
}

#[test]
fn python() {
    let source =
        "def f(x: int):\n    \"\"\"né 🎉\"\"\"\n    return a.g(f'{h(x)} b', 1, None)  # end\n";
    assert_eq!(
        classes(Language::Python, source),
        [
            "K:def",
            "F:f",
            "T:int",
            "S:\"\"\"né 🎉\"\"\"",
            "K:return",
            "F:g",
            "S:f'",
            "F:h",
            "S: b'",
            "L:1",
            "L:None",
            "C:# end"
        ]
    );
}

#[test]
fn go() {
    let source =
        "package p\n\n// Run it.\nfunc (t *T) Run() error { return x.Do(\"a\", 'b', 2, nil) }\n";
    assert_eq!(
        classes(Language::Go, source),
        [
            "K:package",
            "C:// Run it.",
            "K:func",
            "T:T",
            "F:Run",
            "T:error",
            "K:return",
            "F:Do",
            "S:\"a\"",
            "S:'b'",
            "L:2",
            "L:nil"
        ]
    );
}

#[test]
fn rust() {
    let source =
        "/// Doc.\npub fn go(&self) -> Vec<u8> { let mut s = a::b(1); vec![s.len(), true] }\n";
    let got = classes(Language::Rust, source);
    for part in [
        "K:pub", "K:fn", "F:go", "K:self", "T:Vec", "T:u8", "K:let", "K:mut", "F:b", "L:1",
        "F:vec", "L:true",
    ] {
        assert!(got.contains(&part.to_string()), "{part} in {got:?}");
    }
    assert!(got[0].starts_with("C:/// Doc."), "{got:?}");
}

#[test]
fn typescript() {
    let source = "// Go.\nexport async function go(x: string): Promise<void> {\n  const f = () => this.a.b(`é ${x} z`, 'q', 1, null);\n  return new Map() ?? /re/;\n}\nconst el = <Box id=\"a\">hi</Box>;\n";
    let got = classes(Language::Tsx, source);
    for part in [
        "C:// Go.",
        "K:export",
        "K:async",
        "K:function",
        "F:go",
        "T:string",
        "T:Promise",
        "K:const",
        "F:f",
        "K:this",
        "F:b",
        "S:`é ",
        "S: z`",
        "S:'q'",
        "L:1",
        "L:null",
        "K:return",
        "K:new",
        "T:Map",
        "S:/re/",
        "T:Box",
        "S:\"a\"",
    ] {
        assert!(got.contains(&part.to_string()), "{part} in {got:?}");
    }
}

#[test]
fn broken_and_empty_text_is_covered_too() {
    for source in ["", "\n", "def (((", "f'{", "x = 'é"] {
        for language in
            [Language::Python, Language::Go, Language::Rust, Language::TypeScript, Language::Tsx]
        {
            classes(language, source);
        }
    }
}
