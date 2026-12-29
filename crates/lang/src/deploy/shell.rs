//! Just enough shell to find commands and the variables in them.

use super::HOLE;
use std::collections::HashMap;

pub type Vars = HashMap<String, String>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Shell,
    /// `$(NAME)` is a variable, not a command.
    Make,
}

/// Replace variables. What is not known becomes a hole.
pub fn expand(text: &str, vars: &Vars, dialect: Dialect) -> String {
    expand_to(text, vars, dialect, 0)
}

fn expand_to(text: &str, vars: &Vars, dialect: Dialect, depth: usize) -> String {
    if depth > 8 || !text.contains(['$', '`']) {
        return if depth > 8 { HOLE.to_string() } else { text.to_string() };
    }
    let lookup = |name: &str| match vars.get(name) {
        Some(v) => expand_to(v, vars, dialect, depth + 1),
        None => HOLE.to_string(),
    };
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '`' {
            let end = (i + 1..chars.len()).find(|j| chars[*j] == '`').unwrap_or(chars.len() - 1);
            out.push(HOLE);
            i = end + 1;
            continue;
        }
        if chars[i] != '$' || i + 1 == chars.len() {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let next = chars[i + 1];
        if dialect == Dialect::Make && next == '$' {
            // `$$x` in a recipe is the shell's `$x`.
            i += 1;
            continue;
        }
        if next == '{' || next == '(' {
            let close = matching(&chars, i + 1);
            let inner: String = chars.get(i + 2..close).unwrap_or_default().iter().collect();
            i = close + 1;
            if next == '(' && dialect == Dialect::Shell {
                out.push(HOLE);
                continue;
            }
            let end = inner
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(inner.len());
            let (name, rest) = inner.split_at(end);
            let value = lookup(name);
            let known = !value.is_empty() && !value.contains(HOLE);
            out.push_str(&match rest.trim_start_matches(':').strip_prefix(['-', '=']) {
                Some(default) if !known && next == '{' => {
                    expand_to(default, vars, dialect, depth + 1)
                }
                // `${x%y}` and `$(call f,x)` compute something.
                None if !rest.is_empty() => HOLE.to_string(),
                _ => value,
            });
            continue;
        }
        let len =
            chars[i + 1..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == '_').count();
        let name: String = chars[i + 1..i + 1 + len].iter().collect();
        if len == 0 {
            out.push(HOLE);
            i += 2;
        } else {
            out.push_str(&lookup(&name));
            i += 1 + len;
        }
    }
    out
}

fn matching(chars: &[char], open: usize) -> usize {
    let (o, c) = if chars[open] == '{' { ('{', '}') } else { ('(', ')') };
    let mut depth = 0;
    for (i, ch) in chars.iter().enumerate().skip(open) {
        if *ch == o {
            depth += 1;
        } else if *ch == c {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
    }
    chars.len() - 1
}

/// Lines with `\` continuations joined, each with the number of its first line, from one.
pub fn logical_lines(text: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut joining = false;
    for (i, line) in text.lines().enumerate() {
        let body = line.strip_suffix('\\');
        let part = body.unwrap_or(line);
        // A comment inside a continued command does not end it.
        if joining && part.trim_start().starts_with('#') {
            continue;
        }
        match out.last_mut() {
            Some((_, whole)) if joining => {
                whole.push(' ');
                whole.push_str(part.trim_start());
            }
            _ => out.push((i + 1, part.to_string())),
        }
        joining = body.is_some();
    }
    out
}

/// `NAME=value` in a shell script or an `.env` file, and `NAME := value` in a makefile. The
/// first value wins: later ones are usually overrides for some other case.
pub fn assignments(text: &str, dialect: Dialect) -> Vars {
    let mut vars = Vars::new();
    for (_, line) in logical_lines(text) {
        if dialect == Dialect::Make && line.starts_with('\t') {
            continue;
        }
        let line = line.trim();
        let line = ["export ", "readonly ", "local ", "declare "]
            .iter()
            .fold(line, |l, p| l.strip_prefix(p).unwrap_or(l).trim_start());
        let Some((name, value)) = line.split_once('=') else { continue };
        let name = match dialect {
            Dialect::Make => name.trim_end_matches([':', '?', '+', ' ']),
            Dialect::Shell => name,
        };
        if name.is_empty()
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        {
            continue;
        }
        let value = match dialect {
            Dialect::Make => value.split(" #").next().unwrap_or_default().trim().to_string(),
            // Only the first word: `A=1 command` sets A for a command.
            Dialect::Shell => words(value).into_iter().next().unwrap_or_default(),
        };
        // `X = $(X)` refers to an older value that is gone.
        if value.contains(&format!("$({name})")) || value.contains(&format!("${{{name}}}")) {
            continue;
        }
        vars.entry(name.to_string()).or_insert(value);
    }
    vars
}

/// Commands in a line, split at `&&`, `||`, `;`, `|` and `&`.
pub fn commands(line: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut from = 0;
    let bytes = line.as_bytes();
    let (mut quote, mut depth) = (None, 0usize);
    for (i, b) in bytes.iter().enumerate() {
        match (quote, b) {
            (Some(q), _) if q == *b => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(*b),
            (None, b'(' | b'{') => depth += 1,
            (None, b')' | b'}') => depth = depth.saturating_sub(1),
            (None, b'&' | b'|' | b';') if depth == 0 => {
                out.push(words(&line[from..i]));
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(words(&line[from..]));
    out.retain(|w| !w.is_empty());
    out
}

/// Split into words and remove quotes. `$(…)` and `${…}` stay in one piece.
pub fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let (mut quote, mut depth) = (None, 0usize);
    let mut before = ' ';
    for c in text.chars() {
        match quote {
            Some(q) if q == c && depth == 0 => quote = None,
            _ if depth > 0 || matches!(c, '(' | '{') && before == '$' => {
                match c {
                    '(' | '{' => depth += 1,
                    ')' | '}' => depth -= 1,
                    _ => {}
                }
                word.push(c);
                started = true;
            }
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c == '#' && !started => break,
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut word));
                }
                started = false;
            }
            None => {
                word.push(c);
                started = true;
            }
        }
        before = c;
    }
    if started {
        out.push(word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expansion() {
        let vars: Vars = [("A", "x"), ("B", "$A/y"), ("LOOP", "$LOOP"), ("E", "")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        let sh = |t: &str| expand(t, &vars, Dialect::Shell).replace(HOLE, "?");
        assert_eq!(sh("$A-${B}:${C:-d}"), "x-x/y:d");
        assert_eq!(sh("${E:-e} $(date) ${A%y} $LOOP `id` $"), "e ? ? ? ? $");
        assert_eq!(expand("$(A)/$$HOME", &vars, Dialect::Make).replace(HOLE, "?"), "x/?");
        assert_eq!(sh("${unclosed"), "?");
    }

    #[test]
    fn splitting() {
        let got = commands("cd a && docker build -t \"x y\" . ; echo 'a;b' # no");
        assert_eq!(
            got,
            [vec!["cd", "a"], vec!["docker", "build", "-t", "x y", "."], vec!["echo", "a;b"]]
        );
        assert_eq!(words("-t $(basename $(pwd)):${T} x"), ["-t", "$(basename $(pwd)):${T}", "x"]);
    }

    #[test]
    fn variables() {
        let make =
            assignments("A ?= 1 # one\nA := 2\nB = $(A)\nC = $(C) x\nt:\n\tD=4\n", Dialect::Make);
        assert_eq!((make["A"].as_str(), make["B"].as_str(), make.len()), ("1", "$(A)", 2));
        let sh = assignments("export A=\"a b\"\nif [ x == y ]; then\nB=2 run\n", Dialect::Shell);
        assert_eq!((sh["A"].as_str(), sh["B"].as_str(), sh.len()), ("a b", "2", 2));
    }
}
