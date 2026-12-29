//! Image names.

use super::HOLE;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name {
    /// Registry, namespaces and name, lower case. A part with a hole matches anything.
    pub parts: Vec<String>,
    /// Something unknown comes before the first part.
    pub open: bool,
}

/// How sure it is that two names mean the same image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Match {
    /// Same last part and same namespace, but another registry, as with a mirror.
    Mirror,
    /// Nothing that is known differs.
    Same,
}

impl Name {
    /// `None` when the last part, which is the actual name, is not known.
    pub fn parse(text: &str) -> Option<Name> {
        let text = text.trim().trim_start_matches("docker://").to_ascii_lowercase();
        let text = text.split('@').next().unwrap_or_default();
        let name_at = text.rfind('/').map_or(0, |i| i + 1);
        let text = match text[name_at..].find(':') {
            Some(i) => &text[..name_at + i],
            None => text,
        };
        // `name{{ with .tag }}:{{ . }}{{ end }}` leaves its hole at the end.
        let text = text.trim_end_matches(HOLE);
        if text.is_empty() || text.ends_with('/') || text.contains([' ', '"', '\'', '$', '{', '('])
        {
            return None;
        }
        // An empty registry leaves a slash in front.
        let mut parts: Vec<String> =
            text.split('/').filter(|p| !p.is_empty()).map(str::to_string).collect();
        let mut open = false;
        let last = parts.last_mut()?;
        // `$(PREFIX)name`, where the prefix brings its own slash.
        if let Some(rest) = last.strip_prefix(HOLE) {
            let rest = rest.trim_start_matches(HOLE).to_string();
            *last = rest;
            open = true;
        }
        if last.is_empty() || last.contains(HOLE) {
            return None;
        }
        if open {
            parts.drain(..parts.len() - 1);
        } else if parts[0].chars().all(|c| c == HOLE) && parts.len() > 1 {
            parts.remove(0);
            open = true;
        }
        Some(Name { parts, open })
    }

    pub fn last(&self) -> &str {
        self.parts.last().map_or("", String::as_str)
    }

    /// Just a name, with nothing about where it is kept.
    pub fn is_bare(&self) -> bool {
        self.parts.len() == 1 && !self.open
    }

    /// Everything but a registry host and the name itself.
    pub fn namespace(&self) -> &[String] {
        let end = self.parts.len() - 1;
        let start = usize::from(end > 0 && is_host(&self.parts[0]));
        &self.parts[start..end]
    }

    /// Whether an image that something runs, `self`, can be the image that a build calls
    /// `built`. A build often leaves out where its image will be pushed. A workload that
    /// names no place means Docker Hub's own image, unless a build has exactly that name.
    pub fn matches(&self, built: &Name) -> Option<Match> {
        let same = |a: &String, b: &String| a == b || a.contains(HOLE) || b.contains(HOLE);
        let common = self
            .parts
            .iter()
            .rev()
            .zip(built.parts.iter().rev())
            .take_while(|(a, b)| same(a, b))
            .count();
        if common == 0 {
            return None;
        }
        let (mine, theirs) = (self.parts.len(), built.parts.len());
        if common == mine && common == theirs || common == theirs || common == mine && self.open {
            return Some(Match::Same);
        }
        let (a, b) = (self.namespace(), built.namespace());
        (!a.is_empty() && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)))
            .then_some(Match::Mirror)
    }
}

/// Some repositories publish everything under one name and tell images apart by tag:
/// `demo:1.2-cart`. Whether two tags, versions aside, say the same.
pub fn same_tag(a: &str, b: &str) -> bool {
    let tag = |text: &str| {
        let text = text.split('@').next().unwrap_or_default().to_string();
        let name_at = text.rfind('/').map_or(0, |i| i + 1);
        text[name_at..].split_once(':').map(|(_, t)| t.to_ascii_lowercase()).unwrap_or_default()
    };
    let (a, b) = (tag(a), tag(b));
    let words = |t: &str| t.split_once('-').map(|(_, w)| w.to_string()).filter(|w| !w.is_empty());
    !a.is_empty() && a == b || words(&a).is_some() && words(&a) == words(&b)
}

fn is_host(part: &str) -> bool {
    part.contains(['.', ':']) || part == "localhost"
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let open = if self.open { "…/" } else { "" };
        write!(f, "{open}{}", super::show(&self.parts.join("/")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> Option<String> {
        Name::parse(&text.replace('?', &HOLE.to_string())).map(|n| n.to_string())
    }

    #[test]
    fn parsing() {
        for (text, want) in [
            ("redis", Some("redis")),
            ("redis:7-alpine", Some("redis")),
            ("localhost:5000/a/b:1@sha256:00", Some("localhost:5000/a/b")),
            ("?/app:?", Some("…/app")),
            ("?app:?", Some("…/app")),
            ("ghcr.io/x/app?", Some("ghcr.io/x/app")),
            ("/app", Some("app")),
            ("ghcr.io/x/?:1", None),
            ("x/a?b", None),
            ("?", None),
            ("", None),
        ] {
            assert_eq!(name(text).as_deref(), want, "{text}");
        }
    }

    #[test]
    fn tags() {
        assert!(same_tag("r/demo:latest-cart", "r/demo:2.1-cart"));
        assert!(!same_tag("r/demo:1-cart", "r/demo:1-cart-db"));
        assert!(!same_tag("r/demo:1", "r/demo:2"));
        assert!(!same_tag("r/demo", "r/demo"));
    }

    #[test]
    fn matching() {
        let m = |used: &str, built: &str| {
            let parse = |t: &str| Name::parse(&t.replace('?', &HOLE.to_string())).unwrap();
            parse(used).matches(&parse(built))
        };
        assert_eq!(m("gcr.io/shop/cart:1", "cart"), Some(Match::Same));
        assert_eq!(m("gcr.io/shop/cart", "?/cart"), Some(Match::Same));
        assert_eq!(m("?/cart", "gcr.io/shop/cart"), Some(Match::Same));
        assert_eq!(m("gcr.io/shop/cart", "ghcr.io/shop/cart"), Some(Match::Mirror));
        assert_eq!(m("gcr.io/shop/cart", "gcr.io/other/cart"), None);
        // Docker Hub's redis, not ours.
        assert_eq!(m("redis", "acme/redis"), None);
        assert_eq!(m("shop/cart", "shop/car"), None);
    }
}
