//! Containers defined in Terraform, with variables at their defaults.
//!
//! No provider is asked and no state is read. References are followed through locals,
//! variables, and modules that are in the same repository; whatever a provider would have to
//! answer is a hole.

mod parse;

use super::network;
use super::workload::{Container, Workload};
use super::yaml::{self, Node};
use super::{HOLE, is_known, join, show};
use parse::{Block, Body, Expr, Piece};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::{Rc, Weak};

/// Expressions evaluated for one root module. Modules can call each other without end.
const MAX_STEPS: usize = 200_000;
const MAX_DEPTH: usize = 60;
const MAX_NESTED: usize = 150;
const MAX_MODULES: usize = 8;
const MAX_COPIES: usize = 100;
/// Longest text that is put together.
const MAX_TEXT: usize = 100_000;
/// A node has room for a line only, and a module has several files.
const FILE: usize = 10_000_000;

pub struct Config<'a> {
    files: Vec<&'a str>,
    modules: BTreeMap<String, Body>,
    /// Values for a root module, from its `.tfvars`.
    set: HashMap<String, Body>,
    read: &'a dyn Fn(&str) -> Option<&'a str>,
    steps: Cell<usize>,
    /// Expressions being evaluated right now, one inside the other.
    nested: Cell<usize>,
}

/// One use of a module.
struct Scope<'c> {
    dir: &'c str,
    body: &'c Body,
    /// Values for a root module.
    inputs: HashMap<String, Node>,
    call: Option<Call<'c>>,
    depth: usize,
    known: RefCell<HashMap<String, Node>>,
    /// Names being looked up, which must not need themselves.
    open: RefCell<BTreeSet<String>>,
    /// Modules called from here, by the line of the call.
    inner: RefCell<HashMap<usize, Rc<Scope<'c>>>>,
}

/// Where a module gets its inputs. They are worked out when needed: most never are.
struct Call<'c> {
    from: Weak<Scope<'c>>,
    block: &'c Block,
    names: Vec<(String, Node)>,
}

/// Names that only exist inside an expression: `each`, or what a `for` counts with.
type Names<'n> = &'n [(String, Node)];

fn hole() -> Node {
    Node::Scalar(HOLE.to_string(), 0)
}

fn text(value: impl Into<String>, line: usize) -> Node {
    Node::Scalar(value.into(), line)
}

/// Known, and not nothing.
fn says(node: &Node) -> bool {
    match node {
        Node::Null => false,
        Node::Scalar(t, _) => is_known(t),
        _ => true,
    }
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

impl<'a> Config<'a> {
    /// `files` are paths and texts; `read` gets any other file, for templates.
    pub fn new(
        files: impl Iterator<Item = (&'a str, &'a str)>,
        read: &'a dyn Fn(&str) -> Option<&'a str>,
    ) -> Config<'a> {
        let mut config = Config {
            files: Vec::new(),
            modules: BTreeMap::new(),
            set: HashMap::new(),
            read,
            steps: Cell::new(0),
            nested: Cell::new(0),
        };
        for (path, content) in files {
            let dir = dir_of(path).to_string();
            let from = config.files.len() * FILE;
            let into = if path.ends_with(".tf") {
                config.modules.entry(dir).or_default()
            } else if path.ends_with(".auto.tfvars") || path.ends_with("terraform.tfvars") {
                config.set.entry(dir).or_default()
            } else {
                continue;
            };
            config.files.push(path);
            into.extend(parse::file(content, from));
        }
        config
    }

    /// Every workload, with the file that holds its image. A module that others here call is
    /// read once for each call.
    pub fn workloads(&self) -> Vec<(String, Workload)> {
        let mut called = BTreeSet::new();
        for (dir, body) in &self.modules {
            called.extend(calls(body).filter_map(|(_, source)| join(dir, source)));
        }
        let mut out: Vec<(String, Workload)> = Vec::new();
        for (dir, body) in self.modules.iter().filter(|(dir, _)| !called.contains(*dir)) {
            self.steps.set(MAX_STEPS);
            let empty = Rc::new(Scope::new(dir, body, HashMap::new(), 0));
            let set = self.set.get(dir).map_or(&[][..], |b| &b.values);
            let inputs =
                set.iter().map(|v| (v.name.clone(), self.eval(&v.value, &empty, &[], 0))).collect();
            self.collect(&Rc::new(Scope::new(dir, body, inputs, 0)), &mut out);
        }
        out
    }

    fn collect<'c>(&'c self, scope: &Rc<Scope<'c>>, out: &mut Vec<(String, Workload)>) {
        for block in &scope.body.blocks {
            let (kind, label) = match (block.kind.as_str(), block.labels.as_slice()) {
                ("resource", [kind, label]) => (kind.as_str(), label),
                ("module", [label]) => {
                    if let Some(inner) = self.enter(scope, block) {
                        self.collect(&inner, out);
                        continue;
                    }
                    ("module", label)
                }
                _ => continue,
            };
            if !block.body.mentions_image() {
                continue;
            }
            for names in self.copies(&block.body, scope) {
                let node = self.body(&block.body, scope, &names, 0);
                let mut containers = Vec::new();
                find(&node, false, &mut containers);
                if containers.is_empty() {
                    continue;
                }
                let called = ["metadata.name", "name", "family", "function_name", "service_name"]
                    .iter()
                    .find_map(|k| node.text_at(k).filter(|t| is_known(t)));
                let mut name = called.unwrap_or(label).to_string();
                if name.is_empty() {
                    name = label.clone();
                }
                // Containers of one resource can come from different files.
                let mut by_file: BTreeMap<usize, Vec<Container>> = BTreeMap::new();
                for mut c in containers {
                    let line = if c.line == 0 { block.line } else { c.line };
                    c.line = line % FILE;
                    for s in &mut c.said {
                        s.line = if s.line == 0 { c.line } else { s.line % FILE };
                    }
                    if c.name.is_empty() {
                        c.name = name.clone();
                    }
                    by_file.entry(line / FILE).or_default().push(c);
                }
                for (file, containers) in by_file {
                    let path = self.files.get(file).copied().unwrap_or_default().to_string();
                    let kind = kind.to_string();
                    out.push((
                        path,
                        Workload { kind, name: name.clone(), containers, ..Default::default() },
                    ));
                }
            }
        }
    }

    /// `for_each` makes several of a thing. When what it counts is not known, there is one.
    fn copies<'c>(&'c self, body: &Body, scope: &Rc<Scope<'c>>) -> Vec<Vec<(String, Node)>> {
        let Some(each) = body.get("for_each") else { return vec![Vec::new()] };
        let one = |key: Node, value: Node| {
            let each = Node::Map(vec![("key".into(), key), ("value".into(), value)], 0);
            vec![("each".to_string(), each)]
        };
        let out: Vec<_> = match self.eval(each, scope, &[], 0) {
            Node::Map(entries, _) => {
                entries.into_iter().take(MAX_COPIES).map(|(k, v)| one(text(k, 0), v)).collect()
            }
            Node::List(items, _) => {
                items.into_iter().take(MAX_COPIES).map(|v| one(v.clone(), v)).collect()
            }
            _ => Vec::new(),
        };
        if out.is_empty() { vec![one(hole(), hole())] } else { out }
    }

    /// The module that a `module` block calls, if it is here.
    fn enter<'c>(&'c self, scope: &Rc<Scope<'c>>, block: &'c Block) -> Option<Rc<Scope<'c>>> {
        if let Some(inner) = scope.inner.borrow().get(&block.line) {
            return Some(inner.clone());
        }
        let source = block.body.source().filter(|_| scope.depth < MAX_MODULES)?;
        let (dir, body) = self.modules.get_key_value(&join(scope.dir, source)?)?;
        let names = self.copies(&block.body, scope).into_iter().next().unwrap_or_default();
        let call = Some(Call { from: Rc::downgrade(scope), block, names });
        let inner =
            Rc::new(Scope { call, ..Scope::new(dir, body, HashMap::new(), scope.depth + 1) });
        scope.inner.borrow_mut().insert(block.line, inner.clone());
        Some(inner)
    }

    fn body<'c>(&'c self, body: &Body, scope: &Rc<Scope<'c>>, names: Names, depth: usize) -> Node {
        let mut out: Vec<(String, Node)> = Vec::new();
        if depth > MAX_DEPTH {
            return Node::Null;
        }
        for v in &body.values {
            out.push((v.name.clone(), at_line(self.eval(&v.value, scope, names, depth), v.line)));
        }
        for block in &body.blocks {
            // `dynamic "x" { content { … } }` stands for blocks called x.
            let (kind, inner) = match (block.kind.as_str(), block.labels.first()) {
                ("dynamic", Some(kind)) => {
                    match block.body.blocks.iter().find(|b| b.kind == "content") {
                        Some(content) => (kind, &content.body),
                        None => continue,
                    }
                }
                _ => (&block.kind, &block.body),
            };
            out.push((kind.clone(), self.body(inner, scope, names, depth + 1)));
        }
        Node::Map(out, body.blocks.first().map_or(0, |b| b.line))
    }

    fn eval<'c>(&'c self, expr: &Expr, scope: &Rc<Scope<'c>>, names: Names, depth: usize) -> Node {
        let steps = self.steps.get();
        let nested = self.nested.get();
        if steps == 0 || depth >= MAX_DEPTH || nested >= MAX_NESTED {
            return hole();
        }
        self.steps.set(steps - 1);
        self.nested.set(nested + 1);
        let out = self.value(expr, scope, names, depth);
        self.nested.set(nested);
        out
    }

    fn value<'c>(&'c self, expr: &Expr, scope: &Rc<Scope<'c>>, names: Names, depth: usize) -> Node {
        let eval = |e: &Expr| self.eval(e, scope, names, depth + 1);
        match expr {
            Expr::Null => Node::Null,
            Expr::Unknown => hole(),
            Expr::Text(pieces, line) => match pieces.as_slice() {
                // `"${x}"` is x, whatever that is.
                [Piece::Value(e)] => at_line(eval(e), *line),
                _ => text(self.fill(pieces, scope, names, depth), *line),
            },
            Expr::List(items, line) => Node::List(items.iter().map(eval).collect(), *line),
            Expr::Map(entries, line) => {
                let entries = entries.iter().map(|(k, v, line)| {
                    let key = eval(k).text().unwrap_or(&HOLE.to_string()).to_string();
                    (key, at_line(eval(v), *line))
                });
                Node::Map(entries.collect(), *line)
            }
            Expr::Path(base, steps) => {
                let steps: Vec<String> = steps
                    .iter()
                    .map(|s| eval(s).text().map_or(HOLE.to_string(), str::to_string))
                    .collect();
                self.reference(base, &steps, scope, names)
            }
            Expr::In(value, steps) => {
                let steps: Vec<String> = steps
                    .iter()
                    .map(|s| eval(s).text().map_or(HOLE.to_string(), str::to_string))
                    .collect();
                inside(eval(value), &steps)
            }
            Expr::Same(a, b, wanted) => {
                let (a, b) = (eval(a), eval(b));
                let sure = |n: &Node| *n == Node::Null || says(n) || n.text() == Some("");
                if !sure(&a) || !sure(&b) {
                    return hole();
                }
                let same = match (&a, &b) {
                    (Node::Scalar(a, _), Node::Scalar(b, _)) => a == b,
                    (a, b) => a == b,
                };
                text((same == *wanted).to_string(), 0)
            }
            Expr::If(test, yes, no) => match eval(test).text() {
                Some("true") => eval(yes),
                Some("false") => eval(no),
                _ => {
                    let yes = eval(yes);
                    let empty = matches!(&yes, Node::List(items, _) if items.is_empty());
                    if says(&yes) && !empty { yes } else { eval(no) }
                }
            },
            Expr::For { names: (k, v), over, key, value } => {
                let entries = match eval(over) {
                    Node::Map(entries, _) => entries,
                    Node::List(items, _) => {
                        items.into_iter().enumerate().map(|(i, n)| (i.to_string(), n)).collect()
                    }
                    _ => return hole(),
                };
                let mut out = Vec::new();
                for (at, node) in entries.into_iter().take(MAX_COPIES) {
                    let mut inner = vec![(v.clone(), node)];
                    inner.extend(k.clone().map(|k| (k, text(at, 0))));
                    inner.extend(names.iter().cloned());
                    let eval = |e: &Expr| self.eval(e, scope, &inner, depth + 1);
                    let key = key.as_ref().map(|k| eval(k).text().unwrap_or_default().to_string());
                    out.push((key.unwrap_or_default(), eval(value)));
                }
                match key {
                    Some(_) => Node::Map(out, 0),
                    None => Node::List(out.into_iter().map(|(_, n)| n).collect(), 0),
                }
            }
            Expr::Call(name, args) => self.call(name, args, scope, names, depth),
        }
    }

    fn fill<'c>(
        &'c self,
        pieces: &[Piece],
        scope: &Rc<Scope<'c>>,
        names: Names,
        depth: usize,
    ) -> String {
        let mut out = String::new();
        for piece in pieces {
            match piece {
                Piece::Text(t) => out.push_str(t),
                Piece::Value(e) => match self.eval(e, scope, names, depth + 1) {
                    Node::Scalar(t, _) => out.push_str(&t),
                    _ => out.push(HOLE),
                },
            }
            if out.len() > MAX_TEXT {
                return HOLE.to_string();
            }
        }
        out
    }

    fn reference<'c>(
        &'c self,
        base: &str,
        steps: &[String],
        scope: &Rc<Scope<'c>>,
        names: Names,
    ) -> Node {
        if let Some((_, node)) = names.iter().find(|(n, _)| n == base) {
            return inside(node.clone(), steps);
        }
        let Some((first, rest)) = steps.split_first() else { return hole() };
        match base {
            "path" if first == "module" => text(".", 0),
            "var" | "local" => inside(self.named(base, first, scope), rest),
            "module" => {
                let block = scope
                    .body
                    .blocks
                    .iter()
                    .find(|b| b.kind == "module" && b.labels.first() == Some(first));
                let (Some(block), Some((output, rest))) = (block, rest.split_first()) else {
                    return hole();
                };
                let Some(inner) = self.enter(scope, block) else { return hole() };
                let found = inner
                    .body
                    .blocks
                    .iter()
                    .find(|b| b.kind == "output" && b.labels.first() == Some(output));
                let value = found.and_then(|b| b.body.get("value"));
                value.map_or(hole(), |v| inside(self.eval(v, &inner, &[], 1), rest))
            }
            // The registry's address depends on the account, the rest is in the name.
            "aws_ecr_repository" if rest.last().is_some_and(|r| r == "repository_url") => {
                let block = scope.body.blocks.iter().find(|b| b.labels == [base, first.as_str()]);
                let name = block.and_then(|b| b.body.get("name"));
                let each = rest.first().filter(|_| rest.len() == 2);
                let each = each.map_or(hole(), |k| text(k, 0));
                let each = Node::Map(vec![("key".into(), each.clone()), ("value".into(), each)], 0);
                let name = name.map(|n| self.eval(n, scope, &[("each".into(), each)], 1));
                match name.as_ref().and_then(Node::text).filter(|t| is_known(t)) {
                    Some(name) => text(format!("{HOLE}/{name}"), 0),
                    None => hole(),
                }
            }
            _ => hole(),
        }
    }

    fn named<'c>(&'c self, base: &str, name: &str, scope: &Rc<Scope<'c>>) -> Node {
        let key = format!("{base}.{name}");
        if let Some(node) = scope.known.borrow().get(&key) {
            return node.clone();
        }
        if !scope.open.borrow_mut().insert(key.clone()) {
            return hole();
        }
        let blocks = scope.body.blocks.iter();
        let node = if base == "local" {
            let mut locals = blocks.filter(|b| b.kind == "locals");
            let value = locals.find_map(|b| b.body.values.iter().find(|v| v.name == name));
            value.map_or(hole(), |v| at_line(self.eval(&v.value, scope, &[], 1), v.line))
        } else if let Some(node) = scope.inputs.get(name) {
            node.clone()
        } else if let Some((call, value)) =
            scope.call.as_ref().and_then(|c| Some((c, c.block.body.get(name)?)))
        {
            let from = call.from.upgrade();
            from.map_or(hole(), |from| self.eval(value, &from, &call.names, 1))
        } else {
            let mut variables = blocks.filter(|b| b.kind == "variable");
            let default = variables.find(|b| b.labels.first().is_some_and(|l| l == name));
            let default = default.and_then(|b| b.body.values.iter().find(|v| v.name == "default"));
            default.map_or(hole(), |v| at_line(self.eval(&v.value, scope, &[], 1), v.line))
        };
        scope.open.borrow_mut().remove(&key);
        scope.known.borrow_mut().insert(key, node.clone());
        node
    }

    fn call<'c>(
        &'c self,
        name: &str,
        args: &[Expr],
        scope: &Rc<Scope<'c>>,
        names: Names,
        depth: usize,
    ) -> Node {
        let mut values = args.iter().map(|a| self.eval(a, scope, names, depth + 1));
        match name {
            "jsonencode" | "jsondecode" | "yamlencode" | "yamldecode" | "tostring" | "tolist"
            | "toset" | "tomap" | "sensitive" | "nonsensitive" | "trimspace" | "flatten"
            | "compact" => values.next().unwrap_or(Node::Null),
            "coalesce" | "try" => {
                let there = |v: &Node| *v != Node::Null && v.text() != Some("");
                let values: Vec<Node> = values.filter(there).collect();
                // Something in part known is better than nothing at all.
                let known = |v: &&Node| v.text().is_none_or(|t| t.chars().any(|c| c != HOLE));
                values.iter().find(known).cloned().unwrap_or(hole())
            }
            "one" => inside(values.next().unwrap_or(Node::Null), &["0".into()]),
            "merge" => {
                let mut out: Vec<(String, Node)> = Vec::new();
                for (key, value) in values.flat_map(|v| v.entries().to_vec()) {
                    match out.iter_mut().find(|(k, _)| *k == key) {
                        Some(old) => old.1 = value,
                        None => out.push((key, value)),
                    }
                }
                Node::Map(out, 0)
            }
            "concat" => Node::List(values.flat_map(|v| v.items().to_vec()).collect(), 0),
            "lookup" => {
                let (Some(map), Some(key)) = (values.next(), values.next()) else { return hole() };
                let found = key.text().and_then(|k| map.get(k)).cloned();
                found.or_else(|| values.next()).unwrap_or(hole())
            }
            "split" | "join" | "zipmap" => {
                let (Some(a), Some(b)) = (values.next(), values.next()) else { return hole() };
                match (name, a.text(), b.text()) {
                    ("split", Some(by), Some(t)) if is_known(by) => {
                        Node::List(t.split(by).map(|t| text(t, 0)).collect(), 0)
                    }
                    ("join", Some(by), _) if !b.items().is_empty() => {
                        let known = |n: &Node| n.text().map_or(HOLE.to_string(), str::to_string);
                        let items: Vec<String> = b.items().iter().map(known).collect();
                        text(items.join(by), 0)
                    }
                    ("zipmap", ..) => {
                        let keys = a.items().iter().filter_map(Node::text).map(str::to_string);
                        Node::Map(keys.zip(b.items().iter().cloned()).collect(), 0)
                    }
                    _ => hole(),
                }
            }
            "format" => {
                let Some(Node::Scalar(pattern, line)) = values.next() else { return hole() };
                let mut out = String::new();
                for (i, part) in pattern.split("%s").enumerate() {
                    if i > 0 {
                        let value = values.next();
                        let value = value.as_ref().and_then(Node::text);
                        out.push_str(value.unwrap_or(&HOLE.to_string()));
                    }
                    out.push_str(part);
                }
                if out.contains('%') { hole() } else { text(out, line) }
            }
            "file" | "templatefile" => {
                let path = values.next();
                let path = path.as_ref().and_then(Node::text).and_then(|p| join(scope.dir, p));
                let Some(content) = path.and_then(|p| (self.read)(&p)) else { return hole() };
                if name == "file" {
                    return text(content, 0);
                }
                let inner = values.next().map(|v| v.entries().to_vec()).unwrap_or_default();
                text(self.fill(&parse::template(content), scope, &inner, depth + 1), 0)
            }
            _ => hole(),
        }
    }
}

impl<'c> Scope<'c> {
    fn new(dir: &'c str, body: &'c Body, inputs: HashMap<String, Node>, depth: usize) -> Scope<'c> {
        Scope {
            dir,
            body,
            inputs,
            call: None,
            depth,
            known: RefCell::default(),
            open: RefCell::default(),
            inner: RefCell::default(),
        }
    }
}

fn calls(body: &Body) -> impl Iterator<Item = (&Block, &str)> {
    body.blocks.iter().filter(|b| b.kind == "module").filter_map(|b| Some((b, b.body.source()?)))
}

/// Give a value the line it is used on, if it has none of its own.
fn at_line(node: Node, line: usize) -> Node {
    match node {
        Node::Scalar(t, 0) => Node::Scalar(t, line),
        Node::List(items, 0) => Node::List(items, line),
        Node::Map(entries, 0) => Node::Map(entries, line),
        node => node,
    }
}

fn inside(mut node: Node, steps: &[String]) -> Node {
    for step in steps {
        node = match (&node, step.parse::<usize>()) {
            (Node::Map(..), _) => match node.get(step) {
                Some(n) => n.clone(),
                // Known not to be there, unless a key is unknown.
                None if node.entries().iter().all(|(k, _)| is_known(k)) && is_known(step) => {
                    Node::Null
                }
                None => return hole(),
            },
            (Node::List(items, _), Ok(i)) => items.get(i).cloned().unwrap_or(Node::Null),
            _ => return hole(),
        };
    }
    node
}

/// Containers in a resource. `image` alone is not enough: virtual machines have one too.
fn find(node: &Node, listed: bool, out: &mut Vec<Container>) {
    let mut push = |of: &Node, image: &Node, name: Option<&str>, init: bool| {
        let Some(t) = image.text().filter(|t| !t.is_empty()) else { return };
        out.push(Container {
            name: name.map(show).unwrap_or_default(),
            image: t.to_string(),
            line: image.line(),
            init,
            said: network::configured(of).0,
            ..Default::default()
        });
    };
    if listed && let Some(image) = node.get("image") {
        push(node, image, node.text_at("name"), false);
    }
    for (key, value) in node.entries() {
        match key.as_str() {
            // Lambda, App Runner.
            "image_uri" | "image_identifier" => push(node, value, None, false),
            "container" | "containers" | "init_container" | "container_definitions" => {
                let init = key == "init_container";
                // JSON in a text is YAML as well.
                let parsed = value.text().filter(|t| t.trim_start().starts_with(['[', '{']));
                let parsed = parsed.and_then(yaml::single).map(|n| all_at(n, value.line()));
                let value = parsed.as_ref().unwrap_or(value);
                let mut one = |c: &Node, name: Option<&str>| {
                    if let Some(image) = c.get("image") {
                        push(c, image, c.text_at("name").or(name), init);
                    }
                };
                one(value, None);
                value.items().iter().for_each(|c| one(c, None));
                // Modules often take a map from names to containers.
                value.entries().iter().for_each(|(name, c)| one(c, Some(name)));
            }
            _ => {}
        }
    }
    for (key, value) in node.entries() {
        if !matches!(
            key.as_str(),
            "container" | "containers" | "init_container" | "container_definitions"
        ) {
            find(value, false, out);
        }
    }
    node.items().iter().for_each(|n| find(n, false, out));
}

/// Lines inside a text say nothing about the file.
fn all_at(node: Node, line: usize) -> Node {
    match node {
        Node::Scalar(t, _) => Node::Scalar(t, line),
        Node::List(items, _) => {
            Node::List(items.into_iter().map(|n| all_at(n, line)).collect(), line)
        }
        Node::Map(entries, _) => {
            Node::Map(entries.into_iter().map(|(k, v)| (k, all_at(v, line))).collect(), line)
        }
        Node::Null => Node::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(files: &[(&str, &str)]) -> Vec<String> {
        let other = |path: &str| files.iter().find(|(p, _)| *p == path).map(|(_, t)| *t);
        let config = Config::new(files.iter().copied(), &other);
        config
            .workloads()
            .iter()
            .flat_map(|(path, w)| {
                w.containers.iter().map(move |c| {
                    format!("{path}:{} {}/{}/{} {}", c.line, w.kind, w.name, c.name, show(&c.image))
                })
            })
            .collect()
    }

    #[test]
    fn a_kubernetes_deployment_with_variables() {
        let main = "variable \"tag\" {\n  default = \"1.2\"\n}\nlocals { repo = \"shop\" } # note\n\
                    resource \"kubernetes_deployment\" \"api\" {\n  metadata { name = \"api\" }\n  spec {\n    template {\n      spec {\n\
                    \x20       container {\n          name  = \"main\"\n          image = \"${local.repo}/api:${var.tag}\"\n        }\n      }\n    }\n  }\n}\n\
                    resource \"google_compute_instance\" \"vm\" {\n  boot_disk { initialize_params { image = \"debian\" } }\n}\n";
        assert_eq!(
            read(&[("main.tf", main)]),
            ["main.tf:12 kubernetes_deployment/api/main shop/api:1.2"]
        );
        let vars = ("terraform.tfvars", "tag = \"9\"\n");
        assert!(read(&[("main.tf", main), vars])[0].ends_with("shop/api:9"));
    }

    #[test]
    fn modules_get_their_inputs() {
        let service = "variable \"image\" {}\nvariable \"name\" { type = string }\nresource \"aws_ecs_task_definition\" \"this\" {\n\
                       \x20 family = var.name\n  container_definitions = jsonencode([\n    { name = \"app\", image = var.image },\n    merge(local.side, { cpu = 1 })\n  ])\n}\n\
                       locals {\n  side = {\n    name = \"side\"\n    image = \"envoy:1\"\n  }\n}\n";
        let images = "output \"all\" {\n  value = { api = \"${aws_ecr_repository.api.repository_url}:v1\" }\n}\n\
                      resource \"aws_ecr_repository\" \"api\" {\n  name = \"shop/api\"\n}\n";
        let root = "module \"images\" { source = \"../images\" }\nmodule \"api\" {\n  source = \"../service\"\n  name   = \"api\"\n  image  = module.images.all.api\n}\n";
        let got = read(&[("images/m.tf", images), ("live/m.tf", root), ("service/m.tf", service)]);
        assert_eq!(
            got,
            [
                "images/m.tf:2 aws_ecs_task_definition/api/app …/shop/api:v1",
                "service/m.tf:13 aws_ecs_task_definition/api/side envoy:1"
            ]
        );
    }

    #[test]
    fn choices_and_repetition() {
        let main = "variable \"image\" { default = \"\" }\n\
                    resource \"google_cloud_run_v2_service\" \"s\" {\n  for_each = toset([\"a\", \"b\"])\n  name = each.key\n  template {\n\
                    \x20   containers { image = var.image != \"\" ? var.image : \"r/${each.value}\" }\n  }\n}\n\
                    resource \"aws_lambda_function\" \"f\" {\n  image_uri = data.aws_ecr_image.x.uri\n}\n";
        assert_eq!(
            read(&[("m.tf", main)]),
            [
                "m.tf:6 google_cloud_run_v2_service/a/a r/a",
                "m.tf:6 google_cloud_run_v2_service/b/b r/b",
                "m.tf:10 aws_lambda_function/f/f …"
            ]
        );
    }

    #[test]
    fn definitions_in_text() {
        let main = "resource \"aws_ecs_task_definition\" \"a\" {\n  container_definitions = <<-EOT\n    [{\"name\": \"x\", \"image\": \"${var.i}/x\"}]\n  EOT\n}\n\
                    resource \"aws_ecs_task_definition\" \"b\" {\n  container_definitions = templatefile(\"${path.module}/b.json\", { img = \"y:1\" })\n}\n";
        let json = "[{\"name\": \"y\", \"image\": \"${img}\"}]\n";
        assert_eq!(
            read(&[("d/m.tf", main), ("d/b.json", json)]),
            [
                "d/m.tf:2 aws_ecs_task_definition/a/x …/x",
                "d/m.tf:7 aws_ecs_task_definition/b/y y:1"
            ]
        );
    }

    #[test]
    fn hostile_files_end() {
        let ring = "module \"m\" {\n  source = \"./\"\n  x = module.m.y\n}\noutput \"y\" { value = var.x }\nlocals { a = local.b, b = local.a }\nresource \"r\" \"r\" { image_uri = \"${local.a}${module.m.y}\" }\n";
        read(&[("a/m.tf", ring), ("m.tf", "module \"a\" { source = \"./a\" }\n")]);
        let grow: String = (1..60)
            .map(|i| format!("  a{i} = \"${{local.a{p}}}${{local.a{p}}}\"\n", p = i - 1))
            .collect();
        read(&[(
            "m.tf",
            &format!(
                "locals {{\n  a0 = \"xx\"\n{grow}}}\nresource \"r\" \"r\" {{ image_uri = local.a59 }}\n"
            ),
        )]);
        for open in ["[", "{", "(", "a { ", "\"${", "x = !", "[for a in "] {
            read(&[(
                "m.tf",
                &format!("resource \"r\" \"r\" {{ image_uri = {}", open.repeat(20_000)),
            )]);
        }
    }
}
