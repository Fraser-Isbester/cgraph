//! Helm templates, filled in as if installed with the chart's default values.
//!
//! This is not a template engine. Control flow is dropped and both arms of an `if` stay, so
//! that parts which are off by default are still seen. Expressions it cannot follow become
//! holes. That is enough to read names and images.

use super::yaml::{self, Node};
use super::{HOLE, is_known};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

const MAX_INCLUDES: usize = 16;
/// Expressions evaluated for one template. Helpers can include each other without end.
const MAX_STEPS: usize = 50_000;
/// Longest text kept for a variable. Variables can be made of each other.
const MAX_LOCAL: usize = 2_000;

pub struct Chart {
    pub name: String,
    app_version: String,
    values: Node,
    /// Bodies of `define`d templates.
    defines: HashMap<String, String>,
    steps: Cell<usize>,
    /// `$name := expression`, as text, for the template being filled in.
    locals: RefCell<HashMap<String, String>>,
}

impl Chart {
    /// `chart` is Chart.yaml, `helpers` every file under `templates`.
    pub fn new<'a>(chart: &str, values: &str, helpers: impl Iterator<Item = &'a str>) -> Chart {
        let chart = yaml::single(chart).unwrap_or(Node::Null);
        let text = |key| chart.text_at(key).unwrap_or_default().to_string();
        let mut defines = HashMap::new();
        for helper in helpers {
            collect_defines(helper, &mut defines);
        }
        Chart {
            name: text("name"),
            app_version: text("appVersion"),
            values: yaml::single(values).unwrap_or(Node::Null),
            defines,
            steps: Cell::new(0),
            locals: RefCell::default(),
        }
    }

    /// The template as YAML text, line for line.
    pub fn render(&self, template: &str) -> String {
        self.steps.set(MAX_STEPS);
        self.locals.borrow_mut().clear();
        self.fill(template, 0, false)
    }

    /// With `lone`, an expression that has a line to itself counts. In a manifest it would be
    /// a block of YAML, in a helper it is the result.
    fn fill(&self, template: &str, depth: usize, lone: bool) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(open) = rest.find("{{") {
            out.push_str(&rest[..open]);
            let Some(len) = action_len(&rest[open..]) else {
                rest = "";
                break;
            };
            let action = &rest[open..open + len];
            rest = &rest[open + len..];
            let line_start = out.rfind('\n').map_or(0, |i| i + 1);
            let alone = out[line_start..].trim().is_empty()
                && rest.split('\n').next().unwrap_or_default().trim().is_empty();
            let expression = &self.with_locals(inner(action));
            if let Some((name, value)) = assigned(inner(action)) {
                let value = self.with_locals(value);
                if value.len() < MAX_LOCAL {
                    self.locals.borrow_mut().insert(name.to_string(), value);
                }
            }
            if (lone || !alone) && !is_control(inner(action)) {
                let value = self.eval(expression, depth).unwrap_or_else(|| HOLE.to_string());
                // Whatever it holds, it stands inside one YAML scalar.
                out.extend(value.chars().filter(|c| !matches!(c, '"' | '\'' | '\n' | '\r' | '\\')));
            }
            if !alone && expression.starts_with("else") {
                // `{{ if x }}a{{ else }}b{{ end }}` is one value or the other, not both.
                let line = rest.split('\n').next().unwrap_or_default();
                if let Some(end) = inline_end(line) {
                    rest = &rest[end..];
                }
            }
            out.extend(action.chars().filter(|c| *c == '\n'));
        }
        out.push_str(rest);
        out
    }

    /// Put what variables stand for in their place.
    fn with_locals(&self, expression: &str) -> String {
        let locals = self.locals.borrow();
        if locals.is_empty() || !expression.contains('$') {
            return expression.to_string();
        }
        let mut out = String::new();
        let mut rest = expression;
        while let Some(at) = rest.find('$') {
            out.push_str(&rest[..at]);
            let len = rest[at + 1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .count();
            let end = at + 1 + len;
            match locals.get(&rest[at + 1..end]) {
                Some(v) if v.starts_with('.') && !v.contains(' ') => out.push_str(v),
                Some(v) => out.push_str(&format!("({v})")),
                None => out.push_str(&rest[at..end]),
            }
            rest = &rest[end..];
        }
        out + rest
    }

    fn eval(&self, expression: &str, depth: usize) -> Option<String> {
        if depth > MAX_INCLUDES || self.steps.get() == 0 {
            return None;
        }
        self.steps.set(self.steps.get() - 1);
        let mut stages = split(expression, '|').into_iter();
        let mut value = self.command(&tokens(stages.next()?), depth);
        for stage in stages {
            let words = tokens(stage);
            let (name, args) = words.split_first()?;
            match *name {
                "default" if !value.as_deref().is_some_and(is_known) => {
                    let fallback = self.command(args, depth);
                    value = fallback.or(value);
                }
                "default" | "quote" | "squote" | "trim" | "trunc" | "trimSuffix" | "trimPrefix"
                | "toString" | "nindent" | "indent" | "lower" => {}
                _ => value = None,
            }
        }
        value
    }

    fn command(&self, words: &[&str], depth: usize) -> Option<String> {
        let (first, args) = words.split_first()?;
        let eval = |w: &&str| self.command(&[w], depth + 1);
        if depth > MAX_INCLUDES {
            return None;
        }
        if args.is_empty() {
            if let Some(text) = literal(first) {
                return Some(text.to_string());
            }
            if let Some(group) = first.strip_prefix('(').and_then(|g| g.strip_suffix(')')) {
                return self.eval(group, depth + 1);
            }
            return match first.strip_prefix('$').unwrap_or(first) {
                ".Chart.Name" => Some(self.name.clone()),
                ".Chart.AppVersion" => Some(self.app_version.clone()),
                path => match self.values.at(path.strip_prefix(".Values.")?)? {
                    node @ Node::Map(..) => image_of(node),
                    node => node.text().map(str::to_string),
                },
            };
        }
        match *first {
            "include" | "template" => self.include(literal(args[0])?, &args[1..], depth + 1),
            "printf" => {
                let mut values = args[1..].iter();
                let mut out = String::new();
                let mut format = literal(args[0])?.chars();
                while let Some(c) = format.next() {
                    match c {
                        '%' => match format.next()? {
                            '%' => out.push('%'),
                            _ => out.push_str(
                                &values.next().and_then(eval).unwrap_or_else(|| HOLE.to_string()),
                            ),
                        },
                        c => out.push(c),
                    }
                }
                Some(out)
            }
            "default" => {
                args.get(1).and_then(eval).filter(|v| is_known(v)).or_else(|| eval(&args[0]))
            }
            "coalesce" => args.iter().filter_map(eval).find(|v| is_known(v)),
            "required" | "trimSuffix" | "trimPrefix" | "trunc" => eval(args.last()?),
            "tpl" => {
                let text = eval(&args[0])?;
                if text.contains("{{") {
                    Some(self.fill(&text, depth + 1, true))
                } else {
                    Some(text)
                }
            }
            "quote" | "toString" | "lower" | "trim" => eval(&args[0]),
            _ => None,
        }
    }

    fn include(&self, name: &str, args: &[&str], depth: usize) -> Option<String> {
        let lower = name.to_ascii_lowercase();
        if lower.contains("image") {
            return self
                .image(&args.join(" "))
                .or_else(|| self.image_in(name, depth))
                .or_else(|| self.image_from_parts(args, depth));
        }
        if lower.ends_with("name") {
            // `{{ include "x.fullname" . }}-worker` says more than the chart's name.
            let body = self.defines.get(name).map(|b| self.fill(b, depth + 1, true));
            let line = body
                .as_deref()
                .map(str::trim)
                .filter(|b| is_known(b) && b.starts_with(&self.name) && !b.contains(['\n', ' ']));
            return Some(line.unwrap_or(&self.name).to_string());
        }
        // A helper that is one expression, such as a tag or a registry.
        let body = self.defines.get(name)?.trim();
        let single = body.starts_with("{{") && action_len(body) == Some(body.len());
        if single && !is_control(inner(body)) { self.eval(inner(body), depth + 1) } else { None }
    }

    /// `(dict "repository" $r "tag" $t)`
    fn image_from_parts(&self, args: &[&str], depth: usize) -> Option<String> {
        let group = args.first()?.strip_prefix('(')?.strip_suffix(')')?;
        let words = tokens(group);
        let part = |key: &str| {
            let at = words.iter().position(|w| literal(w) == Some(key))?;
            self.command(&[words.get(at + 1)?], depth + 1).filter(|v| is_known(v))
        };
        let name = part("repository").or_else(|| part("name"))?;
        Some(part("registry").map_or(name.clone(), |r| format!("{r}/{name}")))
    }

    /// The image a helper makes, from the values it mentions.
    fn image_in(&self, name: &str, depth: usize) -> Option<String> {
        if depth > MAX_INCLUDES || self.steps.get() == 0 {
            return None;
        }
        self.steps.set(self.steps.get() - 1);
        let body = self.defines.get(name)?;
        let mut rest = self.default_arm(body);
        // `{{ .Values.registry }}/{{ .Values.name }}`, written out.
        let plain = self.fill(rest, depth + 1, true);
        let mut lines = plain.lines().map(str::trim).filter(|l| !l.is_empty());
        if let (Some(line), None) = (lines.next(), lines.next())
            && !line.contains(' ')
            && super::image::Name::parse(line).is_some()
        {
            return Some(line.to_string());
        }
        if let Some(found) = self.image(rest) {
            return Some(found);
        }
        while let Some(at) =
            rest.find("include \"").into_iter().chain(rest.find("template \"")).min()
        {
            rest = &rest[at + rest[at..].find('"')? + 1..];
            let inner = rest.split('"').next()?;
            if inner != name
                && inner.to_ascii_lowercase().contains("image")
                && let Some(found) = self.image_in(inner, depth + 1)
            {
                return Some(found);
            }
        }
        None
    }

    /// Skip a leading `if .Values.x` arm that the default values turn off.
    fn default_arm<'a>(&self, body: &'a str) -> &'a str {
        let trimmed = body.trim_start();
        let Some(len) = action_len(trimmed) else { return body };
        let Some(path) = inner(&trimmed[..len]).strip_prefix("if .Values.") else { return body };
        let off = match self.values.at(path.trim()) {
            None | Some(Node::Null) => true,
            Some(node) => matches!(node.text(), Some("false" | "")),
        };
        match body.find("{{- else -}}").or(body.find("{{- else }}")).or(body.find("{{ else }}")) {
            Some(at) if off => {
                let arm = &body[at..];
                &arm[action_len(arm).unwrap_or(0)..]
            }
            _ => body,
        }
    }

    /// The first `.Values` path in `text` that holds an image's parts.
    fn image(&self, text: &str) -> Option<String> {
        text.match_indices(".Values.").find_map(|(i, _)| {
            let path = &text[i + ".Values.".len()..];
            let end = path
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
                .unwrap_or(path.len());
            image_of(self.values.at(path[..end].trim_end_matches('.'))?)
        })
    }
}

fn collect_defines(text: &str, out: &mut HashMap<String, String>) {
    let mut from = 0;
    while let Some(open) = text[from..].find("{{").map(|i| from + i) {
        let Some(len) = action_len(&text[open..]) else { return };
        from = open + len;
        let Some(name) = inner(&text[open..from]).strip_prefix("define ") else { continue };
        let Some(name) = literal(name.trim()) else { continue };
        let (mut at, mut depth) = (from, 1);
        while let Some(next) = text[at..].find("{{").map(|i| at + i) {
            let Some(len) = action_len(&text[next..]) else { return };
            match inner(&text[next..next + len]).split_whitespace().next() {
                Some("if" | "range" | "with" | "block" | "define") => depth += 1,
                Some("end") => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                out.insert(name.to_string(), text[from..next].to_string());
                from = next + len;
                break;
            }
            at = next + len;
        }
    }
}

/// `{registry, repository, tag}`, by the names charts commonly give them.
fn image_of(node: &Node) -> Option<String> {
    let text = |key: &str| node.get(key).and_then(Node::text).filter(|t| !t.is_empty());
    let name = text("repository").or_else(|| text("image")).or_else(|| {
        // A `name` alone could be anything.
        text("name").filter(|_| text("tag").is_some() || text("registry").is_some())
    })?;
    Some(match text("registry").or_else(|| text("hub")) {
        Some(registry) if !name.starts_with(registry) => {
            format!("{}/{name}", registry.trim_end_matches('/'))
        }
        _ => name.to_string(),
    })
}

/// Length of the `{{ … }}` that `text` starts with.
fn action_len(text: &str) -> Option<usize> {
    if text.starts_with("{{/*") || text.starts_with("{{- /*") {
        return text.find("*/").and_then(|i| Some(i + text[i..].find("}}")? + 2));
    }
    let mut quote = None;
    for (i, c) in text.char_indices().skip(2) {
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => {}
            None if matches!(c, '"' | '`') => quote = Some(c),
            None if text[i..].starts_with("}}") => return Some(i + 2),
            None => {}
        }
    }
    None
}

/// Where the block that `line` is in ends, past its `end`.
fn inline_end(line: &str) -> Option<usize> {
    let (mut at, mut depth) = (0, 1);
    while let Some(open) = line[at..].find("{{").map(|i| at + i) {
        let len = action_len(&line[open..])?;
        at = open + len;
        match inner(&line[open..at]).split_whitespace().next() {
            Some("if" | "with" | "range") => depth += 1,
            Some("end") => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(at);
        }
    }
    None
}

fn inner(action: &str) -> &str {
    let s = action.strip_prefix("{{").unwrap_or(action);
    let s = s.strip_suffix("}}").unwrap_or(s);
    s.strip_prefix('-').unwrap_or(s).trim_end_matches('-').trim()
}

/// `$name := value`
fn assigned(expression: &str) -> Option<(&str, &str)> {
    let (name, value) = expression.strip_prefix('$')?.split_once(":=")?;
    let name = name.trim();
    (!name.is_empty() && !name.contains([',', ' '])).then_some((name, value.trim()))
}

fn is_control(expression: &str) -> bool {
    let first = expression.split_whitespace().next().unwrap_or_default();
    matches!(
        first,
        "if" | "else"
            | "end"
            | "range"
            | "with"
            | "define"
            | "block"
            | "fail"
            | "break"
            | "continue"
    ) || first.starts_with("/*")
        || first.starts_with('$') && expression.contains('=')
}

fn literal(word: &str) -> Option<&str> {
    let inside = |q: char| word.strip_prefix(q).and_then(|w| w.strip_suffix(q));
    inside('"')
        .or_else(|| inside('`'))
        .or_else(|| (!word.is_empty() && word.chars().all(|c| c.is_ascii_digit())).then_some(word))
}

/// Split at `separator`, outside quotes and parentheses.
fn split(text: &str, separator: char) -> Vec<&str> {
    let (mut out, mut from) = (Vec::new(), 0);
    let (mut quote, mut depth) = (None, 0i32);
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '`' => quote = Some(c),
                '(' => depth += 1,
                ')' => depth -= 1,
                c if c == separator && depth == 0 => {
                    out.push(&text[from..i]);
                    from = i + c.len_utf8();
                }
                _ => {}
            },
        }
    }
    out.push(&text[from..]);
    out
}

fn tokens(text: &str) -> Vec<&str> {
    split(text.trim(), ' ').into_iter().map(str::trim).filter(|t| !t.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chart() -> Chart {
        let values = "image:\n  registry: ghcr.io\n  repository: shop/api\n  tag: ''\nregistry: r.io/x\n\
                      cart:\n  name: cart\nplain: a/b\nee:\n  enabled: false\n  image: {repository: shop/ee}\n";
        let helpers = "{{- define \"api.tag\" -}}{{ .Values.image.tag | default .Chart.AppVersion }}{{- end -}}\n\
            {{- define \"api.image\" -}}{{- if .Values.ee.enabled -}}{{ include \"ee.image\" . }}{{- else -}}\
            {{- $d := dict \"i\" .Values.image -}}{{ include \"base\" $d }}{{- end -}}{{- end -}}\n\
            {{ define \"cart.image\" }}{{ .Values.registry }}/{{ .Values.cart.name }}{{ end }}\n\
            {{ define \"printed_image\" }}\n  {{- $r := .Values.none | default .Values.plain -}}\n  {{- $t := .Chart.AppVersion -}}\n  {{- printf \"%s:%s\" $r $t -}}\n{{- end }}\n\
            {{ define \"api.workerName\" }}\n{{ include \"api.fullname\" . }}-worker\n{{ end }}\n";
        Chart::new("name: api\nappVersion: '1.2'\n", values, [helpers].into_iter())
    }

    #[test]
    fn expressions() {
        let c = chart();
        let show = |t: &str| c.render(t).replace(HOLE, "?");
        for (template, want) in [
            (
                "{{ .Values.image.registry }}/{{ .Values.image.repository }}:{{ .Values.image.tag | default .Chart.AppVersion }}",
                "ghcr.io/shop/api:1.2",
            ),
            ("\"{{ $.Values.plain }}:{{ include \"api.tag\" . }}\"", "\"a/b:1.2\""),
            (
                "x {{ printf \"%s/%s\" .Values.registry .Values.cart.name | quote }}",
                "x r.io/x/cart",
            ),
            ("x {{ default \"z\" .Values.none }}", "x z"),
            ("n: {{ include \"api.fullname\" . }}-web", "n: api-web"),
            (
                "i: {{ include \"common.image\" (dict \"root\" .Values.image) }}",
                "i: ghcr.io/shop/api",
            ),
            ("i: {{ include \"api.image\" . }}", "i: ghcr.io/shop/api"),
            ("i: {{ include \"cart.image\" . }}", "i: r.io/x/cart"),
            ("i: {{ if (eq \"-\" .) }}\"\"{{ else }}{{ . }}{{ end }} z", "i: \"\" z"),
            (
                "{{ $d := dict \"service\" .Values.image }}\ni: {{ include \"base.image\" $d }}",
                "\ni: ghcr.io/shop/api",
            ),
            ("{{ $c := .Values.cart }}\ni: {{ $c.name }}", "\ni: cart"),
            ("{{ $a := $a }}{{ $a }}", ""),
            (
                "{{ $r := .Values.none | default .Values.plain }}\ni: {{ include \"image_ref\" (dict \"repository\" $r \"tag\" \"1\") }}",
                "\ni: a/b",
            ),
            ("i: {{ template \"printed_image\" . }}", "i: a/b:1.2"),
            ("n: {{ include \"api.workerName\" . }}", "n: api-worker"),
            ("i: {{ .Values.nope }}{{ $x.y }}", "i: ??"),
            ("i: {{ \"}}\" }}", "i: }}"),
            ("i: {{ unclosed", "i: "),
        ] {
            assert_eq!(show(template), want, "{template}");
        }
    }

    #[test]
    fn lines_stay_where_they_were() {
        let t = "a: 1\n{{- if .Values.x }}\nb: 2\n{{- else }}\nb: 3\n{{- end }}\n{{/* x\ny */}}\nc: 4\n";
        let out = chart().render(t);
        assert_eq!(out.lines().count(), t.lines().count());
        assert_eq!(yaml::single(&out).unwrap().get("c").unwrap().line(), 9);
    }

    #[test]
    fn endless_includes_end() {
        let c = Chart::new("name: x", "", ["{{ define \"image\" }}{{ include \"image\" . }}{{ include \"image2\" . }}{{ end }}{{ define \"image2\" }}{{ include \"image\" . }}{{ end }}"].into_iter());
        assert_eq!(c.render("i: {{ include \"image\" . }}").replace(HOLE, "?"), "i: ?");
    }
}
