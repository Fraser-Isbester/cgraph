//! Answering what `value.rs` asks: which type a value has, so that a method called on it can be
//! told from others of the same name.

use super::{Hit, Linker, ModIx, SourceFile, enclosing_module, family, node_id};
use crate::outline::{Import, Language};
use crate::stdlib;
use cgraph_core::graph::{EdgeKind, NodeIx, NodeKind};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// Where an expression was written, which decides what its names mean.
#[derive(Clone, Copy, Debug)]
pub(super) struct Scope {
    pub module: ModIx,
    pub symbol: NodeIx,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Thing {
    /// The function, type or constant itself.
    Named(NodeIx),
    Module(ModIx),
    /// Something of this type, or lists of it, lists of those, and so on.
    Value(NodeIx, u8),
    /// Comes from the language or from a package whose source is not here.
    Outside,
}

#[derive(Default)]
pub(super) struct Values {
    /// What functions return and constants hold.
    of: HashMap<NodeIx, (Scope, String)>,
    fields: HashMap<(NodeIx, String), (Scope, String)>,
    owners: HashMap<NodeIx, NodeIx>,
    local_imports: HashMap<NodeIx, Vec<Import>>,
    known: RefCell<HashMap<NodeIx, Option<Thing>>>,
}

const MAX_DEPTH: u32 = 12;

impl Linker {
    pub(super) fn note_values(&mut self, files: &[&SourceFile]) {
        for f in files {
            let Some(o) = f.outline.as_deref() else { continue };
            let file = self.graph.find(&node_id(&f.repo, &f.path, "")).expect("file was placed");
            for (i, s) in o.symbols.iter().enumerate() {
                let symbol = file + i as u32;
                let inline =
                    if s.kind == NodeKind::Module { &s.qual } else { enclosing_module(o, i) };
                let key = (f.repo.clone(), f.path.clone(), inline.to_string());
                let Some(&module) = self.module_of.get(&key) else { continue };
                let scope = Scope { module, symbol };
                if let Some(of) = &s.of {
                    self.values.of.insert(symbol, (scope, of.clone()));
                }
                for (field, what) in &s.fields {
                    if field.is_empty() {
                        // Go: embedded, so its methods are the type's own.
                        let path = what.trim_start_matches(':').to_string();
                        self.bases.entry(symbol).or_insert((module, Vec::new())).1.push(path);
                    } else {
                        let key = (symbol, field.clone());
                        self.values.fields.insert(key, (scope, what.clone()));
                    }
                }
                if let Some(owner) = &s.owner
                    && let Some(ty) = self.owner_type(module, file + s.parent, owner)
                {
                    self.values.owners.insert(symbol, ty);
                }
            }
            for i in &o.imports {
                if let Some(local) = i.local {
                    let imports = self.values.local_imports.entry(file + local).or_default();
                    imports.push(i.clone());
                }
            }
        }
    }

    /// The type around a symbol, or the symbol if it is one.
    pub(super) fn own_type(&self, symbol: NodeIx) -> Option<NodeIx> {
        self.values.owners.get(&symbol).copied().or_else(|| {
            let kind = self.graph.node(symbol).kind;
            matches!(kind, NodeKind::Type | NodeKind::Interface).then_some(symbol)
        })
    }

    /// The method `name` of what `on` evaluates to. The outer `None` means that nothing is known
    /// about the value, the inner that it is known to have no such method here.
    pub(super) fn method_on(&self, scope: Scope, on: &str, name: &str) -> Option<Option<NodeIx>> {
        if matches!(on, "=super" | "=super()") {
            let ty = self.own_type(scope.symbol)?;
            return Some(self.inherited(ty, name));
        }
        let thing = self.evaluate(scope, on, 0)?;
        self.member_of(thing, name)
    }

    pub(super) fn member_of(&self, thing: Thing, name: &str) -> Option<Option<NodeIx>> {
        match self.held(thing, 0)? {
            Thing::Value(ty, 0) | Thing::Named(ty) => Some(self.method(ty, name)),
            Thing::Module(m) => Some(match self.lookup(m, &[name], 0) {
                Some(Hit::Node(n)) => Some(n),
                _ => None,
            }),
            Thing::Value(..) | Thing::Outside => Some(None),
        }
    }

    pub(super) fn evaluate(&self, scope: Scope, text: &str, depth: u32) -> Option<Thing> {
        if depth > MAX_DEPTH {
            return None;
        }
        let (base, rest) = text.split_at_checked(1)?;
        if base == "!" {
            return Some(Thing::Outside);
        }
        let many = rest.len() - rest.trim_start_matches("[]").len();
        let rest = &rest[many..];
        let end = rest.find(['/', '(', '[']).unwrap_or(rest.len());
        let (path, mut steps) = rest.split_at(end);
        let mut thing = if base == ":" {
            self.typed(scope, path, (many / 2) as u8, depth)?
        } else {
            self.named(scope, path, depth)?
        };
        while !steps.is_empty() {
            if let Some(after) = steps.strip_prefix("()") {
                thing = self.called(thing, depth)?;
                steps = after;
            } else if let Some(after) = steps.strip_prefix("[]") {
                thing = match self.held(thing, depth)? {
                    Thing::Value(ty, many) if many > 0 => Thing::Value(ty, many - 1),
                    Thing::Outside => Thing::Outside,
                    _ => return None,
                };
                steps = after;
            } else {
                let after = steps.strip_prefix('/')?;
                let end = after.find(['/', '(', '[']).unwrap_or(after.len());
                let (name, after) = after.split_at(end);
                let (next, rest) = match after.strip_prefix("()") {
                    Some(rest) => (self.step(thing, name, true, depth)?, rest),
                    None => (self.step(thing, name, false, depth)?, after),
                };
                (thing, steps) = (next, rest);
            }
        }
        Some(thing)
    }

    fn typed(&self, scope: Scope, path: &str, many: u8, depth: u32) -> Option<Thing> {
        match self.named(scope, path, depth)? {
            Thing::Named(n) => {
                let n = self.twins.get(&n).copied().unwrap_or(n);
                let kind = self.graph.node(n).kind;
                if kind == NodeKind::Alias
                    && let Some(Thing::Value(ty, more)) = self.value_of(n, depth)
                {
                    return Some(Thing::Value(ty, many.saturating_add(more)));
                }
                matches!(kind, NodeKind::Type | NodeKind::Interface | NodeKind::Alias)
                    .then_some(Thing::Value(n, many))
            }
            Thing::Value(ty, more) => Some(Thing::Value(ty, many.saturating_add(more))),
            Thing::Outside => Some(Thing::Outside),
            Thing::Module(_) => None,
        }
    }

    /// What a dotted name stands for where it is written.
    pub(super) fn named(&self, scope: Scope, path: &str, depth: u32) -> Option<Thing> {
        if path == "self" {
            return self.own_type(scope.symbol).map(|ty| Thing::Value(ty, 0));
        }
        let of = |hit| match hit {
            Hit::Node(n) => Thing::Named(n),
            Hit::Module(m) => Thing::Module(m),
        };
        let parts: Vec<&str> = path.split('.').collect();
        let mut local = self.values.local_imports.get(&scope.symbol).into_iter().flatten();
        let local = local.rfind(|i| i.binds == parts[0]);
        // A lookup that cannot go all the way stops early, so take only what got there.
        for cut in (1..=parts.len()).rev() {
            let hit = match local {
                Some(import) => self.follow(scope.module, import, &parts[1..cut], 0),
                None => self.lookup(scope.module, &parts[..cut], 0),
            };
            let Some(hit) = hit.or_else(|| self.undeclared_crate(scope.module, &parts[..cut]))
            else {
                continue;
            };
            let exact = match hit {
                Hit::Node(n) => cut == 1 || self.graph.node(n).name == parts[cut - 1],
                Hit::Module(_) => true,
            };
            if exact {
                let start = of(hit);
                return parts[cut..]
                    .iter()
                    .try_fold(start, |thing, name| self.step(thing, name, false, depth));
            }
        }
        let head = parts[0];
        let module = &self.modules[scope.module];
        // Python keeps its module variables here, for want of a symbol.
        if let Some((at, what)) = self.values.fields.get(&(module.node, head.to_string())) {
            let start = self.evaluate(*at, what, depth + 1)?;
            return parts[1..]
                .iter()
                .try_fold(start, |thing, name| self.step(thing, name, false, depth));
        }
        let language = module.language?;
        let outside = local.is_some()
            || module.imports.contains_key(head)
            || stdlib::is_builtin(language, head)
            || language == Language::Rust
                && (self.dependency(scope.module, head).is_some()
                    || stdlib::contains(language, head));
        outside.then_some(Thing::Outside)
    }

    /// `thing.name`, or `thing.name()` if `called`.
    fn step(&self, thing: Thing, name: &str, called: bool, depth: u32) -> Option<Thing> {
        let then = |found: Thing| if called { self.called(found, depth) } else { Some(found) };
        match self.held(thing, depth)? {
            Thing::Outside => Some(Thing::Outside),
            Thing::Module(m) => match self.lookup(m, &[name], 0) {
                Some(Hit::Node(n)) => then(Thing::Named(n)),
                Some(Hit::Module(m)) => then(Thing::Module(m)),
                None => {
                    let key = (self.modules[m].node, name.to_string());
                    let (at, what) = self.values.fields.get(&key)?;
                    then(self.evaluate(*at, what, depth + 1)?)
                }
            },
            Thing::Value(ty, 0) => {
                // Rust: `log()` often returns what the field `log` holds.
                if called && let Some(n) = self.method(ty, name) {
                    return then(Thing::Named(n));
                }
                if let Some((at, what)) = self.field(ty, name) {
                    return then(self.evaluate(*at, what, depth + 1)?);
                }
                match self.method(ty, name) {
                    Some(n) => then(Thing::Named(n)),
                    None if called && stdlib::gives_itself(name) => Some(Thing::Value(ty, 0)),
                    None => Some(Thing::Outside),
                }
            }
            Thing::Value(ty, many) => match () {
                _ if stdlib::gives_element(name) => Some(Thing::Value(ty, many - 1)),
                _ if stdlib::gives_all(name) || stdlib::gives_itself(name) => {
                    Some(Thing::Value(ty, many))
                }
                _ => Some(Thing::Outside),
            },
            Thing::Named(n) => {
                if let Some(found) = self.method(n, name) {
                    return then(Thing::Named(found));
                }
                if let Some((at, what)) = self.field(n, name) {
                    return then(self.evaluate(*at, what, depth + 1)?);
                }
                let node = self.graph.node(n);
                let derived = matches!(
                    name,
                    "default" | "from" | "try_from" | "from_str" | "from_iter" | "parse"
                );
                if called && derived && node.language == Some(Language::Rust) {
                    return Some(Thing::Value(n, 0));
                }
                None
            }
        }
    }

    fn called(&self, thing: Thing, depth: u32) -> Option<Thing> {
        match thing {
            Thing::Named(n) => match self.graph.node(n).kind {
                NodeKind::Function | NodeKind::Method => self.value_of(n, depth),
                // A constructor, or a conversion.
                NodeKind::Type | NodeKind::Interface | NodeKind::Alias => Some(Thing::Value(n, 0)),
                _ => None,
            },
            Thing::Outside => Some(Thing::Outside),
            _ => None,
        }
    }

    /// A constant is what it holds, and so is a property.
    fn held(&self, thing: Thing, depth: u32) -> Option<Thing> {
        match thing {
            Thing::Named(n)
                if matches!(self.graph.node(n).kind, NodeKind::Constant | NodeKind::Method) =>
            {
                match self.value_of(n, depth) {
                    Some(held) => Some(held),
                    // `const api = { load() { .. } }`
                    None => (self.graph.node(n).kind == NodeKind::Constant).then_some(thing),
                }
            }
            _ => Some(thing),
        }
    }

    fn value_of(&self, n: NodeIx, depth: u32) -> Option<Thing> {
        if let Some(known) = self.values.known.borrow().get(&n) {
            return *known;
        }
        let (scope, what) = self.values.of.get(&n)?;
        let thing = self.evaluate(*scope, what, depth + 1);
        let thing = match thing {
            Some(Thing::Named(other)) if other == n => None,
            Some(other) => self.held(other, depth + 1),
            None => None,
        };
        // Not found this deep down may still be found from further up.
        if thing.is_some() || depth == 0 {
            self.values.known.borrow_mut().insert(n, thing);
        }
        thing
    }

    fn field(&self, ty: NodeIx, name: &str) -> Option<&(Scope, String)> {
        self.upwards(ty, |t| self.values.fields.get(&(t, name.to_string())))
    }

    /// The first answer from a type and then what it is based on. Each is asked once, however many
    /// ways lead to it.
    fn upwards<T>(&self, ty: NodeIx, ask: impl Fn(NodeIx) -> Option<T>) -> Option<T> {
        let mut asked: Vec<NodeIx> = Vec::new();
        let mut next = vec![ty];
        while let Some(ty) = next.pop() {
            if asked.contains(&ty) {
                continue;
            }
            if let Some(found) = ask(ty) {
                return Some(found);
            }
            asked.push(ty);
            next.extend(self.bases_of(ty).iter().rev());
        }
        None
    }

    pub(super) fn bases_of(&self, ty: NodeIx) -> &[NodeIx] {
        self.parents.get(&ty).map_or(&[], Vec::as_slice)
    }

    /// Call when `bases` is complete.
    pub(super) fn find_parents(&mut self) {
        let mut types: Vec<NodeIx> = self.bases.keys().copied().collect();
        types.sort_unstable();
        // None are known while looking, so the order makes no difference.
        self.parents = types.into_iter().map(|ty| (ty, self.named_bases(ty).collect())).collect();
    }

    fn named_bases(&self, ty: NodeIx) -> impl Iterator<Item = NodeIx> {
        let known = self.bases.get(&ty);
        known.into_iter().flat_map(|(m, bases)| bases.iter().map(|b| (*m, b))).filter_map(
            move |(m, path)| {
                let parts: Vec<&str> = path.split('.').collect();
                match self.lookup(m, &parts, 0)? {
                    Hit::Node(n) if n != ty && self.graph.node(n).name == *parts.last()? => Some(n),
                    Hit::Node(n) if n != ty && parts.len() == 1 => Some(n),
                    _ => None,
                }
            },
        )
    }

    fn member(&self, ty: NodeIx, name: &str) -> Option<NodeIx> {
        self.upwards(ty, |t| self.members.get(&(t, name.to_string())).copied())
    }

    /// A method of a type, its own or inherited, wherever it is written.
    pub(super) fn method(&self, ty: NodeIx, name: &str) -> Option<NodeIx> {
        self.member(ty, name).or_else(|| self.elsewhere(ty, name))
    }

    pub(super) fn inherited(&self, ty: NodeIx, name: &str) -> Option<NodeIx> {
        self.bases_of(ty).iter().find_map(|&base| self.method(base, name))
    }

    /// What types have in common with what they implement: Go types with the interfaces whose
    /// methods they happen to have, and methods with the ones they stand in for.
    pub(super) fn implement(&mut self, files: &[&SourceFile]) {
        let mut found: Vec<(NodeIx, NodeIx, bool)> = Vec::new();
        for (&(ty, ref name), &method) in &self.members {
            // Go methods have no say in which interface they belong to.
            if !matches!(name.as_str(), "constructor" | "__init__" | "__new__")
                && self.graph.node(ty).language != Some(Language::Go)
                && let Some(base) = self.inherited(ty, name)
            {
                found.push((method, base, false));
            }
        }
        self.go_interfaces(files, &mut found);
        found.sort_unstable();
        for (from, to, inferred) in found {
            if from != to {
                self.edge(from, to, EdgeKind::Implements, inferred);
            }
        }
    }

    fn go_interfaces(&self, files: &[&SourceFile], found: &mut Vec<(NodeIx, NodeIx, bool)>) {
        type Methods = HashMap<String, (NodeIx, Option<u32>)>;
        let mut own: HashMap<NodeIx, Methods> = HashMap::new();
        let mut signatures: HashMap<NodeIx, u32> = HashMap::new();
        for f in files {
            let Some(o) = f.outline.as_deref().filter(|o| o.language == Language::Go) else {
                continue;
            };
            let file = self.graph.find(&node_id(&f.repo, &f.path, "")).expect("file was placed");
            for (i, s) in o.symbols.iter().enumerate() {
                signatures.extend(s.signature.map(|a| (file + i as u32, a)));
            }
        }
        for (&(ty, ref name), &method) in &self.members {
            if self.graph.node(ty).language == Some(Language::Go) {
                let signature = signatures.get(&method).copied();
                own.entry(ty).or_default().insert(name.clone(), (method, signature));
            }
        }
        // With what is embedded. Fails where that comes from outside, as what it has is unknown.
        fn all(
            this: &Linker,
            own: &HashMap<NodeIx, Methods>,
            ty: NodeIx,
            hops: u32,
        ) -> (Methods, bool) {
            let mut methods = own.get(&ty).cloned().unwrap_or_default();
            let embedded: Vec<NodeIx> = this.bases_of(ty).to_vec();
            let mut whole = this.bases.get(&ty).is_none_or(|(_, b)| b.len() == embedded.len());
            if hops < 8 {
                for base in embedded {
                    let (more, complete) = all(this, own, base, hops + 1);
                    whole &= complete;
                    for (name, method) in more {
                        methods.entry(name).or_insert(method);
                    }
                }
            }
            (methods, whole)
        }
        let mut having: HashMap<(&str, String), Vec<NodeIx>> = HashMap::new();
        let mut concrete: HashMap<NodeIx, Methods> = HashMap::new();
        let mut types: Vec<NodeIx> = own.keys().copied().collect();
        types.sort_unstable();
        for (ix, node) in self.graph.nodes.iter().enumerate() {
            // A type can have all its methods from what it embeds.
            let ix = ix as NodeIx;
            if node.language == Some(Language::Go)
                && !own.contains_key(&ix)
                && self.bases.contains_key(&ix)
            {
                types.push(ix);
            }
        }
        for &ty in types.iter().filter(|&&t| self.graph.node(t).kind == NodeKind::Type) {
            let (methods, _) = all(self, &own, ty, 0);
            for name in methods.keys() {
                let repo = self.graph.node(ty).repo.as_str();
                having.entry((repo, name.clone())).or_default().push(ty);
            }
            concrete.insert(ty, methods);
        }
        let mut seen: HashSet<(NodeIx, NodeIx)> = HashSet::new();
        for &interface in types.iter().filter(|&&t| self.graph.node(t).kind == NodeKind::Interface)
        {
            let (wanted, whole) = all(self, &own, interface, 0);
            if wanted.is_empty() || !whole {
                continue;
            }
            let node = self.graph.node(interface);
            let candidates = |name: &String| having.get(&(node.repo.as_str(), name.clone()));
            let Some(rarest) =
                wanted.keys().min_by_key(|n| (candidates(n).map_or(0, Vec::len), *n))
            else {
                continue;
            };
            for &ty in candidates(rarest).into_iter().flatten() {
                let has = &concrete[&ty];
                let fits = |(name, (_, signature)): (&String, &(NodeIx, Option<u32>))| {
                    let private = name.starts_with(|c: char| c.is_lowercase());
                    let near = super::parent_dir(&self.graph.node(ty).path)
                        == super::parent_dir(&node.path);
                    has.get(name).is_some_and(|(_, s)| s == signature) && (!private || near)
                };
                if !wanted.iter().all(fits) || !seen.insert((ty, interface)) {
                    continue;
                }
                found.push((ty, interface, true));
                for (name, (abstracted, _)) in &wanted {
                    if seen.insert((has[name].0, *abstracted)) {
                        found.push((has[name].0, *abstracted, true));
                    }
                }
            }
        }
    }

    /// The only method of that name in the repository. In Python this is right nine times out of
    /// ten, and there is often nothing else to go by. In other languages types say more, and what
    /// remains is as likely wrong as right.
    pub(super) fn guess(&self, m: ModIx, language: Language, name: &str) -> Option<NodeIx> {
        if language != Language::Python || super::too_common(name) {
            return None;
        }
        let key = (self.modules[m].repo.clone(), family(language), name.to_string());
        self.methods.get(&key).copied().flatten()
    }
}
