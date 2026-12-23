//! cgraph for coding agents: the Model Context Protocol over stdio.
//!
//! The protocol is JSON-RPC, one message per line. The part cgraph needs (say hello, list
//! tools, call a tool) is small enough to write out here rather than take a dependency for.
//!
//! There are two eras of MCP and this speaks both. From 2026-07-28 every request states its
//! own version and there is no session. Before that a client opens with `initialize`, and
//! everything after it in the process follows the version agreed there.
//!
//! Tools answer questions an agent has before and after editing, and say in their
//! descriptions when each is worth calling. Answers are compact text: an agent pays for
//! every token it reads.

use crate::Target;
use anyhow::{Context, Result, bail};
use cgraph_core::graph::{Direction, EdgeKind, NodeKind};
use cgraph_engine::model::Model;
use cgraph_engine::views::{DEFAULT_HALF_LIFE, HotQuery, Lens, Level};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{BufRead, Write};

/// Versions in which each request stands alone.
const MODERN: &str = "2026-07-28";
/// Versions that begin with `initialize`, newest first. A client asking for one of these
/// gets it; any other gets the newest.
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_KEY: &str = "io.modelcontextprotocol/serverInfo";

const INVALID_PARAMS: i32 = -32602;
const UNSUPPORTED_VERSION: i32 = -32022;

/// The tool list only changes with the binary.
const LIST_TTL_MS: u64 = 3_600_000;

const INSTRUCTIONS: &str = "cgraph knows this codebase's structure and its git history at \
the level of functions and types. Call `orient` first in an unfamiliar repository, `impact` \
before changing something others may depend on, and `in_flight` to see whether another branch \
is already changing it. Symbols are named `repo:path::Name`; the end of an id is enough when \
it is unambiguous.";

pub fn run(target: &Target, frozen: bool) -> Result<()> {
    let mut server = Server { target, frozen, legacy: false, cached: None };
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.handle(&line) {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
    Ok(())
}

struct Server<'a> {
    target: &'a Target,
    frozen: bool,
    /// The client opened with `initialize`.
    legacy: bool,
    cached: Option<(i64, Model)>,
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

impl Server<'_> {
    fn handle(&mut self, line: &str) -> Option<Value> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return Some(error(Value::Null, -32700, "not valid JSON"));
        };
        // Notifications have no id and must not be answered.
        let id = message.get("id")?.clone();
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return Some(error(id, -32600, "not a request"));
        };
        if !(id.is_string() || id.is_number()) {
            return Some(error(Value::Null, -32600, "a request id must be a string or number"));
        }
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let meta = params.get("_meta");
        let version = meta.and_then(|m| m.get(VERSION_KEY));
        let modern = version.is_some();
        if let Some(version) = version {
            if version != MODERN {
                let mut e = error(id, UNSUPPORTED_VERSION, "Unsupported protocol version");
                let supported: Vec<&str> = [MODERN].into_iter().chain(LEGACY).collect();
                e["error"]["data"] = json!({ "supported": supported, "requested": version });
                return Some(e);
            }
            if !meta.is_some_and(|m| m.get(CAPABILITIES_KEY).is_some_and(Value::is_object)) {
                let message = format!("_meta must include {CAPABILITIES_KEY}");
                return Some(error(id, INVALID_PARAMS, &message));
            }
        } else if method == "initialize" {
            self.legacy = true;
        } else if !self.legacy && method != "ping" {
            let message = format!("_meta must include {VERSION_KEY}, or call initialize first");
            return Some(error(id, INVALID_PARAMS, &message));
        }

        let who = json!({ "name": "cgraph", "version": env!("CARGO_PKG_VERSION") });
        let mut cacheable = false;
        let mut result = match method {
            "initialize" if !modern => {
                let asked = params.get("protocolVersion").and_then(Value::as_str);
                let version = asked.filter(|v| LEGACY.contains(v)).unwrap_or(LEGACY[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": who,
                    "instructions": INSTRUCTIONS,
                })
            }
            "ping" if !modern => json!({}),
            "server/discover" if modern => {
                cacheable = true;
                let supported: Vec<&str> = [MODERN].into_iter().chain(LEGACY).collect();
                json!({
                    "supportedVersions": supported,
                    "capabilities": { "tools": {} },
                    "instructions": INSTRUCTIONS,
                })
            }
            "tools/list" => {
                cacheable = true;
                json!({ "tools": tools() })
            }
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
                if !tools().iter().any(|t| t["name"] == name) {
                    return Some(error(id, INVALID_PARAMS, &format!("no tool called {name:?}")));
                }
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                // A failed lookup is something the agent can act on, so it goes back as a
                // tool result rather than a protocol error.
                let (text, failed) = match self.call(name, &args) {
                    Ok(text) => (text, false),
                    Err(e) => (format!("{e:#}"), true),
                };
                json!({ "content": [{ "type": "text", "text": text }], "isError": failed })
            }
            _ => return Some(error(id, -32601, &format!("unknown method {method:?}"))),
        };
        if modern {
            result["resultType"] = json!("complete");
            result["_meta"] = json!({ SERVER_KEY: who });
            if cacheable {
                result["ttlMs"] = json!(LIST_TTL_MS);
                result["cacheScope"] = json!("public");
            }
        }
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    fn model(&mut self) -> Result<&Model> {
        if !self.frozen {
            self.target.refresh()?;
        }
        let mut store = cgraph_store::open_read_only(&self.target.store)?;
        let generation = store.generation()?;
        if self.cached.as_ref().is_none_or(|(g, _)| *g != generation) {
            self.cached = Some((generation, Model::load(store.as_mut())?));
        }
        Ok(&self.cached.as_ref().expect("just set").1)
    }

    fn call(&mut self, tool: &str, args: &Value) -> Result<String> {
        let m = self.model()?;
        let text = |key: &str| args.get(key).and_then(Value::as_str);
        let number = |key: &str, default: u64, max: u64| {
            args.get(key).and_then(Value::as_u64).unwrap_or(default).clamp(1, max)
        };
        match tool {
            "orient" => orient(m),
            "hot" => hot(
                m,
                text("view").unwrap_or("dev"),
                text("level").unwrap_or("symbol"),
                text("filter").unwrap_or_default(),
                number("limit", 15, 100) as usize,
            ),
            "find" => find(m, text("query").context("`query` is required")?),
            "impact" => impact(
                m,
                text("symbol").context("`symbol` is required")?,
                number("depth", 3, 8) as u32,
            ),
            "history" => history(
                m,
                text("symbol").context("`symbol` is required")?,
                number("limit", 10, 50) as usize,
            ),
            "in_flight" => in_flight(m, text("filter").unwrap_or_default()),
            _ => bail!("no tool called {tool:?}"),
        }
    }
}

fn tools() -> Vec<Value> {
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": { "type": "object", "properties": properties, "required": required },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        })
    };
    let symbol = json!({ "type": "string", "description": "Id, or the end of one: `Server.run`, `src/main.rs`" });
    vec![
        tool(
            "orient",
            "Overview of the codebase: size, busiest directories, code that most else depends on, \
             and external dependencies. Use when starting work in a repository you do not know.",
            json!({}),
            &[],
        ),
        tool(
            "hot",
            "Rank symbols, files or directories by recent change. Views: `ci` trunk only, `dev` all \
             branches, `delta` only unmerged work, `risk` change weighted by how much depends on it. \
             Use to find where the active development is.",
            json!({
                "view": { "type": "string", "enum": ["ci", "dev", "delta", "risk"] },
                "level": { "type": "string", "enum": ["symbol", "file", "dir"] },
                "filter": { "type": "string", "description": "Only ids containing this text" },
                "limit": { "type": "integer" },
            }),
            &[],
        ),
        tool(
            "find",
            "Find symbols, files and directories by name. Returns ids with line numbers.",
            json!({ "query": { "type": "string" } }),
            &["query"],
        ),
        tool(
            "impact",
            "Everything that uses a symbol, directly and transitively, and what usually changes \
             together with its file. Use before editing something, to see what else needs attention.",
            json!({ "symbol": symbol, "depth": { "type": "integer" } }),
            &["symbol"],
        ),
        tool(
            "history",
            "Commits that structurally changed a symbol, following it through renames and moves and \
             ignoring formatting. More precise than `git log -L`. Use to learn why code is the way it is.",
            json!({ "symbol": symbol, "limit": { "type": "integer" } }),
            &["symbol"],
        ),
        tool(
            "in_flight",
            "Unmerged branches and the symbols they are changing, with conflicts between them. Use \
             before starting a change, to avoid duplicating or colliding with work in progress.",
            json!({ "filter": { "type": "string", "description": "Only symbols whose id contains this" } }),
            &[],
        ),
    ]
}

/// History is written by people, some of them outsiders, and it is about to be read by a
/// language model. One line each, no control characters, bounded length.
fn quote(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).take(120).collect();
    format!("{clean:?}")
}

fn orient(m: &Model) -> Result<String> {
    let o = m.overview(DEFAULT_HALF_LIFE);
    let mut out = String::new();
    for r in &o.generated_from {
        writeln!(
            out,
            "{}: trunk {}, {} commits, {} authors, {} commits in flight",
            r.name, r.trunk, r.commits_on_trunk, r.authors, r.commits_in_flight
        )?;
    }
    let kinds: Vec<String> = o.nodes.iter().map(|(k, n)| format!("{n} {k}")).collect();
    writeln!(out, "contains: {}", kinds.join(", "))?;

    let q = |lens, level, limit| HotQuery { lens, level, limit, ..HotQuery::default() };
    writeln!(out, "\nbusiest directories (heat, commits):")?;
    for r in m.hot(&q(Lens::Dev, Level::Directory, 8)) {
        writeln!(out, "  {} ({:.1}, {})", r.id, r.dev, r.commits)?;
    }
    writeln!(out, "\nmost depended-on symbols (direct users):")?;
    let mut central: Vec<(usize, u32)> = (0..m.graph.nodes.len() as u32)
        .filter(|&n| {
            let node = m.graph.node(n);
            !node.qual.is_empty() && !node.vendored && !node.generated
        })
        .map(|n| (m.adjacency.neighbors(n, Direction::Dependents).len(), n))
        .collect();
    central.sort_by_key(|&(users, n)| (std::cmp::Reverse(users), n));
    for (users, n) in central.into_iter().take(12).filter(|(users, _)| *users > 0) {
        writeln!(out, "  {} ({users})", m.graph.node(n).id())?;
    }
    let direct: std::collections::BTreeSet<&str> = m
        .graph
        .edges
        .iter()
        .filter(|(s, _, k, _)| {
            *k == EdgeKind::DependsOn && m.graph.node(*s).kind != NodeKind::External
        })
        .map(|(_, d, _, _)| m.graph.node(d).name.as_str())
        .collect();
    if !direct.is_empty() {
        let shown: Vec<&str> = direct.iter().take(40).copied().collect();
        writeln!(out, "\ndirect dependencies ({}): {}", direct.len(), shown.join(", "))?;
    }
    Ok(out)
}

fn hot(m: &Model, view: &str, level: &str, filter: &str, limit: usize) -> Result<String> {
    let rows = m.hot(&HotQuery {
        lens: Lens::parse(view)?,
        level: Level::parse(level)?,
        limit,
        filter: filter.to_string(),
        ..HotQuery::default()
    });
    if rows.is_empty() {
        return Ok("nothing matching has been touched".into());
    }
    let mut out = String::from("score  commits  authors  users  id\n");
    for r in rows {
        writeln!(
            out,
            "{:.2}  {}  {}  {}  {}{}",
            r.score,
            r.commits,
            r.authors,
            r.dependents,
            r.id,
            if r.pending { "  (only on a branch)" } else { "" }
        )?;
    }
    Ok(out)
}

fn find(m: &Model, query: &str) -> Result<String> {
    let found = m.search(query);
    if found.is_empty() {
        bail!("nothing matches {query:?}");
    }
    let mut out = String::new();
    for &n in found.iter().take(40) {
        let node = m.graph.node(n);
        writeln!(out, "{}  {} lines {}-{}", node.id(), node.kind.name(), node.start, node.end)?;
    }
    if found.len() > 40 {
        writeln!(out, "and {} more; use a longer query", found.len() - 40)?;
    }
    Ok(out)
}

fn impact(m: &Model, symbol: &str, depth: u32) -> Result<String> {
    let n = m.find(symbol)?;
    let hood = m.neighborhood(n, Direction::Dependents, depth, 80);
    let detail = m.detail(n, DEFAULT_HALF_LIFE, 0);
    let mut out = format!("{} ({})\n", hood.root, detail.row.kind);
    if !detail.in_flight_on.is_empty() {
        writeln!(out, "ALREADY BEING CHANGED on: {}", detail.in_flight_on.join(", "))?;
    }
    let affected = hood.nodes.iter().filter(|r| r.distance > 0).count() + hood.omitted;
    if affected == 0 {
        writeln!(out, "no users found (dynamic use would not show up here)")?;
    }
    if detail.calls_may_be_missing {
        let name = detail.row.name.rsplit('.').next().unwrap_or_default();
        writeln!(
            out,
            "INCOMPLETE: other methods share the name `{name}`, so calls through a value are not \
             linked. Search the source for `.{name}(` as well."
        )?;
    }
    let mut at = 0;
    for r in hood.nodes.iter().filter(|r| r.distance > 0) {
        if r.distance != at {
            at = r.distance;
            writeln!(out, "{at} step{} away:", if at == 1 { "" } else { "s" })?;
        }
        let guess = hood.edges.iter().any(|e| e.from == r.id && e.provenance == "inferred")
            && !hood.edges.iter().any(|e| e.from == r.id && e.provenance != "inferred");
        writeln!(out, "  {}{}", r.id, if guess { "  (matched by method name only)" } else { "" })?;
    }
    if hood.omitted > 0 {
        writeln!(out, "and {} more", hood.omitted)?;
    }
    let file = cgraph_lang::link::node_id(&detail.row.repo, &detail.row.path, "");
    let partners: Vec<String> = m
        .coupling(usize::MAX, false)
        .into_iter()
        .filter(|c| c.a == file || c.b == file)
        .take(6)
        .map(|c| {
            let other = if c.a == file { c.b } else { c.a };
            format!("  {other} ({}% of the time)", c.percent)
        })
        .collect();
    if !partners.is_empty() {
        writeln!(out, "files that usually change with this one:\n{}", partners.join("\n"))?;
    }
    Ok(out)
}

fn history(m: &Model, symbol: &str, limit: usize) -> Result<String> {
    let d = m.detail(m.find(symbol)?, DEFAULT_HALF_LIFE, limit);
    let mut out = format!(
        "{}: {} commits by {} authors, heat {:.2}\n",
        d.row.id, d.row.commits, d.row.authors, d.row.dev
    );
    for h in d.history {
        writeln!(
            out,
            "{} {} {}{} {}",
            crate::args::date(h.commit.time),
            h.commit.oid,
            h.verb,
            if h.dev { " (unmerged)" } else { "" },
            quote(&h.commit.subject)
        )?;
    }
    Ok(out)
}

fn in_flight(m: &Model, filter: &str) -> Result<String> {
    let c = m.contention();
    let filter = filter.to_lowercase();
    let hit = |id: &str| filter.is_empty() || id.to_lowercase().contains(&filter);
    let mut out = String::new();
    let several = m.repos.len() > 1;
    // A name alone is not enough: two repositories can both have a `fix`.
    let is_active = |repo: &str, name: &str| {
        c.branches.iter().any(|x| x.repo == repo && x.name == name && x.state == "active")
    };
    let active: Vec<_> = m
        .repos
        .iter()
        .flat_map(|r| r.branches.iter().map(move |b| (&r.repo.name, b)))
        .filter(|(repo, b)| is_active(repo, &b.name))
        .collect();
    let touching = active.iter().filter_map(|(repo, b)| {
        let ids = b.work.touched.keys().map(|n| m.graph.node(*n).id());
        let touched: Vec<String> = ids.filter(|id| hit(id)).collect();
        (!touched.is_empty()).then_some((repo, b, touched))
    });
    for (repo, b, mut touched) in touching.take(30) {
        let more = touched.len().saturating_sub(12);
        touched.truncate(12);
        writeln!(
            out,
            "{} ({} commits ahead):\n  {}",
            quote(&if several { format!("{repo}:{}", b.name) } else { b.name.clone() }),
            b.ahead,
            touched.join("\n  ")
        )?;
        if more > 0 {
            writeln!(out, "  and {more} more")?;
        }
    }
    for o in c.overlaps.iter().filter(|o| hit(&o.id)).take(20) {
        writeln!(out, "CONFLICT RISK {} is changed on {}", o.id, o.branches.join(" and "))?;
    }
    for x in c.crossings.iter().filter(|x| hit(&x.callee) || hit(&x.caller)).take(20) {
        writeln!(
            out,
            "CONFLICT RISK {} (changing on {}) is used by {} (changing on {})",
            x.callee, x.changed_on, x.caller, x.used_on
        )?;
    }
    if out.is_empty() {
        out.push_str("no unmerged branch is changing this\n");
    }
    Ok(out)
}
