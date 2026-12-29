//! Reading [SCIP](https://github.com/sourcegraph/scip) indexes, in which compilers write down what
//! every name in a repository refers to.
//!
//! Only the few fields that edges are made of are read, so there is no need for a protobuf library
//! or for generated code.

use crate::link::{CodeGraph, EdgeProvider, node_id};
use cgraph_core::graph::{EdgeKind, EdgeSet, NodeIx, NodeKind, Provenance};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
    /// Where the indexer ran, as a `file://` URL.
    pub root: String,
    pub documents: Vec<Document>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Document {
    /// Relative to `Index::root`.
    pub path: String,
    pub occurrences: Vec<Occurrence>,
    /// Symbols, each with one that it implements.
    pub implements: Vec<(String, String)>,
}

/// A name in the text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Occurrence {
    pub symbol: String,
    /// 0-based, as are the columns.
    pub line: u32,
    pub start: u32,
    /// `None` when the name ends on another line.
    pub end: Option<u32>,
    pub defines: bool,
}

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

/// The fields of one protobuf message.
struct Message<'a>(&'a [u8]);

impl<'a> Message<'a> {
    fn number(&mut self) -> Option<u64> {
        let mut out = 0u64;
        for shift in (0..64).step_by(7) {
            let (&byte, rest) = self.0.split_first()?;
            self.0 = rest;
            out |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Some(out);
            }
        }
        None
    }

    fn take(&mut self, length: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(taken)
    }

    /// The next field and its number. The outer `None` is the end, the inner a broken message.
    fn field(&mut self) -> Option<Option<(u64, Field<'a>)>> {
        if self.0.is_empty() {
            return None;
        }
        Some((|| {
            let key = self.number()?;
            let value = match key & 7 {
                0 => Field::Number(self.number()?),
                1 => Field::Bytes(self.take(8)?),
                2 => {
                    let length = usize::try_from(self.number()?).ok()?;
                    Field::Bytes(self.take(length)?)
                }
                5 => Field::Bytes(self.take(4)?),
                _ => return None,
            };
            Some((key >> 3, value))
        })())
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `None` when `bytes` are not a SCIP index.
pub fn parse(bytes: &[u8]) -> Option<Index> {
    let mut index = Index::default();
    let mut message = Message(bytes);
    let mut described = false;
    while let Some(field) = message.field() {
        match field? {
            (1, Field::Bytes(metadata)) => {
                described = true;
                let mut metadata = Message(metadata);
                while let Some(field) = metadata.field() {
                    if let (3, Field::Bytes(root)) = field? {
                        index.root = text(root);
                    }
                }
            }
            (2, Field::Bytes(document)) => index.documents.push(self::document(document)?),
            _ => {}
        }
    }
    described.then_some(index)
}

fn document(bytes: &[u8]) -> Option<Document> {
    let mut out = Document::default();
    let mut message = Message(bytes);
    while let Some(field) = message.field() {
        match field? {
            (1, Field::Bytes(path)) => out.path = text(path),
            (2, Field::Bytes(occurrence)) => {
                let occurrence = self::occurrence(occurrence)?;
                // Locals and parameters are nobody else's business.
                let symbol = occurrence.symbol.as_str();
                if !symbol.is_empty() && !symbol.starts_with("local ") && !symbol.ends_with(')') {
                    out.occurrences.push(occurrence);
                }
            }
            (3, Field::Bytes(symbol)) => {
                let mut name = String::new();
                let mut implemented = Vec::new();
                let mut symbol = Message(symbol);
                while let Some(field) = symbol.field() {
                    match field? {
                        (1, Field::Bytes(symbol)) => name = text(symbol),
                        (4, Field::Bytes(relationship)) => {
                            let (mut to, mut implements) = (String::new(), false);
                            let mut relationship = Message(relationship);
                            while let Some(field) = relationship.field() {
                                match field? {
                                    (1, Field::Bytes(symbol)) => to = text(symbol),
                                    (3, Field::Number(yes)) => implements = yes != 0,
                                    _ => {}
                                }
                            }
                            if implements {
                                implemented.push(to);
                            }
                        }
                        _ => {}
                    }
                }
                out.implements.extend(implemented.into_iter().map(|to| (name.clone(), to)));
            }
            _ => {}
        }
    }
    Some(out)
}

fn occurrence(bytes: &[u8]) -> Option<Occurrence> {
    let mut out = Occurrence::default();
    let mut range: Vec<u32> = Vec::new();
    let mut message = Message(bytes);
    while let Some(field) = message.field() {
        match field? {
            (1, Field::Bytes(packed)) => {
                let mut packed = Message(packed);
                while !packed.0.is_empty() {
                    range.push(packed.number()? as u32);
                }
            }
            (1, Field::Number(one)) => range.push(one as u32),
            // The same as messages, from newer indexers. Zeros are left out.
            (kind @ (8 | 9), Field::Bytes(typed)) => {
                range = vec![0; if kind == 8 { 3 } else { 4 }];
                let mut typed = Message(typed);
                while let Some(field) = typed.field() {
                    if let (i @ 1..=4, Field::Number(n)) = field?
                        && let Some(part) = range.get_mut(i as usize - 1)
                    {
                        *part = n as u32;
                    }
                }
            }
            (2, Field::Bytes(symbol)) => out.symbol = text(symbol),
            (3, Field::Number(roles)) => out.defines = roles & 1 != 0,
            _ => {}
        }
    }
    match range[..] {
        [line, start, end] => (out.line, out.start, out.end) = (line, start, Some(end)),
        [line, start, _, _] => (out.line, out.start) = (line, start),
        _ => return None,
    }
    Some(out)
}

/// The name that a symbol has in the text: `run` for ``pkg/`a.go`/Server#run().``
pub fn name(symbol: &str) -> &str {
    // `albums0:` is the first `albums` that is the key of an object, says scip-typescript.
    let key = symbol.strip_suffix(':').map(|k| k.trim_end_matches(|c: char| c.is_ascii_digit()));
    let end = key.unwrap_or(symbol).trim_end_matches(['.', '#', '/', ':', '!']);
    // `run(+1)` is the second of its name.
    let end = end.strip_suffix(')').and_then(|e| Some(e.rsplit_once('(')?.0)).unwrap_or(end);
    if let Some(quoted) = end.strip_suffix('`') {
        return quoted.rsplit('`').next().unwrap_or(quoted);
    }
    end.rsplit(['/', '#', '.', ' ', '(', '[', ']', ':', '`']).next().unwrap_or(end)
}

/// What an index says about one file, by line. Holds for as long as the file does not change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Names {
    symbols: Vec<String>,
    /// `(symbol, line)`, as are the mentions. Lines count from 1.
    defines: Vec<(u32, u32)>,
    mentions: Vec<(u32, u32)>,
    /// `(symbol, one that it implements)`
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    implements: Vec<(u32, u32)>,
}

impl Index {
    /// The directory that the paths in here start from, given what paths the repository has. The
    /// index may have been made in another clone, so where that was does not matter.
    pub fn directory(&self, exists: impl Fn(&str) -> bool) -> String {
        let root = self.root.trim_end_matches('/');
        let mut below = vec![""];
        below.extend(root.match_indices('/').map(|(i, _)| &root[i + 1..]));
        let sample = || self.documents.iter().step_by(self.documents.len() / 100 + 1);
        let fits = |dir: &&str| sample().filter(|d| exists(&within(dir, &d.path))).count();
        // The first of equals is the root itself.
        below.iter().rev().max_by_key(|dir| (fits(dir), dir.is_empty())).unwrap_or(&"").to_string()
    }

    /// The symbols that are defined in this index and not in a dependency.
    pub fn own(&self) -> HashSet<&str> {
        let all = self.documents.iter().flat_map(|d| &d.occurrences);
        all.filter(|o| o.defines).map(|o| o.symbol.as_str()).collect()
    }
}

/// A path in `dir`.
pub fn within(dir: &str, path: &str) -> String {
    if dir.is_empty() { path.to_string() } else { format!("{dir}/{path}") }
}

impl Document {
    /// `None` when the document describes another version of `text`: an index does not say which
    /// commit it was made from, but names that are no longer where it has them do.
    pub fn check(&self, text: &str, own: &HashSet<&str>) -> Option<Names> {
        let lines: Vec<&str> = text.split('\n').collect();
        let (mut fits, mut all) = (0, 0);
        for o in &self.occurrences {
            let Some(end) = o.end.filter(|&e| e > o.start) else { continue };
            // What becomes of operators and macros is up to the indexer.
            if !own.contains(o.symbol.as_str()) {
                continue;
            }
            let line = lines.get(o.line as usize).copied().unwrap_or_default();
            // Indexers disagree about how to count in anything but ASCII.
            if !line.is_ascii() {
                continue;
            }
            all += 1;
            fits += usize::from(is_word(line, o.start as usize, end as usize));
        }
        if fits * 100 < all * 98 {
            return None;
        }
        let mut names = Names::default();
        let mut at: HashMap<&str, u32> = HashMap::new();
        let mut number = |names: &mut Names, symbol: &'_ str| -> Option<u32> {
            // The borrow ends with the document.
            let symbol = own.get(symbol)?;
            Some(*at.entry(symbol).or_insert_with(|| {
                names.symbols.push(symbol.to_string());
                names.symbols.len() as u32 - 1
            }))
        };
        for o in &self.occurrences {
            if let Some(n) = number(&mut names, &o.symbol) {
                let list = if o.defines { &mut names.defines } else { &mut names.mentions };
                list.push((n, o.line + 1));
            }
        }
        for (from, to) in &self.implements {
            if let (Some(from), Some(to)) = (number(&mut names, from), number(&mut names, to)) {
                names.implements.push((from, to));
            }
        }
        Some(names)
    }
}

/// Whether a name could be exactly here. Quoted paths and operators count.
fn is_word(line: &str, start: usize, end: usize) -> bool {
    let Some(found) = line.get(start..end) else { return false };
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let cut = |a: Option<char>, b: Option<char>| a.is_some_and(part) && b.is_some_and(part);
    !found.trim().is_empty()
        && !cut(line[..start].chars().next_back(), found.chars().next())
        && !cut(found.chars().next_back(), line[end..].chars().next())
}

/// The names in the files of one repository, by path.
pub struct Provider<'a> {
    pub repo: &'a str,
    pub files: BTreeMap<&'a str, &'a Names>,
}

impl EdgeProvider for Provider<'_> {
    fn edges(&self, graph: &mut CodeGraph) -> EdgeSet {
        let mut out = EdgeSet::default();
        let mut defined: HashMap<&str, Vec<NodeIx>> = HashMap::new();
        for (path, names) in &self.files {
            for &(symbol, line) in &names.defines {
                let symbol = names.symbols[symbol as usize].as_str();
                if let Some(node) = graph.at_line(self.repo, path, line) {
                    let nodes = defined.entry(symbol).or_default();
                    let node = around(graph, node, symbol);
                    if !nodes.contains(&node) {
                        nodes.push(node);
                    }
                }
            }
        }
        for (path, names) in &self.files {
            let Some(file) = graph.find(&node_id(self.repo, path, "")) else { continue };
            let target = |from: Option<NodeIx>, symbol: u32| {
                match defined.get(names.symbols[symbol as usize].as_str())?.as_slice() {
                    [one] => Some(*one),
                    // Go packages are defined by each of their files.
                    [one, ..] if graph.node(*one).kind == NodeKind::File => graph.node(*one).parent,
                    // Several things can have one name: helpers of different tests, or a method
                    // and a static one. The one that the syntax leads to is as good as confirmed.
                    many => {
                        let known = |&n: &NodeIx| {
                            let edge = |kind| from.and_then(|f| graph.edges.get(f, n, kind));
                            edge(EdgeKind::Calls).or(edge(EdgeKind::References)).is_some()
                        };
                        let near = |&n: &NodeIx| graph.node(n).path == *path;
                        many.iter().copied().find(known).or(many.iter().copied().find(near))
                    }
                }
            };
            for &(symbol, line) in &names.mentions {
                let from = graph.at_line(self.repo, path, line).unwrap_or(file);
                let Some(to) = target(Some(from), symbol) else { continue };
                if from == to {
                    continue;
                }
                // Indexes do not tell a call from a mention, but the syntax may have.
                let known = |kind| graph.edges.get(from, to, kind).is_some();
                let function = is_function(&names.symbols[symbol as usize])
                    && matches!(graph.node(to).kind, NodeKind::Function | NodeKind::Method);
                let called = known(EdgeKind::Calls) || function && !known(EdgeKind::References);
                let kind = if called { EdgeKind::Calls } else { EdgeKind::References };
                out.observe(from, to, kind, Provenance::Index);
            }
            for &(from, to) in &names.implements {
                if let (Some(from), Some(to)) = (target(None, from), target(None, to))
                    && from != to
                {
                    out.observe(from, to, EdgeKind::Implements, Provenance::Index);
                }
            }
        }
        out
    }

    fn knows(&self, repo: &str, path: &str) -> bool {
        repo == self.repo && self.files.contains_key(path)
    }
}

fn is_function(symbol: &str) -> bool {
    symbol.ends_with(").")
}

/// Fields are often defined in the constructor. They are part of the type all the same.
fn around(graph: &CodeGraph, node: NodeIx, symbol: &str) -> NodeIx {
    let n = graph.node(node);
    let inside = matches!(n.kind, NodeKind::Function | NodeKind::Method)
        && !is_function(symbol)
        && n.name != name(symbol);
    if inside { n.parent.unwrap_or(node) } else { node }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_symbols() {
        for (symbol, wanted) in [
            ("scip-go gomod x v1 `x/pkg`/Server#Run().", "Run"),
            ("scip-typescript npm x 1 src/`a.ts`/Store#load().", "load"),
            ("scip-typescript npm x 1 src/`a.ts`/", "a.ts"),
            ("scip-python python x 1 `x.y`/__init__:", "__init__"),
            ("rust-analyzer cargo x 1 lib/impl#[Oid]short(+1).", "short"),
            ("x y z v Alias#", "Alias"),
        ] {
            assert_eq!(name(symbol), wanted);
        }
    }

    #[test]
    fn rubbish_is_no_index() {
        assert_eq!(parse(b"hello"), None);
        assert_eq!(parse(b""), None);
        assert_eq!(parse(&[0x0a, 0xff, 0xff, 0xff, 0xff, 0x0f]), None);
    }

    #[test]
    fn words() {
        assert!(is_word("a.run(b)", 2, 5));
        assert!(!is_word("a.run(b)", 2, 4));
        assert!(!is_word("a.run(b)", 7, 12));
        assert!(!is_word("a   b", 1, 3));
    }
}
