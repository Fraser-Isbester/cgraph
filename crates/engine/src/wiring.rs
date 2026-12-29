//! From what runs to the code it runs: workload, image, Dockerfile, system.
//!
//! Every container gets an answer, and "not found" says why. A link is `Declared` when files
//! in git state each step, and `Inferred` when some step rests on a name being alike.

use crate::survey::{self, Entry, Ground, Kind, System, Tally, Tip};
use cgraph_lang::classify::{self, Class, file_name, parent};
use cgraph_lang::deploy::build::{self, Build};
use cgraph_lang::deploy::docker::{self, Dockerfile, TargetKind};
use cgraph_lang::deploy::helm::Chart;
use cgraph_lang::deploy::image::{Match, Name, same_tag};
use cgraph_lang::deploy::network::{self, ConfigMap, Endpoint, Said, addresses};
use cgraph_lang::deploy::shell::{Dialect, Vars, assignments};
use cgraph_lang::deploy::terraform::Config;
use cgraph_lang::deploy::workload::{self, Container, Workload};
use cgraph_lang::deploy::{is_known, join, show, yaml};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Certainty {
    Inferred,
    Declared,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
pub enum Outcome {
    /// It runs code from these systems.
    Code { systems: Vec<String>, certainty: Certainty },
    /// Built here, but only to configure somebody else's image.
    Wraps { base: String },
    /// Nothing suggests that these repositories build it.
    External,
    /// It looks like ours, or cannot be named, and the trail ends.
    Unresolved { reason: String },
}

/// One container of one workload. Definitions of the same thing for different environments
/// are one.
#[derive(Clone, Debug, Serialize)]
pub struct Link {
    pub repo: String,
    pub kind: String,
    pub workload: String,
    pub container: String,
    pub init: bool,
    /// An example, a test or a tool.
    pub support: bool,
    pub image: String,
    /// `path:line` of every definition.
    pub defined: Vec<String>,
    pub dockerfile: Option<String>,
    /// Each step, with where it was read.
    pub steps: Vec<String>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

/// The other end of a [`Talk`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Peer {
    System(String),
    /// Somebody else's software that runs beside ours, by image.
    Image(String),
    /// A store or broker known by the scheme of its address only.
    Store(String),
    /// A workload that is ours by the look of it, and whose code was not found.
    Unresolved(String),
}

/// One system is configured with the address of something else.
#[derive(Clone, Debug, Serialize)]
pub struct Talk {
    pub from: String,
    pub to: Peer,
    pub certainty: Certainty,
    /// The variable, and the host in it. Never the value: it may hold a password.
    pub said: String,
    pub at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Wiring {
    pub links: Vec<Link>,
    pub talks: Vec<Talk>,
    /// Files that define workloads and could not be read.
    pub unreadable: Vec<String>,
}

pub fn wiring(ground: &Ground) -> Wiring {
    let tips = &ground.tips;
    let repos: Vec<Repo> = tips.iter().map(Repo::read).collect();
    let owners = owners(&repos);
    let containers = repos.iter().flat_map(|r| &r.workloads).flat_map(|(_, w)| &w.containers);
    let all: BTreeSet<String> = containers
        .filter_map(|c| Name::parse(&c.image))
        .filter(|n| n.open || is_ours(n, &owners))
        .map(|n| n.last().to_string())
        .collect();
    let mut links: BTreeMap<Key, Link> = BTreeMap::new();
    let mut runs: Vec<Vec<Key>> = Vec::new();
    for (r, repo) in repos.iter().enumerate() {
        for (path, w) in &repo.workloads {
            runs.push(Vec::new());
            for c in &w.containers {
                let known = Name::parse(&c.image).is_some() || c.image.starts_with("ko://");
                let image =
                    if known { show(&c.image) } else { repo.written(path, c.line, &c.image) };
                let key = (r, w.kind.clone(), w.name.clone(), c.name.clone(), untagged(&image));
                runs.last_mut().expect("just added").push(key.clone());
                let at = format!("{path}:{}", c.line);
                let support = classify::is_support_dir(parent(path));
                if let Some(link) = links.get_mut(&key) {
                    link.support &= support;
                    link.defined.push(at);
                    continue;
                }
                let found = resolve(&repos, r, path, &c.image, &owners, &all);
                let link = Link {
                    repo: repo.tip.facts.name.clone(),
                    kind: if is_known(&w.kind) { w.kind.clone() } else { "?".into() },
                    workload: w.name.clone(),
                    container: c.name.clone(),
                    init: c.init,
                    support,
                    image,
                    defined: vec![at],
                    dockerfile: found.dockerfile,
                    steps: found.steps,
                    outcome: found.outcome,
                };
                links.insert(key, link);
            }
        }
    }
    let unreadable = repos.iter().flat_map(|r| r.unreadable.clone()).collect();
    let talks = talks(&repos, &runs, &links);
    Wiring { links: links.into_values().collect(), talks, unreadable }
}

type Key = (usize, String, String, String, String);

/// Who is configured to reach whom, by the names that the same repository gives to what it
/// runs.
fn talks(repos: &[Repo], runs: &[Vec<Key>], links: &BTreeMap<Key, Link>) -> Vec<Talk> {
    let mut out: BTreeMap<(String, Peer), Talk> = BTreeMap::new();
    let mut variables: HashMap<&str, HashSet<&str>> = HashMap::new();
    for repo in repos {
        for e in repo.tip.entries.iter().filter(|e| !e.variables.is_empty()) {
            if let Some(i) = repo.owner(parent(&e.path)) {
                let of = variables.entry(&repo.systems[i].id).or_default();
                of.extend(e.variables.iter().map(String::as_str));
            }
        }
    }
    let mut runs = runs.iter();
    for repo in repos {
        let runs: Vec<&Vec<Key>> = runs.by_ref().take(repo.workloads.len()).collect();
        let hosts = repo.hosts();
        // Examples and tests put things together that have nothing to do with each other.
        let real = |(path, _): &(&String, _)| !classify::is_support_dir(parent(path));
        let workloads = repo.workloads.iter().map(|(p, w)| (p, w));
        for ((path, w), keys) in workloads.zip(&runs).filter(|(w, _)| real(w)) {
            for (c, key) in w.containers.iter().zip(*keys) {
                let Outcome::Code { systems: from, certainty } = &links[key].outcome else {
                    continue;
                };
                let single = from.len() == 1;
                let mut reach = |to: Vec<(Peer, Certainty)>, said: String, at: String| {
                    for (to, sure) in to {
                        for from in from {
                            if matches!(&to, Peer::System(s) if s == from) {
                                continue;
                            }
                            // Of several programs in one image, any may be the one.
                            let alone = if single { sure } else { Certainty::Inferred };
                            let certainty = alone.min(*certainty);
                            let new = Talk {
                                from: from.clone(),
                                to: to.clone(),
                                certainty,
                                said: said.clone(),
                                at: at.clone(),
                            };
                            let old = out.entry((from.clone(), to.clone())).or_insert(new);
                            old.certainty = old.certainty.max(certainty);
                        }
                    }
                };
                let compose = w.kind.ends_with("(compose)");
                for (said, file, shared) in repo.said(path, c) {
                    // One config map often serves many programs, each of which reads some of it.
                    let is_variable = said.key.contains('_') && !said.key.contains('.');
                    let read = |f: &String| {
                        variables.get(f.as_str()).is_some_and(|v| v.contains(said.key.as_str()))
                    };
                    if shared && is_variable && !from.iter().any(read) {
                        continue;
                    }
                    let most = if shared && !is_variable {
                        Certainty::Inferred
                    } else {
                        Certainty::Declared
                    };
                    for a in addresses(&said) {
                        let name = a.service();
                        let found = name.map(|n| hosts.find(n, path, compose)).unwrap_or_default();
                        let mut to = peers(&found, &runs, links);
                        if to.is_empty()
                            && let Some(store) = a.store()
                        {
                            to.push((Peer::Store(store.into()), Certainty::Declared));
                        }
                        to.iter_mut().for_each(|t| t.1 = t.1.min(most));
                        let key = if said.key.is_empty() { "argument" } else { &said.key };
                        let text = format!("{key} → {}", show(&a.host));
                        reach(to, text, format!("{file}:{}", said.line));
                    }
                }
                for (name, line) in &c.needs {
                    let to = peers(&hosts.find(name, path, compose), &runs, links);
                    reach(to, format!("depends_on {name}"), format!("{path}:{line}"));
                }
            }
        }
    }
    out.into_values().collect()
}

/// What the containers of some workloads are. Nothing, when they do not agree: the name is
/// used for different things and does not say which is meant.
fn peers(
    found: &[usize],
    runs: &[&Vec<Key>],
    links: &BTreeMap<Key, Link>,
) -> Vec<(Peer, Certainty)> {
    let mut sets: Vec<BTreeMap<Peer, Certainty>> = Vec::new();
    for w in found {
        let mut set = BTreeMap::new();
        for link in runs[*w].iter().map(|k| &links[k]).filter(|l| !l.init) {
            let image = |i: &str| {
                let name = Name::parse(i).map_or(i.to_string(), |n| called(&n));
                Peer::Image(name)
            };
            let sure = Certainty::Declared;
            match &link.outcome {
                Outcome::Code { systems, certainty } => {
                    set.extend(systems.iter().map(|s| (Peer::System(s.clone()), *certainty)));
                }
                Outcome::External => drop(set.insert(image(&link.image), sure)),
                // Its own name says more than that it is nginx underneath.
                Outcome::Wraps { .. } => drop(set.insert(Peer::Image(link.workload.clone()), sure)),
                Outcome::Unresolved { .. } => {
                    set.insert(Peer::Unresolved(link.workload.clone()), sure);
                }
            }
        }
        // Sidecars are not who a request is for.
        if set.keys().any(|p| matches!(p, Peer::System(_))) {
            set.retain(|p, _| matches!(p, Peer::System(_)));
        }
        // And of several, the one that the workload is named after.
        let named = |p: &Peer| {
            let workload = runs[*w].first().map(|k| links[k].workload.as_str()).unwrap_or_default();
            matches!(p, Peer::Image(i) if workload.contains(i.as_str()) || i.contains(workload))
        };
        if set.len() > 1 && set.keys().any(named) {
            set.retain(|p, _| named(p));
        }
        if !set.is_empty() && !sets.iter().any(|s| s.keys().eq(set.keys())) {
            sets.push(set);
        }
    }
    match sets.as_slice() {
        [one] => one.iter().map(|(p, c)| (p.clone(), *c)).collect(),
        _ => Vec::new(),
    }
}

/// What people call an image: `redis`, `clickhouse-server`, but `temporalio/auto-setup`.
fn called(image: &Name) -> String {
    let last = image.last();
    match image.namespace().last().map(String::as_str) {
        None | Some("library" | "bitnami" | "bitnamilegacy") => last.to_string(),
        Some(space) if last.starts_with(space) || space.starts_with(last) => last.to_string(),
        Some(space) => show(&format!("{space}/{last}")),
    }
}

/// Names in a repository that lead to workloads, with the file that gives them.
struct Hosts<'a> {
    compose: HashMap<&'a str, Vec<(&'a str, usize)>>,
    cluster: HashMap<&'a str, Vec<(&'a str, Vec<usize>)>>,
}

impl Hosts<'_> {
    /// Workloads that `name` means in the file `from`: those defined nearest to it.
    fn find(&self, name: &str, from: &str, compose: bool) -> Vec<usize> {
        if compose {
            let found = self.compose.get(name).map_or(&[][..], Vec::as_slice);
            let exact = found.iter().filter(|(p, _)| *p == from);
            let exact: Vec<usize> = exact.map(|(_, w)| *w).collect();
            if !exact.is_empty() {
                return exact;
            }
            // Compose files in one directory are often layered.
            let beside = found.iter().filter(|(p, _)| parent(p) == parent(from));
            return beside.map(|(_, w)| *w).collect();
        }
        let shared = |p: &str| {
            parent(p).split('/').zip(parent(from).split('/')).take_while(|(a, b)| a == b).count()
        };
        let found = self.cluster.get(name).map_or(&[][..], Vec::as_slice);
        let nearest = found.iter().map(|(p, _)| shared(p)).max();
        let near = found.iter().filter(|(p, _)| Some(shared(p)) == nearest);
        near.flat_map(|(_, w)| w.iter().copied()).collect()
    }
}

fn untagged(image: &str) -> String {
    Name::parse(image).map_or(image.to_string(), |n| n.to_string())
}

struct Image<'a> {
    path: String,
    text: &'a str,
    file: Dockerfile,
    /// Names people would give what it builds, reduced by [`plain`].
    aliases: BTreeSet<String>,
}

/// What decides which parts of a Dockerfile count.
#[derive(Clone, Default, PartialEq)]
struct Options {
    args: Vars,
    stage: Option<String>,
}

struct Stated {
    name: Name,
    /// Name and tag as written.
    full: String,
    /// Index into `images`; `None` when the Dockerfile it names is not in git.
    image: Option<usize>,
    /// The system that a tool packs without a Dockerfile.
    packed: Option<usize>,
    local: bool,
    context: String,
    /// The context is a guess: a list pairs the image with its Dockerfile and says no more.
    loose: bool,
    options: Options,
    at: String,
}

struct Repo<'a> {
    tip: &'a Tip,
    systems: Vec<System>,
    paths: HashSet<&'a str>,
    dirs: HashSet<&'a str>,
    images: Vec<Image<'a>>,
    stated: Vec<Stated>,
    workloads: Vec<(String, Workload)>,
    renames: Vec<(String, String)>,
    endpoints: Vec<(String, Endpoint)>,
    config_maps: Vec<(String, ConfigMap)>,
    /// Go module path to its directory.
    modules: Vec<(String, String)>,
    unreadable: Vec<String>,
}

/// Lower case letters and digits only: `argo-cd`, `argocd` and `ArgoCD` are one name.
fn plain(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase()
}

impl<'a> Repo<'a> {
    fn read(tip: &'a Tip) -> Repo<'a> {
        let systems = survey::systems_of(tip, &mut Tally::default());
        let paths: HashSet<&str> = tip.entries.iter().map(|e| e.path.as_str()).collect();
        let mut dirs = HashSet::from([""]);
        for path in &paths {
            let mut dir = parent(path);
            while dirs.insert(dir) {
                dir = parent(dir);
            }
        }
        let mut repo = Repo {
            tip,
            systems,
            paths,
            dirs,
            images: Vec::new(),
            stated: Vec::new(),
            workloads: Vec::new(),
            renames: Vec::new(),
            endpoints: Vec::new(),
            config_maps: Vec::new(),
            modules: Vec::new(),
            unreadable: Vec::new(),
        };
        repo.read_images();
        repo.read_modules();
        let charts = charts(tip);
        for e in &tip.entries {
            if let Some(text) = &e.text {
                repo.read_file(e, text, &charts);
            }
        }
        repo.read_workflows();
        repo.read_terraform();
        repo
    }

    fn hosts(&self) -> Hosts<'_> {
        let mut hosts = Hosts { compose: HashMap::new(), cluster: HashMap::new() };
        for (i, (path, w)) in self.workloads.iter().enumerate() {
            for name in &w.hosts {
                if w.kind.ends_with("(compose)") {
                    hosts.compose.entry(name).or_default().push((path, i));
                } else {
                    hosts.cluster.entry(name).or_default().push((path, vec![i]));
                }
            }
        }
        for (path, e) in &self.endpoints {
            let picked = self.workloads.iter().enumerate();
            let picked: Vec<(usize, &str)> = picked
                .filter(|(_, (_, w))| network::selects(&e.selector, &w.labels))
                .map(|(i, (p, _))| (i, p.as_str()))
                .collect();
            // The same objects may be written out once per environment.
            let shared =
                |p: &str| p.split('/').zip(path.split('/')).take_while(|(a, b)| a == b).count();
            let nearest = picked.iter().map(|(_, p)| shared(p)).max();
            let near = picked.iter().filter(|(_, p)| Some(shared(p)) == nearest);
            let near = near.map(|(i, _)| *i).collect();
            hosts.cluster.entry(&e.name).or_default().push((path, near));
        }
        hosts
    }

    /// All text that configures a container, with the file it is in, and whether it came along
    /// with everything else in a config map.
    fn said<'b>(&'b self, path: &'b str, c: &'b Container) -> Vec<(Cow<'b, Said>, &'b str, bool)> {
        let mut out: Vec<(Cow<Said>, &str, bool)> =
            c.said.iter().map(|s| (Cow::Borrowed(s), path, false)).collect();
        for r in &c.config {
            let shared =
                |p: &str| p.split('/').zip(path.split('/')).take_while(|(a, b)| a == b).count();
            let maps = self.config_maps.iter().filter(|(_, m)| m.name == r.map);
            let Some((file, map)) = maps.max_by_key(|(p, _)| shared(p)) else { continue };
            for s in &map.data {
                match &r.one {
                    None => out.push((Cow::Borrowed(s), file, true)),
                    Some((entry, key)) if *entry == s.key => {
                        let said = Said { key: key.clone(), ..s.clone() };
                        out.push((Cow::Owned(said), file, false));
                    }
                    Some(_) => {}
                }
            }
        }
        out
    }

    fn read_images(&mut self) {
        for e in &self.tip.entries {
            let Some(text) = e.text.as_ref().filter(|_| classify::is_dockerfile(&e.path)) else {
                continue;
            };
            let file = docker::parse(text, &Vars::new(), None);
            let aliases = aliases(&self.tip.facts.name, &e.path, &file);
            self.images.push(Image { path: e.path.clone(), text, file, aliases });
        }
    }

    fn read_modules(&mut self) {
        for s in &self.systems {
            let go_mod = s.evidence.iter().find(|e| file_name(e) == "go.mod");
            let text = go_mod.and_then(|p| {
                self.tip.entries.iter().find(|e| e.path == *p).and_then(|e| e.text.as_ref())
            });
            if let Some(m) = text.and_then(|t| cgraph_lang::unit::package("go.mod", t)?.name) {
                self.modules.push((m, s.dir.clone()));
            }
        }
        // The longest module path that fits is the right one.
        self.modules.sort_by_key(|(m, _)| std::cmp::Reverse(m.len()));
    }

    fn read_file(&mut self, e: &Entry, text: &str, charts: &[(&str, Chart)]) {
        let (path, dir) = (e.path.as_str(), parent(&e.path));
        if classify::is_makefile(path) {
            self.state(path, build::script(text, Dialect::Make, &Vars::new()));
        } else if classify::language(path) == Some("Shell") {
            self.state(path, build::script(text, Dialect::Shell, &Vars::new()));
        }
        if !classify::is_yaml(path) || path.starts_with(".github/") {
            return;
        }
        if classify::is_compose(path) {
            let vars = self.env_beside(dir);
            let (docs, failed) = yaml::documents(text);
            if failed > 0 {
                self.unreadable.push(format!("{}:{path}", self.tip.facts.name));
            }
            let tip = self.tip;
            let load = |file: &str| {
                let at = join(dir, file)?;
                let text = tip.entries.iter().find(|e| e.path == at)?.text.as_deref()?;
                yaml::documents(text).0.into_iter().next()
            };
            for doc in &docs {
                let doc = workload::extended(doc, &load);
                self.state(path, build::compose(&doc, &vars));
                let found = workload::compose(&doc, &vars);
                self.workloads.extend(found.into_iter().map(|w| (path.to_string(), w)));
            }
            return;
        }
        // Templates also load files from elsewhere in the chart.
        let chart = charts.iter().find(|(d, _)| {
            d.is_empty() || path.strip_prefix(*d).is_some_and(|rest| rest.starts_with('/'))
        });
        let in_templates = |d: &str| {
            path.strip_prefix(d)
                .is_some_and(|r| r.trim_start_matches('/').starts_with("templates/"))
        };
        // Outside `templates`, a chart keeps both plain files and pieces of templates.
        let (mut docs, mut failed) = match chart {
            Some((d, _)) if in_templates(d) => (Vec::new(), 1),
            _ => yaml::documents(text),
        };
        if failed > 0 && text.contains("{{") {
            let none = Chart::new("", "", std::iter::empty());
            let chart = chart.map_or(&none, |(_, c)| c);
            (docs, failed) = yaml::remains(&chart.render(text));
        } else if failed > 0 && docs.is_empty() {
            (docs, failed) = yaml::documents(text);
        }
        if failed > 0 && text.contains("image:") && matches!(e.class, Class::Infra) {
            self.unreadable.push(format!("{}:{path}", self.tip.facts.name));
        }
        for doc in &docs {
            let found = workload::kubernetes(doc);
            self.workloads.extend(found.into_iter().map(|w| (path.to_string(), w)));
            let entries: Vec<&yaml::Node> = match doc.text_at("kind") {
                Some("List") => {
                    doc.get("items").map_or(&[][..], yaml::Node::items).iter().collect()
                }
                _ => vec![doc],
            };
            for doc in entries {
                self.endpoints.extend(network::endpoint(doc).map(|e| (path.to_string(), e)));
                let maps = network::config_maps(doc);
                self.config_maps.extend(maps.into_iter().map(|m| (path.to_string(), m)));
            }
            if file_name(path).starts_with("kustomization.y") {
                self.renames.extend(workload::renames(doc));
            }
            if doc.text_at("apiVersion").is_some_and(|v| v.starts_with("skaffold")) {
                self.state(path, build::skaffold(doc));
            }
            self.state(path, build::listed(doc));
        }
    }

    fn env_beside(&self, dir: &str) -> Vars {
        let at = join(dir, ".env").unwrap_or_default();
        let env = self.tip.entries.iter().find(|e| e.path == at).and_then(|e| e.text.as_deref());
        assignments(env.unwrap_or_default(), Dialect::Shell)
    }

    fn read_terraform(&mut self) {
        let tip = self.tip;
        let texts: HashMap<&str, &str> = tip
            .entries
            .iter()
            .filter_map(|e| Some((e.path.as_str(), e.text.as_deref()?)))
            .collect();
        let read = |path: &str| texts.get(path).copied();
        // Every other root is on its own, and in file order the answer is always the same.
        let files = tip.entries.iter().filter_map(|e| Some((e.path.as_str(), e.text.as_deref()?)));
        let files = files.filter(|(p, _)| p.ends_with(".tf") || p.ends_with(".tfvars"));
        self.workloads.extend(Config::new(files, &read).workloads());
    }

    /// Workflows call each other, so inputs have to be carried along.
    fn read_workflows(&mut self) {
        let docs: HashMap<&str, yaml::Node> = self
            .tip
            .entries
            .iter()
            .filter(|e| e.path.starts_with(".github/") && classify::is_yaml(&e.path))
            .filter_map(|e| Some((e.path.as_str(), yaml::single(e.text.as_ref()?)?)))
            .collect();
        let mut waiting: Vec<(String, Vars, usize)> = docs
            .keys()
            .filter(|p| p.contains("/workflows/"))
            .map(|p| (p.to_string(), Vars::new(), 0))
            .collect();
        waiting.sort_by(|a, b| b.0.cmp(&a.0));
        let mut budget = 2_000;
        while let Some((path, inputs, depth)) = waiting.pop() {
            budget -= 1;
            if budget == 0 {
                break;
            }
            let candidates =
                [path.clone(), format!("{path}/action.yml"), format!("{path}/action.yaml")];
            let Some((path, doc)) = candidates.iter().find_map(|c| docs.get_key_value(c.as_str()))
            else {
                continue;
            };
            let (builds, calls) = build::workflow(doc, &inputs);
            self.state(path, builds);
            if depth < 4 {
                waiting.extend(calls.into_iter().map(|c| (c.path, c.inputs, depth + 1)));
            }
        }
    }

    fn state(&mut self, path: &str, builds: Vec<Build>) {
        for b in builds.into_iter().filter(Build::is_useful) {
            let names: BTreeMap<Name, &String> =
                b.names.iter().filter_map(|n| Some((Name::parse(n)?, n))).collect();
            if names.is_empty() {
                continue;
            }
            let (image, context) = self.locate(path, &b);
            let packed = b.context.as_ref().filter(|_| b.packed);
            let packed = packed
                .and_then(|c| join(parent(path), c))
                .filter(|dir| self.dirs.contains(dir.as_str()))
                .and_then(|dir| self.owner(&dir));
            let options = Options { args: b.args.clone(), stage: b.stage.clone() };
            for (name, full) in names {
                let at = format!("{path}:{}", b.line);
                let context = context.clone();
                if !self.stated.iter().any(|s| {
                    s.name == name
                        && s.image == image
                        && s.full == *full
                        && s.options == options
                        && !(s.local && b.local)
                }) {
                    self.stated.push(Stated {
                        name,
                        full: full.clone(),
                        image,
                        packed,
                        local: b.local,
                        context,
                        loose: b.context.is_none(),
                        options: options.clone(),
                        at,
                    });
                }
            }
        }
    }

    /// The Dockerfile a build means, and its context. A script does not say which directory it
    /// is run from, so its own directory and those above it are tried in turn.
    fn locate(&self, path: &str, b: &Build) -> (Option<usize>, String) {
        let dir = parent(path);
        let mut bases = vec![""];
        // `make` runs where its makefile is.
        if b.in_context || file_name(path) == "Makefile" {
            bases = vec![dir];
        } else if !dir.starts_with(".github") {
            // Next to the script, or else from the root, or else in between.
            bases = vec![dir, ""];
            let mut at = parent(dir);
            while !at.is_empty() {
                bases.push(at);
                at = parent(at);
            }
        }
        let context = b.context.as_deref().filter(|c| is_known(c)).unwrap_or(".");
        // A pipeline may check the repository out into a directory of its own.
        let inside = |p: &str| p.split_once('/').map(|(_, rest)| rest.to_string());
        for base in bases {
            let Some(context_dir) = join(base, context) else { continue };
            let from = if b.in_context { context_dir.as_str() } else { base };
            let named = b.dockerfile.as_deref().filter(|d| is_known(d));
            let file = match named {
                Some(f) => join(from, f),
                None if b.dockerfile.is_some() => None,
                None => join(&context_dir, "Dockerfile"),
            };
            let Some(file) = file else { continue };
            let find = |file: &str| self.images.iter().position(|d| d.path == file);
            if let Some(i) = find(&file) {
                return (Some(i), context_dir);
            }
            let elsewhere = file
                .split_once('/')
                .is_some_and(|(top, _)| !self.dirs.contains(top) || top == self.tip.facts.name);
            if elsewhere && let Some(i) = inside(&file).and_then(|f| find(&f)) {
                return (Some(i), inside(&context_dir).unwrap_or_default());
            }
        }
        (None, String::new())
    }

    /// An image without a name, as its file puts it: `${API_IMAGE}` says more than a hole.
    fn written(&self, path: &str, line: usize, image: &str) -> String {
        let entry = self.tip.entries.iter().find(|e| e.path == path);
        let text = entry.and_then(|e| e.text.as_ref()?.lines().nth(line.checked_sub(1)?));
        let value = text.and_then(|t| {
            let t = t.trim().trim_start_matches("- ").trim_start_matches('"');
            let (key, value) = t.split_once([':', '='])?;
            key.contains("image").then(|| value.trim().trim_matches(['"', '\'', ',']).to_string())
        });
        // `${IMAGE:?set it first}` is for Compose to say.
        let value = value.map(|v| match v.split_once(":?") {
            Some((name, _)) if name.starts_with("${") => format!("{name}}}"),
            _ => v,
        });
        value.filter(|v| !v.is_empty()).unwrap_or_else(|| show(image))
    }

    fn system_at(&self, dir: &str) -> Option<usize> {
        self.systems.iter().position(|s| s.dir == dir)
    }

    fn owner(&self, path: &str) -> Option<usize> {
        let mut dir = path;
        loop {
            if let Some(i) = self.system_at(dir) {
                return Some(i);
            }
            if dir.is_empty() {
                return None;
            }
            dir = parent(dir);
        }
    }

    /// The system that a build target belongs to.
    fn origin(&self, context: &str, t: &docker::Target) -> Option<usize> {
        for path in t.from.iter().filter_map(|p| join(context, p)) {
            let module = format!("{path}.py");
            let there = |p: &str| self.paths.contains(p) || self.dirs.contains(p);
            if there(&path) || self.paths.contains(module.as_str()) {
                return self.owner(&path);
            }
            // `dist/server.js` does not exist until it is built, but its project does.
            let mut dir = parent(&path);
            while !dir.is_empty() && !there(dir) {
                dir = parent(dir);
            }
            if !dir.is_empty() {
                return self.owner(dir);
            }
        }
        None
    }

    /// What a `COPY` copies, when it is in git.
    fn copied(&self, context: &str, path: &str) -> Option<String> {
        // `src/*.py` is about as good as `src`.
        let path = path.split('*').next().unwrap_or_default();
        let path = join(context, path.trim_start_matches('/'))?;
        let there = self.paths.contains(path.as_str()) || self.dirs.contains(path.as_str());
        there.then_some(path)
    }

    fn holds_code(&self, path: &str) -> bool {
        self.tip.entries.iter().any(|e| {
            e.class == Class::Code
                && classify::language(&e.path).is_some_and(|l| l != "Shell")
                && (path.is_empty()
                    || e.path == path
                    || e.path.strip_prefix(path).is_some_and(|r| r.starts_with('/')))
        })
    }

    /// The code in an image.
    fn contents(&self, i: usize, context: &str, options: &Options, depth: usize) -> Contents {
        let image = &self.images[i];
        let special = (*options != Options::default())
            .then(|| docker::parse(image.text, &options.args, options.stage.as_deref()));
        let file = special.as_ref().unwrap_or(&image.file);
        let started = file.entry.as_deref().map(|e| e.rsplit('/').next().unwrap_or(e).to_string());
        // What a build command names.
        let mut built: Vec<(usize, bool, String)> = Vec::new();
        let mut projects = Vec::new();
        let mut foreign = false;
        let mut targets: Vec<(docker::Target, &str)> =
            file.targets.iter().map(|t| (t.clone(), context)).collect();
        for t in &file.targets {
            if let TargetKind::Named(name) = &t.kind {
                for dir in &t.from {
                    let Some(dir) = join(context, dir) else { continue };
                    let made = self.made(&dir, name);
                    targets.extend(
                        made.into_iter().map(|m| (docker::Target { line: t.line, ..m }, "")),
                    );
                }
            }
        }
        for (t, context) in &targets {
            let at =
                if t.line > 0 { format!("{}:{}", image.path, t.line) } else { image.path.clone() };
            let (system, name) = match &t.kind {
                TargetKind::Path(p) | TargetKind::Project(p) => (self.origin(context, t), p),
                TargetKind::Named(n) => (self.program(n), n),
            };
            foreign |= t.line > 0 && t.from.is_empty() && matches!(t.kind, TargetKind::Path(_));
            let Some(system) = system else { continue };
            let output = t.output.clone().unwrap_or_else(|| match &t.kind {
                TargetKind::Named(n) => n.clone(),
                _ => file_name(&self.systems[system].dir).to_string(),
            });
            let what = format!("{at} builds {}", or_root(name.trim_start_matches("./")));
            let what = (system, started.as_deref() == Some(&output) || t.line == 0, what);
            match t.kind {
                TargetKind::Project(_) => projects.push(what),
                _ => built.push(what),
            }
        }
        let home = self.owner(parent(&image.path));
        // The one that the container starts, if that is among them.
        let mut certainty = Certainty::Declared;
        if built.iter().any(|b| b.1) {
            built.retain(|b| b.1);
        } else if projects.iter().any(|p| p.1) {
            built = projects;
            built.retain(|b| b.1);
        } else if built.is_empty() || !projects.is_empty() {
            // Several projects mean one and what it needs, and a program next to them may be
            // a helper. The one that the Dockerfile belongs to, or else the last project,
            // since needs are installed first.
            let last = projects.last().or(built.last()).map(|b| b.0);
            built.extend(projects);
            if built.iter().any(|b| b.0 != built[0].0) {
                let main = built.iter().map(|b| b.0).find(|s| Some(*s) == home).or(last);
                built.retain(|b| Some(b.0) == main);
                certainty = Certainty::Inferred;
            }
        }
        // What the Dockerfile sits beside is copied in, and something else is built: more
        // likely a helper.
        let takes = |h: usize| {
            let dir = self.systems[h].dir.as_str();
            let copied = file.copies.iter().filter_map(|c| self.copied(context, c));
            copied.into_iter().any(|c| c.is_empty() || c == dir)
        };
        if let Some(home) = home.filter(|h| {
            takes(*h)
                && !built.is_empty()
                && !built.iter().any(|b| b.1 || b.0 == *h)
                && !self.systems[*h].dir.is_empty()
                && self.systems[*h].dir == parent(&image.path)
                && self.systems[*h].lines > 0
        }) {
            let what = format!("{} is in {}", image.path, self.systems[home].dir);
            built = vec![(home, false, what)];
            certainty = Certainty::Inferred;
        }
        if !built.is_empty() {
            let systems: BTreeSet<usize> = built.iter().map(|b| b.0).collect();
            let mut steps: Vec<String> = built.into_iter().map(|b| b.2).collect();
            steps.dedup();
            steps.truncate(3);
            return Contents::Code { systems, certainty, steps };
        }
        let copied: Vec<String> =
            file.copies.iter().filter_map(|c| self.copied(context, c)).collect();
        let code: Vec<&String> = copied.iter().filter(|p| self.holds_code(p)).collect();
        if let Some(system) = started.as_deref().and_then(|s| self.program(s)) {
            let step = format!("{} starts {}", image.path, started.unwrap_or_default());
            return Contents::Code {
                systems: [system].into(),
                certainty: Certainty::Inferred,
                steps: vec![step],
            };
        }
        // Copying the whole repository says little, copying one system says it all.
        let specific: BTreeSet<usize> =
            code.iter().filter(|p| !p.is_empty()).filter_map(|p| self.owner(p)).collect();
        let main: BTreeSet<usize> = specific
            .iter()
            .copied()
            .filter(|s| specific.len() == 1 || self.systems[*s].kind == Kind::Program)
            .collect();
        let everything = code.iter().any(|p| p.is_empty());
        // A binary built beforehand and copied in: the program with that name, or else what
        // lives beside the Dockerfile.
        let missing = || file.copies.iter().filter(|c| self.copied(context, c).is_none());
        let absent = file.copies_unknown || missing().next().is_some();
        let beside = || {
            self.system_at(parent(&image.path))
                .filter(|s| self.systems[*s].kind == Kind::Program && self.systems[*s].lines > 0)
        };
        let system = missing().find_map(|c| self.program(file_name(c)));
        if absent && let Some(system) = system.or_else(beside) {
            let step = format!("{} copies a file built beforehand", image.path);
            let systems = [system].into();
            return Contents::Code { systems, certainty: Certainty::Inferred, steps: vec![step] };
        }
        if main.len() == 1 && !everything {
            let system = *main.first().expect("one");
            let step = format!("{} copies {}", image.path, or_root(&self.systems[system].dir));
            // It copies a workspace and builds one member, and which one is not known.
            let certainty =
                if file.targets_unknown { Certainty::Inferred } else { Certainty::Declared };
            return Contents::Code { systems: main, certainty, steps: vec![step] };
        }
        // A script that nothing copies is mounted when it runs, most likely from beside here.
        let mounted = file.targets.iter().any(|t| t.line == 0);
        if !code.is_empty() || mounted {
            let near = self.owner(parent(&image.path)).filter(|s| self.systems[*s].lines > 0);
            if let Some(system) = near.or_else(|| self.owner(context)) {
                let dir = or_root(&self.systems[system].dir);
                let step = format!("{} is in {dir}", image.path);
                let systems = [system].into();
                return Contents::Code {
                    systems,
                    certainty: Certainty::Inferred,
                    steps: vec![step],
                };
            }
        }
        let base = file.base.clone().unwrap_or_default();
        if foreign {
            return Contents::Fetched;
        }
        // An image on top of another of ours.
        if depth < 4
            && let Some(name) = Name::parse(&base)
            && let Some(s) = self.stated.iter().find(|s| {
                name.matches(&s.name) == Some(Match::Same) && s.image.is_some_and(|b| b != i)
            })
        {
            let below = self.contents(s.image.expect("checked"), &s.context, &s.options, depth + 1);
            if !absent || matches!(below, Contents::Code { .. }) {
                return below;
            }
        }
        let empty = Name::parse(&base).is_none_or(|b| b.last() == "scratch" || b.open);
        if absent || empty || !file.targets.is_empty() {
            return Contents::Unknown;
        }
        Contents::Wraps(show(&base))
    }

    /// What `make name` builds in `dir`, with places relative to the root.
    fn made(&self, dir: &str, name: &str) -> Vec<docker::Target> {
        let at = join(dir, "Makefile").unwrap_or_default();
        let makefile =
            self.tip.entries.iter().find(|e| e.path == at).and_then(|e| e.text.as_deref());
        makefile.map_or(Vec::new(), |text| {
            let found = docker::make_target(text, name).into_iter();
            found
                .map(|mut t| {
                    if let TargetKind::Path(p) = &t.kind {
                        t.from = join(dir, p).into_iter().collect();
                    }
                    t
                })
                .collect()
        })
    }

    /// The program with this name, if there is just one.
    fn program(&self, name: &str) -> Option<usize> {
        let wanted = plain(name.trim_end_matches(".sh"));
        if wanted.len() < 3 {
            return None;
        }
        let mut found = self.systems.iter().enumerate().filter(|(_, s)| {
            s.kind == Kind::Program
                && !s.support
                && (plain(file_name(&s.dir)) == wanted
                    || s.programs.iter().any(|p| plain(p) == wanted))
        });
        let first = found.next()?.0;
        found.next().is_none().then_some(first)
    }
}

fn or_root(dir: &str) -> &str {
    if dir.is_empty() { "the repository root" } else { dir }
}

enum Contents {
    Code {
        systems: BTreeSet<usize>,
        certainty: Certainty,
        steps: Vec<String>,
    },
    Wraps(String),
    /// It builds something that it downloads.
    Fetched,
    Unknown,
}

fn charts(tip: &Tip) -> Vec<(&str, Chart)> {
    let text =
        |path: &str| tip.entries.iter().find(|e| e.path == path).and_then(|e| e.text.as_deref());
    let mut out: Vec<(&str, Chart)> = tip
        .entries
        .iter()
        .filter(|e| file_name(&e.path) == "Chart.yaml")
        .filter_map(|e| {
            let dir = parent(&e.path);
            let at =
                |name: &str| if dir.is_empty() { name.into() } else { format!("{dir}/{name}") };
            let templates = at("templates/");
            let helpers = tip
                .entries
                .iter()
                .filter(|t| t.path.starts_with(&templates))
                .filter_map(|t| t.text.as_deref());
            let values = text(&at("values.yaml")).unwrap_or_default();
            Some((dir, Chart::new(e.text.as_deref()?, values, helpers)))
        })
        .collect();
    // A chart inside another's `charts` directory comes first.
    out.sort_by_key(|(d, _)| std::cmp::Reverse(d.len()));
    out
}

/// What people would call the image a Dockerfile makes: after its directory, its suffix, or
/// the program it starts.
fn aliases(repo: &str, path: &str, file: &Dockerfile) -> BTreeSet<String> {
    let name = file_name(path).to_ascii_lowercase();
    let suffix = name
        .replace("dockerfile", "")
        .replace("containerfile", "")
        .trim_matches(['.', '-', '_'])
        .to_string();
    let dir = cgraph_lang::unit::display_name(repo, parent(path));
    let place = dir.split('/').next().unwrap_or(&dir);
    let mut out = BTreeSet::new();
    if suffix.is_empty() {
        out.insert(plain(place));
        out.insert(plain(&format!("{repo}-{place}")));
        out.insert(plain(&dir));
    } else {
        out.insert(plain(&suffix));
        out.insert(plain(&format!("{place}-{suffix}")));
        out.insert(plain(&format!("{repo}-{suffix}")));
    }
    if let Some(entry) = &file.entry {
        let program = file_name(entry);
        if !program.contains('.') {
            out.insert(plain(program));
            out.insert(plain(&format!("{repo}-{program}")));
        }
    }
    out.retain(|a| a.len() > 2);
    out
}

/// Namespaces that these repositories publish under.
fn owners(repos: &[Repo]) -> HashSet<String> {
    let mut out = HashSet::new();
    for r in repos {
        // `mastodon/mastodon`, from a repository called mastodon.
        out.insert(r.tip.facts.name.to_lowercase());
        for (module, _) in &r.modules {
            let mut parts = module.split('/');
            if parts.next().is_some_and(|host| host.contains("git")) {
                out.extend(parts.next().map(str::to_lowercase));
            }
        }
        for s in r.stated.iter().filter(|s| !classify::is_support_dir(parent(&s.at))) {
            out.extend(s.name.namespace().iter().filter(|n| is_known(n)).cloned());
        }
    }
    out.remove("library");
    out
}

fn is_ours(name: &Name, owners: &HashSet<String>) -> bool {
    name.namespace().iter().any(|p| owners.contains(p))
}

struct Found {
    outcome: Outcome,
    dockerfile: Option<String>,
    steps: Vec<String>,
}

fn unresolved(reason: String, steps: Vec<String>) -> Found {
    Found { outcome: Outcome::Unresolved { reason }, dockerfile: None, steps }
}

/// Two parts of a build that may be anywhere in the set: which repository, which Dockerfile.
struct Candidate<'r> {
    repo: usize,
    image: usize,
    context: &'r str,
    options: Option<&'r Options>,
}

/// `path` is the file that says to run it.
fn resolve(
    repos: &[Repo],
    home: usize,
    path: &str,
    image: &str,
    owners: &HashSet<String>,
    all: &BTreeSet<String>,
) -> Found {
    if let Some(import) = image.strip_prefix("ko://") {
        return ko(repos, import);
    }
    let Some(name) = Name::parse(image) else {
        return unresolved("its name is not in git".into(), Vec::new());
    };
    let mut names = vec![name.clone()];
    for (from, to) in &repos[home].renames {
        if let (Some(from), Some(to)) = (Name::parse(from), Name::parse(to))
            && from == name
            && !names.contains(&to)
        {
            names.push(to);
        }
    }

    let could_be_ours = |n: &Name| {
        let theirs = |r: &Repo| {
            let repo = r.tip.facts.name.to_lowercase();
            n.namespace().iter().any(|p| p.contains(&repo))
        };
        n.is_bare() || n.open || is_ours(n, owners) || repos.iter().any(theirs)
    };

    // What files say. The workload's own repository goes first, and exact names.
    let mut order: Vec<usize> = (0..repos.len()).collect();
    order.sort_by_key(|r| *r != home);
    let (mut nameless, mut packed) = (None, None);
    for wanted in [Match::Same, Match::Mirror] {
        for &r in &order {
            let mut steps = Vec::new();
            let mut found: Vec<Candidate> = Vec::new();
            let mut stated: Vec<&Stated> = repos[r]
                .stated
                .iter()
                .filter(|s| names.iter().any(|n| n.matches(&s.name) == Some(wanted)))
                // `web` in a Compose file is what that file builds, not `shop/web`.
                .filter(|s| !s.local || names.contains(&s.name))
                // `controller` built here is not `gcr.io/knative/controller`.
                .filter(|s| !s.name.is_bare() || names.iter().any(&could_be_ours))
                .collect();
            let here =
                |s: &&Stated| r == home && s.at.rsplit_once(':').is_some_and(|a| a.0 == path);
            let mine = stated.iter().any(|s| s.image.is_some() && here(s));
            if mine {
                stated.retain(here);
            }
            if stated.iter().any(|s| same_tag(&s.full, image)) {
                stated.retain(|s| same_tag(&s.full, image));
            }
            // How a tool or a test builds it counts only when nothing else does.
            let main = |s: &&Stated| {
                let file = s.image.map_or("", |i| repos[r].images[i].path.as_str());
                !classify::is_support_dir(parent(file)) && !classify::is_support_dir(parent(&s.at))
            };
            if stated.iter().any(|s| s.image.is_some() && main(s)) {
                stated.retain(main);
            }
            // The first one gives the context.
            stated.sort_by_key(|s| (s.loose, s.options.stage.is_some()));
            for s in stated {
                match s.image {
                    Some(i) if !found.iter().any(|f| f.image == i) => {
                        let (context, options) = (s.context.as_str(), Some(&s.options));
                        found.push(Candidate { repo: r, image: i, context, options });
                        steps.push(format!("{} builds {}", s.at, s.name));
                    }
                    Some(_) => {}
                    None if s.packed.is_some() => {
                        packed = packed.or(s.packed.map(|system| (r, system, &s.at)));
                    }
                    None => nameless = nameless.or(Some(&s.at)),
                }
            }
            if !found.is_empty() {
                if !mine && let Some(reason) = partial(&repos[r], &found, &name) {
                    return unresolved(reason, steps);
                }
                return follow(repos, &found, Certainty::Declared, steps);
            }
        }
    }

    if let Some((r, system, at)) = packed {
        let system = &repos[r].systems[system];
        let systems = vec![system.id.clone()];
        return Found {
            outcome: Outcome::Code { systems, certainty: Certainty::Declared },
            dockerfile: None,
            steps: vec![format!("{at} packs {}", or_root(&system.dir))],
        };
    }

    // What names suggest, for images that could be ours at all.
    let ours = names.iter().any(|n| is_ours(n, owners));
    // One bare word is Docker Hub's own image: `redis`, not something of ours called redis.
    if ours || names.iter().any(|n| n.open) {
        let wanted: BTreeSet<String> = names
            .iter()
            .flat_map(|n| {
                let joined = n.namespace().last().map(|s| plain(&format!("{s}-{}", n.last())));
                [Some(plain(n.last())), joined].into_iter().flatten()
            })
            .collect();
        for &r in &order {
            let found: Vec<Candidate> = repos[r]
                .images
                .iter()
                .enumerate()
                .filter(|(_, d)| !classify::is_support_dir(parent(&d.path)))
                .filter(|(_, d)| d.aliases.iter().any(|a| wanted.contains(a)))
                .map(|(i, d)| Candidate {
                    repo: r,
                    image: i,
                    context: parent(&d.path),
                    options: None,
                })
                .collect();
            let found = if found.is_empty() { alike(&repos[r], r, &names, all) } else { found };
            if !found.is_empty() {
                let step =
                    format!("{} has a name like {name}", repos[r].images[found[0].image].path);
                return follow(repos, &found, Certainty::Inferred, vec![step]);
            }
        }
    }
    if let Some(at) = nameless {
        return unresolved(format!("{at} builds it from a file that is not in git"), Vec::new());
    }
    if ours {
        let by = name.namespace().join("/");
        return unresolved(format!("published under {by}, but nothing here builds it"), Vec::new());
    }
    if name.open || name.parts.iter().any(|p| !is_known(p)) {
        return unresolved(
            format!("nothing here builds {name}, and git does not say where it comes from"),
            Vec::new(),
        );
    }
    Found { outcome: Outcome::External, dockerfile: None, steps: Vec::new() }
}

/// A test may build the first half of a Dockerfile under the name of the whole. That is no
/// evidence for what the published image holds, if the two hold different things.
fn partial(repo: &Repo, found: &[Candidate], name: &Name) -> Option<String> {
    let [Candidate { image, context, options: Some(options), .. }] = found else { return None };
    let stage = options.stage.as_deref()?;
    if plain(stage) == plain(name.last()) {
        return None;
    }
    let whole = Options { stage: None, ..(*options).clone() };
    let systems = |options: &Options| match repo.contents(*image, context, options, 0) {
        Contents::Code { systems, .. } => Some(systems),
        _ => None,
    };
    let path = &repo.images[*image].path;
    (systems(options)? != systems(&whole)?)
        .then(|| format!("only stage {stage} of {path} is seen being built, and the rest differs"))
}

/// `kfp-persistence-agent` for `persistenceagent/Dockerfile`: a prefix that a project puts on
/// everything it publishes. One such name could be a coincidence, so some other image has to
/// have the same prefix and lead to another Dockerfile.
fn alike<'r>(
    repo: &'r Repo,
    r: usize,
    names: &[Name],
    all: &BTreeSet<String>,
) -> Vec<Candidate<'r>> {
    let whole = plain(&repo.tip.facts.name);
    let only = |rest: &str| {
        let rest = plain(rest);
        let fits =
            |d: &Image| !classify::is_support_dir(parent(&d.path)) && d.aliases.contains(&rest);
        // `clickhouse-shop` is a clickhouse for shop, not shop.
        let mut found = repo
            .images
            .iter()
            .enumerate()
            .filter(|(_, d)| rest != whole && fits(d))
            .map(|(i, _)| i);
        let first = found.next()?;
        found.next().is_none().then_some(first)
    };
    for name in names {
        for (at, _) in name.last().match_indices('-') {
            let (prefix, rest) = name.last().split_at(at + 1);
            let Some(image) = only(rest) else { continue };
            let siblings = all.iter().filter_map(|n| only(n.strip_prefix(prefix)?));
            if siblings.into_iter().any(|other| other != image) {
                let context = parent(&repo.images[image].path);
                return vec![Candidate { repo: r, image, context, options: None }];
            }
        }
    }
    Vec::new()
}

fn ko(repos: &[Repo], import: &str) -> Found {
    for r in repos {
        for (module, dir) in &r.modules {
            let Some(rest) = import.strip_prefix(module.as_str()) else { continue };
            let Some(path) = join(dir, rest.trim_start_matches('/')) else { continue };
            if let Some(i) = r.system_at(&path) {
                return Found {
                    outcome: Outcome::Code {
                        systems: vec![r.systems[i].id.clone()],
                        certainty: Certainty::Declared,
                    },
                    dockerfile: None,
                    steps: vec![format!("ko builds {import}")],
                };
            }
        }
    }
    unresolved(format!("ko builds {import}, which is not in these repositories"), Vec::new())
}

fn follow(repos: &[Repo], found: &[Candidate], named: Certainty, mut steps: Vec<String>) -> Found {
    let path = |f: &Candidate| {
        let repo = &repos[f.repo];
        format!("{}:{}", repo.tip.facts.name, repo.images[f.image].path)
    };
    let mut systems = BTreeSet::new();
    let mut certainty = named;
    let (mut base, mut fetched) = (None, false);
    for f in found {
        let repo = &repos[f.repo];
        match repo.contents(f.image, f.context, f.options.unwrap_or(&Options::default()), 0) {
            Contents::Code { systems: s, certainty: c, steps: how } => {
                systems.extend(s.into_iter().map(|s| repo.systems[s].id.clone()));
                certainty = certainty.min(c);
                steps.extend(how);
            }
            Contents::Wraps(b) => base = Some(b),
            Contents::Fetched => fetched = true,
            Contents::Unknown => {}
        }
    }
    let files: Vec<String> = found.iter().map(path).collect();
    let dockerfile = Some(files[0].clone());
    // Several Dockerfiles for one name are variants, unless they disagree about what is inside.
    if found.len() > 1 && systems.len() > 1 {
        let reason = format!("{} could each build it", files.join(" and "));
        return Found { outcome: Outcome::Unresolved { reason }, dockerfile: None, steps };
    }
    let outcome = match base {
        _ if !systems.is_empty() => {
            Outcome::Code { systems: systems.into_iter().collect(), certainty }
        }
        Some(base) => Outcome::Wraps { base },
        None if fetched => {
            Outcome::Unresolved { reason: format!("{} builds code that it downloads", files[0]) }
        }
        None => {
            Outcome::Unresolved { reason: format!("{} does not say what code it holds", files[0]) }
        }
    };
    Found { outcome, dockerfile, steps }
}
