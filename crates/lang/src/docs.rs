//! What documents say about the code: the paths they mention, and which of them are kept as a
//! record of the past rather than a description of the present.

use crate::classify::{file_name, parent};

/// Something in a document that looks like the path of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    /// As written, without anchors and line numbers.
    pub path: String,
    pub line: u32,
}

/// Whether `path` is prose somebody wrote for readers of the repository.
pub fn is_document(path: &str) -> bool {
    let name = file_name(path).to_ascii_lowercase();
    [".md", ".mdx", ".rst", ".adoc"].iter().any(|x| name.ends_with(x))
}

/// Whether a document is right to describe what is gone: change logs, decisions, proposals.
pub fn is_record(path: &str) -> bool {
    let words = |s: &str| {
        s.split(|c: char| !c.is_alphanumeric()).map(str::to_ascii_lowercase).collect::<Vec<_>>()
    };
    let past = |w: &String| {
        let w = w.as_str();
        matches!(
            w,
            "changelog"
                | "changelogs"
                | "changes"
                | "history"
                | "release"
                | "releases"
                | "news"
                | "upgrade"
                | "upgrading"
                | "migration"
                | "migrations"
                | "adr"
                | "adrs"
                | "decision"
                | "decisions"
                | "proposal"
                | "proposals"
                | "rfc"
                | "rfcs"
                | "kep"
                | "keps"
                | "blog"
                | "archive"
                | "archived"
                | "postmortem"
                | "postmortems"
                | "plans"
                | "roadmap"
                | "versioned"
                | "enhancements"
        ) || w.starts_with("changelog")
    };
    path.split('/').any(|part| words(part).iter().any(past))
}

/// Paths in code spans and link targets. Placeholders, globs and addresses are not paths.
pub fn mentions(text: &str) -> Vec<Mention> {
    let mut out: Vec<Mention> = Vec::new();
    let mut fenced = false;
    for (i, line) in text.lines().enumerate() {
        let start = line.trim_start();
        if start.starts_with("```") || start.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        // Blocks of code show commands and output, often of some other repository.
        if fenced {
            continue;
        }
        let spans = line.split('`').skip(1).step_by(2);
        let links = line.match_indices("](").filter_map(|(at, _)| {
            let rest = &line[at + 2..];
            Some(&rest[..rest.find([')', ' '])?])
        });
        for candidate in spans.chain(links) {
            if let Some(path) = path_in(candidate)
                && !out.iter().any(|m| m.path == path)
            {
                out.push(Mention { path: path.to_string(), line: i as u32 + 1 });
            }
        }
    }
    out
}

fn path_in(text: &str) -> Option<&str> {
    let text = text.trim();
    if text.contains("://") {
        return None;
    }
    let text = text.split(['#', '?', ':']).next()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '@');
    let (stem, extension) = file_name(text).rsplit_once('.')?;
    let real = !stem.is_empty()
        && (1..=6).contains(&extension.len())
        && extension.starts_with(|c: char| c.is_ascii_alphabetic());
    // Without a directory it could be the name of anything.
    let placed = !parent(text).trim_matches(['.', '/']).is_empty();
    (real && placed && text.chars().all(plain) && !text.contains("...")).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        let text = "See `src/pay/card.go:12` and [the guide](../docs/guide.md#start), not `card.go`,\n\
                    `https://ex.com/a/b.html`, `src/*.go`, `<dir>/x.py` or `v1.2/beta`.\n\
                    ```\ncat other/repo.txt\n```\nAgain `src/pay/card.go`.\n";
        let found: Vec<(String, u32)> =
            mentions(text).into_iter().map(|m| (m.path, m.line)).collect();
        assert_eq!(found, [("src/pay/card.go".into(), 1), ("../docs/guide.md".into(), 1)]);
    }

    #[test]
    fn records() {
        for path in
            ["CHANGELOG.md", "docs/adr/0001-go.md", "docs/proposals/x.md", "CHANGELOG-v2.md"]
        {
            assert!(is_record(path), "{path}");
        }
        assert!(!is_record("docs/architecture.md"));
        assert!(is_document("README.md") && !is_document("notes.txt"));
    }
}
