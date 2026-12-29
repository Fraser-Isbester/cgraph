//! YAML as a plain tree that remembers lines.

use saphyr_parser::{Event, Parser, ScalarStyle};
use std::collections::HashMap;

/// Aliases are expanded, so a small file can describe an enormous tree.
const MAX_NODES: usize = 400_000;
const MAX_DEPTH: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Null,
    Scalar(String, usize),
    List(Vec<Node>, usize),
    /// In file order. A repeated key is kept twice: both arms of a template's `if` count.
    Map(Vec<(String, Node)>, usize),
}

impl Node {
    pub fn get(&self, key: &str) -> Option<&Node> {
        let Node::Map(entries, _) = self else { return None };
        entries
            .iter()
            .find(|(k, v)| k == key && *v != Node::Null)
            .map(|(_, v)| v)
            .or_else(|| entries.iter().filter(|(k, _)| k == "<<").find_map(|(_, v)| v.get(key)))
    }

    /// Follow a dotted path.
    pub fn at(&self, path: &str) -> Option<&Node> {
        path.split('.').try_fold(self, |n, key| n.get(key))
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Node::Scalar(s, _) => Some(s),
            _ => None,
        }
    }

    pub fn text_at(&self, path: &str) -> Option<&str> {
        self.at(path)?.text()
    }

    pub fn items(&self) -> &[Node] {
        match self {
            Node::List(items, _) => items,
            _ => &[],
        }
    }

    pub fn entries(&self) -> &[(String, Node)] {
        match self {
            Node::Map(entries, _) => entries,
            _ => &[],
        }
    }

    pub fn line(&self) -> usize {
        match self {
            Node::Null => 0,
            Node::Scalar(_, l) | Node::List(_, l) | Node::Map(_, l) => *l,
        }
    }

    fn size(&self) -> usize {
        1 + match self {
            Node::List(items, _) => items.iter().map(Node::size).sum(),
            Node::Map(entries, _) => entries.iter().map(|(_, v)| v.size()).sum(),
            _ => 0,
        }
    }
}

/// Every document in a file, and how many could not be read. One bad document does not
/// spoil the others.
pub fn documents(text: &str) -> (Vec<Node>, usize) {
    read(text, 0)
}

/// The same for what is left of a template. Where a block was left out, lines around it may
/// make no sense, and those are skipped, up to a point.
pub fn remains(text: &str) -> (Vec<Node>, usize) {
    read(text, 60)
}

fn read(text: &str, repairs: usize) -> (Vec<Node>, usize) {
    let (mut found, mut failed) = (Vec::new(), 0);
    let (mut start, mut from, mut at) = (0, 0, 0);
    let mut chunks: Vec<(usize, &str)> = Vec::new();
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if line.trim_end() == "---" || line.starts_with("--- ") {
            chunks.push((start, &text[from..at]));
            (start, from) = (i + 1, at + line.len());
        }
        at += line.len();
    }
    chunks.push((start, &text[from..]));
    for (first_line, chunk) in chunks {
        let mut result = document(chunk, first_line);
        if result.is_err() {
            let mut lines: Vec<&str> = chunk.lines().collect();
            let closers = indent_rest(chunk);
            result = document(&closers, first_line);
            for _ in 0..repairs {
                let Err(Some(line)) = result else { break };
                // The parser notices at the line that is wrong, or at the start of the next.
                // What this is all for stays.
                let last = line.min(lines.len().saturating_sub(1));
                let Some(bad) = (0..=last)
                    .rev()
                    .find(|l| !lines[*l].trim().is_empty() && !lines[*l].contains("image:"))
                else {
                    break;
                };
                lines[bad] = "";
                result = document(&indent_rest(&lines.join("\n")), first_line);
            }
        }
        match result {
            Ok(Node::Null) => {}
            Ok(node) => found.push(node),
            Err(_) => failed += 1,
        }
    }
    (found, failed)
}

/// The first document, when the file is known to hold one.
pub fn single(text: &str) -> Option<Node> {
    documents(text).0.into_iter().next()
}

/// Strictly, whatever continues a value has to be indented further than its key: the bracket
/// that ends a list, the next line of a quoted text. Other parsers do not insist, so many
/// files get it wrong.
fn indent_rest(text: &str) -> String {
    const PAD: &str = "                                ";
    let closes =
        |l: &str| !l.trim().is_empty() && l.trim().chars().all(|c| matches!(c, ']' | '}' | ','));
    let mut quote = None;
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if quote.is_some() || closes(line) {
            out.push_str(PAD);
        }
        out.push_str(line);
        let mut rest = line;
        if quote.is_none() {
            let value = line.trim_start().trim_start_matches("- ");
            let value = value.split_once(": ").map_or(value, |(_, v)| v).trim_start();
            quote = value.chars().next().filter(|c| matches!(c, '\'' | '"'));
            rest = value.get(1..).unwrap_or_default();
        }
        if ends(rest, quote) {
            quote = None;
        }
    }
    out
}

/// Whether text in quotes ends on this line.
fn ends(rest: &str, quote: Option<char>) -> bool {
    match quote {
        Some('"') => rest.replace("\\\\", "").replace("\\\"", "").contains('"'),
        Some(_) => rest.replace("''", "").contains('\''),
        None => true,
    }
}

enum Open {
    List(Vec<Node>, usize, usize),
    /// Entries, the key waiting for its value, line, anchor.
    Map(Vec<(String, Node)>, Option<String>, usize, usize),
}

/// The error is the line where reading stopped, unless the document is too big to try again.
fn document(text: &str, first_line: usize) -> Result<Node, Option<usize>> {
    let mut open: Vec<Open> = Vec::new();
    let mut anchors: HashMap<usize, Node> = HashMap::new();
    let mut root = Node::Null;
    let mut budget = MAX_NODES;
    for event in Parser::new_from_str(text) {
        let (event, span) = event.map_err(|e| Some(e.marker().line().saturating_sub(1)))?;
        let line = first_line + span.start.line();
        let (node, anchor) = match event {
            Event::Scalar(value, style, anchor, _) => {
                let null = style == ScalarStyle::Plain && matches!(&*value, "" | "~" | "null");
                (if null { Node::Null } else { Node::Scalar(value.into_owned(), line) }, anchor)
            }
            Event::Alias(id) => {
                let node = anchors.get(&id).cloned().unwrap_or(Node::Null);
                budget = budget.checked_sub(node.size()).ok_or(None)?;
                (node, 0)
            }
            Event::SequenceStart(anchor, _) => {
                open.push(Open::List(Vec::new(), line, anchor));
                if open.len() > MAX_DEPTH {
                    return Err(None);
                }
                continue;
            }
            Event::MappingStart(anchor, _) => {
                open.push(Open::Map(Vec::new(), None, line, anchor));
                if open.len() > MAX_DEPTH {
                    return Err(None);
                }
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => match open.pop().ok_or(None)? {
                Open::List(items, line, anchor) => (Node::List(items, line), anchor),
                Open::Map(entries, _, line, anchor) => (Node::Map(entries, line), anchor),
            },
            _ => continue,
        };
        budget = budget.checked_sub(1).ok_or(None)?;
        if anchor != 0 {
            budget = budget.checked_sub(node.size()).ok_or(None)?;
            anchors.insert(anchor, node.clone());
        }
        match open.last_mut() {
            None => root = node,
            Some(Open::List(items, ..)) => items.push(node),
            Some(Open::Map(entries, key, ..)) => match key.take() {
                Some(key) => entries.push((key, node)),
                None => *key = Some(node.text().unwrap_or_default().to_string()),
            },
        }
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_keep_their_lines() {
        let (docs, failed) = documents("a: 1\n---\n# note\nb:\n  c: x\n---\n: : [\n---\n- d\n");
        assert_eq!((docs.len(), failed), (3, 1));
        assert_eq!(docs[1].at("b.c"), Some(&Node::Scalar("x".into(), 5)));
        assert_eq!(docs[2].items()[0].line(), 9);
    }

    #[test]
    fn loosely_indented_values() {
        let text = "a:\n  b: 'it''s one\n  text: here'\n  c: \"x\n  y\"\n  d: 'z'\n  e: [\n  ]\n";
        let n = single(text).unwrap();
        assert_eq!(n.text_at("a.b"), Some("it's one text: here"));
        assert_eq!((n.text_at("a.c"), n.text_at("a.d")), (Some("x y"), Some("z")));
        let n = single("a:\n  b: [\n    x,\n  ]\n  c: y\n").unwrap();
        assert_eq!((n.at("a.b").unwrap().items().len(), n.text_at("a.c")), (1, Some("y")));
    }

    #[test]
    fn what_is_left_of_a_template() {
        let text = "a:\n  - \n    \n    b:\n      c: 1\n  bad line\nimage: x\n";
        assert!(documents(text).1 == 1);
        assert_eq!(remains(text).0[0].text_at("image"), Some("x"));
    }

    #[test]
    fn anchors_and_merges() {
        let n = single("base: &b\n  image: x\nuse:\n  <<: *b\n  name: y\n").unwrap();
        assert_eq!(n.text_at("use.image"), Some("x"));
    }

    #[test]
    fn hostile_files_are_refused() {
        let mut bomb = String::from("a0: &a0 [x, x]\n");
        for i in 1..40 {
            bomb += &format!("a{i}: &a{i} [*a{p}, *a{p}]\n", p = i - 1);
        }
        assert_eq!(documents(&bomb), (vec![], 1));
        assert_eq!(documents(&"[".repeat(100_000)), (vec![], 1));
    }
}
