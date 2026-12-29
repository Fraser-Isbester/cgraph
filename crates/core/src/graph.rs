//! The code graph: typed edges with provenance, and closure over them.

use std::collections::{BTreeMap, VecDeque};

pub type NodeIx = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NodeKind {
    Repo,
    Directory,
    File,
    Module,
    /// Class, struct, enum, union.
    Type,
    /// Interface or trait.
    Interface,
    Alias,
    Function,
    Method,
    Constant,
    Macro,
    /// Something the repository depends on but does not contain. Its internals are unknown
    /// until some future provider resolves them; the node is the seam they attach to.
    External,
}

impl NodeKind {
    pub const ALL: [NodeKind; 12] = [
        NodeKind::Repo,
        NodeKind::Directory,
        NodeKind::File,
        NodeKind::Module,
        NodeKind::Type,
        NodeKind::Interface,
        NodeKind::Alias,
        NodeKind::Function,
        NodeKind::Method,
        NodeKind::Constant,
        NodeKind::Macro,
        NodeKind::External,
    ];

    pub fn name(self) -> &'static str {
        match self {
            NodeKind::Repo => "repo",
            NodeKind::Directory => "directory",
            NodeKind::File => "file",
            NodeKind::Module => "module",
            NodeKind::Type => "type",
            NodeKind::Interface => "interface",
            NodeKind::Alias => "alias",
            NodeKind::Function => "function",
            NodeKind::Method => "method",
            NodeKind::Constant => "constant",
            NodeKind::Macro => "macro",
            NodeKind::External => "external",
        }
    }

    pub fn parse(name: &str) -> Option<NodeKind> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EdgeKind {
    Contains,
    Imports,
    Calls,
    References,
    Implements,
    DependsOn,
}

impl EdgeKind {
    pub const ALL: [EdgeKind; 6] = [
        EdgeKind::Contains,
        EdgeKind::Imports,
        EdgeKind::Calls,
        EdgeKind::References,
        EdgeKind::Implements,
        EdgeKind::DependsOn,
    ];

    pub fn name(self) -> &'static str {
        match self {
            EdgeKind::Contains => "contains",
            EdgeKind::Imports => "imports",
            EdgeKind::Calls => "calls",
            EdgeKind::References => "references",
            EdgeKind::Implements => "implements",
            EdgeKind::DependsOn => "depends_on",
        }
    }

    /// Whether changing the target can affect the source.
    pub fn is_dependency(self) -> bool {
        self != EdgeKind::Contains
    }
}

/// How an edge is known. Ordered from weakest to strongest evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Provenance {
    /// A method call matched by name because only one candidate exists in the repository.
    Inferred,
    /// Resolved through lexical scope and imports.
    Syntax,
    /// Read from a committed lockfile or manifest.
    Lockfile,
    /// Resolved into committed vendored source.
    Vendor,
    /// Read from a compiler's own index (SCIP).
    Index,
}

impl Provenance {
    pub fn name(self) -> &'static str {
        match self {
            Provenance::Inferred => "inferred",
            Provenance::Syntax => "syntax",
            Provenance::Lockfile => "lockfile",
            Provenance::Vendor => "vendor",
            Provenance::Index => "index",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub provenance: Provenance,
    /// How many places in the source express this edge.
    pub count: u32,
}

/// A deduplicated edge set.
///
/// Combining sets is commutative, associative and idempotent, and never loses an edge or
/// weakens its provenance. New providers can therefore be merged in any order without
/// disturbing what existing ones established.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EdgeSet {
    edges: BTreeMap<(NodeIx, NodeIx, EdgeKind), Evidence>,
}

impl EdgeSet {
    /// Record one more occurrence within a single provider's output.
    pub fn observe(&mut self, src: NodeIx, dst: NodeIx, kind: EdgeKind, provenance: Provenance) {
        let e = self.edges.entry((src, dst, kind)).or_insert(Evidence { provenance, count: 0 });
        e.count = e.count.saturating_add(1);
        e.provenance = e.provenance.max(provenance);
    }

    /// Combine with another provider's view of the same graph.
    pub fn union(&mut self, other: &EdgeSet) {
        for (&key, &theirs) in &other.edges {
            self.edges.entry(key).and_modify(|ours| *ours = join(*ours, theirs)).or_insert(theirs);
        }
    }

    /// Take back what turned out not to hold. Unlike everything else here, this removes edges.
    pub fn retain(&mut self, mut keep: impl FnMut(NodeIx, NodeIx, EdgeKind, Evidence) -> bool) {
        self.edges.retain(|&(s, d, k), e| keep(s, d, k, *e));
    }

    pub fn iter(&self) -> impl Iterator<Item = (NodeIx, NodeIx, EdgeKind, Evidence)> + '_ {
        self.edges.iter().map(|(&(s, d, k), &e)| (s, d, k, e))
    }

    pub fn get(&self, src: NodeIx, dst: NodeIx, kind: EdgeKind) -> Option<Evidence> {
        self.edges.get(&(src, dst, kind)).copied()
    }

    pub fn len(&self) -> usize {
        self.edges.len()
    }

    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }
}

/// Two providers describing one edge: keep the stronger evidence.
pub fn join(a: Evidence, b: Evidence) -> Evidence {
    Evidence { provenance: a.provenance.max(b.provenance), count: a.count.max(b.count) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// What this depends on.
    Dependencies,
    /// What depends on this: the blast radius.
    Dependents,
}

/// Adjacency over dependency edges only.
#[derive(Clone, Debug, Default)]
pub struct Adjacency {
    out: Vec<Vec<NodeIx>>,
    into: Vec<Vec<NodeIx>>,
}

impl Adjacency {
    pub fn new(nodes: usize, edges: &EdgeSet) -> Self {
        let mut a = Adjacency { out: vec![Vec::new(); nodes], into: vec![Vec::new(); nodes] };
        for (s, d, kind, _) in edges.iter() {
            if kind.is_dependency() && s != d {
                a.out[s as usize].push(d);
                a.into[d as usize].push(s);
            }
        }
        for list in a.out.iter_mut().chain(a.into.iter_mut()) {
            list.sort_unstable();
            list.dedup();
        }
        a
    }

    pub fn neighbors(&self, node: NodeIx, direction: Direction) -> &[NodeIx] {
        match direction {
            Direction::Dependencies => &self.out[node as usize],
            Direction::Dependents => &self.into[node as usize],
        }
    }

    /// Transitive closure from `roots`, with the shortest distance to each node reached.
    /// Roots are included at distance 0.
    pub fn closure(
        &self,
        roots: &[NodeIx],
        direction: Direction,
        max_depth: u32,
    ) -> BTreeMap<NodeIx, u32> {
        let mut depth: BTreeMap<NodeIx, u32> = roots.iter().map(|&r| (r, 0)).collect();
        let mut queue: VecDeque<NodeIx> = depth.keys().copied().collect();
        while let Some(n) = queue.pop_front() {
            let d = depth[&n];
            if d == max_depth {
                continue;
            }
            for &m in self.neighbors(n, direction) {
                depth.entry(m).or_insert_with(|| {
                    queue.push_back(m);
                    d + 1
                });
            }
        }
        depth
    }
}
