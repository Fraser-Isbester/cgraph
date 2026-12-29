//! Terminal output. JSON output is the view types as they are.

use crate::args::date;
use anyhow::Result;
use cgraph_engine::atlas::brief::{Brief, Reading};
use cgraph_engine::atlas::{BoxKind, Edge, LinkKind, View};
use cgraph_engine::index::Report;
use cgraph_engine::model::{DAY, Model};
use cgraph_engine::survey::{Activity, Kind, Survey, System};
use cgraph_engine::verify::Check;
use cgraph_engine::views::*;
use cgraph_engine::wiring::{Certainty, Link, Outcome, Wiring};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{IsTerminal, Write as _, stdout};

pub struct Out {
    json: bool,
    color: bool,
    /// Kept here instead of printed.
    kept: Option<RefCell<String>>,
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Right,
}
use Align::{Left, Right};

const DIM: &str = "2";
const BOLD: &str = "1";
const RED: &str = "31";
const GREEN: &str = "32";
const CYAN: &str = "36";
/// Coolest to hottest, 256-colour.
const EMBER: [&str; 6] = ["38;5;240", "38;5;130", "38;5;166", "38;5;202", "38;5;208", "38;5;220"];

fn width(text: &str) -> usize {
    text.chars().count()
}

/// Keep the end, which is the informative part of a path.
fn clip(text: &str, max: usize) -> String {
    let n = width(text);
    if n <= max {
        return text.to_string();
    }
    format!("…{}", text.chars().skip(n - max + 1).collect::<String>())
}

/// Keep the start, for prose.
fn start(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    format!("{}…", text.chars().take(max - 1).collect::<String>().trim_end())
}

/// Whatever a repository contains comes from strangers. Keep it from driving the terminal.
fn safe(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}

/// The same for text that has lines of its own.
pub fn safe_lines(text: &str) -> String {
    text.split('\n').map(safe).collect::<Vec<_>>().join("\n")
}

fn plural(n: usize, noun: &str) -> String {
    let ending = match n {
        1 => "",
        _ if noun.ends_with('h') => "es",
        _ => "s",
    };
    if let Some(stem) = noun.strip_suffix('y').filter(|_| n != 1) {
        return format!("{n} {stem}ies");
    }
    format!("{n} {noun}{ending}")
}

fn span(seconds: i64) -> String {
    match seconds {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 2 * DAY => format!("{}h", s / 3600),
        s if s < 90 * DAY => format!("{}d", s / DAY),
        s if s < 730 * DAY => format!("{}mo", s / (30 * DAY)),
        s => format!("{}y", s / (365 * DAY)),
    }
}

impl Out {
    pub fn new(json: bool) -> Out {
        let color = stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        Out { json, color, kept: None }
    }

    /// What `say` would print, as plain text.
    pub fn text(say: impl FnOnce(&Out) -> Result<()>) -> Result<String> {
        let out = Out { json: false, color: false, kept: Some(RefCell::default()) };
        say(&out)?;
        Ok(out.kept.map(RefCell::into_inner).unwrap_or_default())
    }

    fn paint(&self, style: &str, text: &str) -> String {
        if self.color { format!("\x1b[{style}m{text}\x1b[0m") } else { text.to_string() }
    }

    fn print_json(&self, value: &impl Serialize) -> Result<()> {
        writeln!(stdout().lock(), "{}", serde_json::to_string_pretty(value)?)?;
        Ok(())
    }

    fn line(&self, text: &str) -> Result<()> {
        match &self.kept {
            Some(kept) => writeln!(kept.borrow_mut(), "{text}")?,
            None => writeln!(stdout().lock(), "{text}")?,
        }
        Ok(())
    }

    /// Columns sized to their content. The last one is never padded.
    fn table(&self, columns: &[(&str, Align)], rows: &[Vec<(String, &str)>]) -> Result<()> {
        let widths: Vec<usize> = columns
            .iter()
            .enumerate()
            .map(|(i, (name, _))| {
                rows.iter().map(|r| width(&r[i].0)).chain([width(name)]).max().unwrap_or(0)
            })
            .collect();
        let cell = |i: usize, text: &str, style: &str| {
            let pad = " ".repeat(widths[i].saturating_sub(width(text)));
            let text = if style.is_empty() { text.to_string() } else { self.paint(style, text) };
            match columns[i].1 {
                Right => format!("{pad}{text}"),
                Left if i + 1 == columns.len() => text,
                Left => format!("{text}{pad}"),
            }
        };
        let head: Vec<String> =
            columns.iter().enumerate().map(|(i, (name, _))| cell(i, name, DIM)).collect();
        let mut out = vec![head.join("  ")];
        for r in rows {
            let cells: Vec<String> =
                r.iter().enumerate().map(|(i, (t, s))| cell(i, t, s)).collect();
            out.push(cells.join("  "));
        }
        self.line(&out.join("\n"))
    }

    pub fn survey(&self, s: &Survey, all: bool, limit: usize) -> Result<()> {
        if self.json {
            return self.print_json(s);
        }
        let shown: Vec<&System> = s.systems.iter().filter(|x| all || !x.support).collect();
        let rows: Vec<_> = shown
            .iter()
            .take(limit)
            .map(|x| {
                let state = match x.activity {
                    Activity::Active => ("active", GREEN),
                    Activity::Quiet => ("quiet", ""),
                    Activity::Dormant => ("dormant", DIM),
                    Activity::Unknown => ("?", DIM),
                };
                let kind = if x.kind == Kind::Program { "program" } else { "package" };
                let since = |t: Option<i64>| t.map_or("?".into(), |t| span((s.as_of - t).max(0)));
                let languages: Vec<&str> =
                    x.languages.iter().take(2).map(|l| l.0.as_str()).collect();
                vec![
                    (safe(&clip(&x.id, 60)), BOLD),
                    (kind.to_string(), ""),
                    (x.lines.to_string(), ""),
                    (languages.join(", "), ""),
                    (since(x.first), ""),
                    (state.0.to_string(), state.1),
                    (x.recent_commits.to_string(), ""),
                    (safe(x.authors.first().map_or("", |a| a.0.as_str())), ""),
                    (safe(&start(x.about.as_ref().map_or("", |a| a.0.as_str()), 70)), DIM),
                ]
            })
            .collect();
        self.table(
            &[
                ("system", Left),
                ("kind", Left),
                ("lines", Right),
                ("languages", Left),
                ("age", Right),
                ("state", Left),
                ("90d", Right),
                ("most commits by", Left),
                ("in its own words", Left),
            ],
            &rows,
        )?;
        self.line("")?;
        if shown.len() > limit {
            self.line(&format!("{} more: raise --limit", shown.len() - limit))?;
        }
        let hidden = s.systems.len() - shown.len();
        if hidden > 0 {
            self.line(&format!("{hidden} examples, tests and tools not shown: add --all"))?;
        }
        if s.unowned.files > 0 {
            self.line(&format!(
                "{} of code, {} lines, in no system",
                plural(s.unowned.files, "file"),
                s.unowned.lines
            ))?;
        }
        let mix: Vec<String> =
            s.classes.iter().map(|(c, t)| format!("{} {}", t.files, c.name())).collect();
        self.line(&format!(
            "{}: {}",
            match s.repos.len() {
                1 => "1 repository".to_string(),
                n => format!("{n} repositories"),
            },
            mix.join(", ")
        ))?;
        if !s.unknown.is_empty() {
            let kinds: Vec<String> =
                s.unknown.iter().take(8).map(|(e, n)| format!("{} ×{n}", safe(e))).collect();
            self.line(&self.paint(DIM, &format!("unknown: {}", kinds.join(", "))))?;
        }
        for r in s.repos.iter().filter(|r| r.shallow) {
            self.line(&format!("{} is a shallow clone: its ages are unknown", safe(&r.name)))?;
        }
        Ok(())
    }

    pub fn wiring(&self, w: &Wiring, all: bool, why: bool, unresolved: bool) -> Result<()> {
        if self.json {
            return self.print_json(w);
        }
        let shown: Vec<&Link> = w.links.iter().filter(|l| all || !l.support).collect();
        let (mut declared, mut inferred, mut wraps, mut external, mut lost) = (0, 0, 0, 0, 0);
        let mut rows = Vec::new();
        for l in &shown {
            let (code, style) = match &l.outcome {
                Outcome::Code { systems, certainty } => {
                    let sure = *certainty == Certainty::Declared;
                    *(if sure { &mut declared } else { &mut inferred }) += 1;
                    let mark = if sure { "" } else { " (inferred)" };
                    (format!("{}{mark}", systems.join(", ")), GREEN)
                }
                Outcome::Wraps { base } => {
                    wraps += 1;
                    (format!("only configures {base}"), "")
                }
                Outcome::External => {
                    external += 1;
                    ("external".to_string(), DIM)
                }
                Outcome::Unresolved { reason } => {
                    lost += 1;
                    (format!("? {reason}"), RED)
                }
            };
            if unresolved && !matches!(l.outcome, Outcome::Unresolved { .. }) {
                continue;
            }
            let init = if l.init { " (init)" } else { "" };
            rows.push(vec![
                (safe(&format!("{}/{}{init}", l.kind, l.workload)), BOLD),
                (safe(&clip(l.image.split('@').next().unwrap_or_default(), 60)), ""),
                (safe(&code), style),
            ]);
            if why {
                let defined = std::iter::once(format!("defined in {}", l.defined[0]));
                for step in defined.chain(l.steps.iter().cloned()) {
                    rows.push(vec![
                        (String::new(), ""),
                        (String::new(), ""),
                        (safe(&format!("  {step}")), DIM),
                    ]);
                }
            }
        }
        self.table(&[("runs", Left), ("image", Left), ("code", Left)], &rows)?;
        self.line("")?;
        self.line(&format!(
            "{}: {} run code here ({inferred} inferred), {wraps} configure another image, \
             {external} external, {lost} unresolved",
            plural(shown.len(), "container"),
            declared + inferred,
        ))?;
        if w.links.len() > shown.len() {
            let hidden = w.links.len() - shown.len();
            self.line(&format!("{hidden} in examples, tests and tools not shown: add --all"))?;
        }
        if !w.unreadable.is_empty() {
            let some: Vec<String> = w.unreadable.iter().take(5).map(|p| safe(p)).collect();
            self.line(&format!(
                "{} could not be read: {}",
                plural(w.unreadable.len(), "file"),
                some.join(", ")
            ))?;
        }
        Ok(())
    }

    pub fn brief(&self, b: &Brief) -> Result<()> {
        if self.json {
            return self.print_json(b);
        }
        self.line(brief(b, |style, text| self.paint(style, text)).trim_end())
    }

    pub fn map(&self, v: &View, why: bool) -> Result<()> {
        if self.json {
            return self.print_json(v);
        }
        let mut order: Vec<usize> = (0..v.nodes.len()).collect();
        order.sort_by_key(|i| (v.nodes[*i].layer, std::cmp::Reverse(v.nodes[*i].lines)));
        let linked: BTreeSet<usize> = v.edges.iter().flat_map(|e| [e.from, e.to]).collect();
        let mut rows = Vec::new();
        for i in order {
            let n = &v.nodes[i];
            // They are named where they are used.
            if matches!(n.kind, BoxKind::External | BoxKind::Unresolved) {
                continue;
            }
            let mut uses: Vec<String> = Vec::new();
            let mut because = Vec::new();
            let mut by_end: BTreeMap<usize, Vec<&Edge>> = BTreeMap::new();
            for e in v.edges.iter().filter(|e| e.from == i && e.kind != LinkKind::Together) {
                by_end.entry(e.to).or_default().push(e);
            }
            for (to, edges) in by_end {
                let other = &v.nodes[to];
                let how: Vec<&str> = edges.iter().map(|e| verb(e.kind)).collect();
                let sure = edges.iter().any(|e| e.certainty == Certainty::Declared);
                let sure = if sure { "" } else { ", inferred" };
                let lost = if other.kind == BoxKind::Unresolved { "? " } else { "" };
                uses.push(format!("{lost}{} ({}{sure})", other.name, how.join(", ")));
                for e in edges {
                    let said = e.evidence.iter().take(2).cloned().collect::<Vec<_>>().join(", ");
                    because.push(format!("  {} {}: {said}", verb(e.kind), other.name));
                }
            }
            for e in v.edges.iter().filter(|e| e.kind == LinkKind::Together) {
                if e.from == i || e.to == i {
                    let other = &v.nodes[if e.from == i { e.to } else { e.from }];
                    because.push(format!("  changes with {}: {}", other.name, e.evidence[0]));
                }
            }
            let state = match n.activity {
                _ if n.new => ("new", GREEN),
                Activity::Active => ("active", GREEN),
                Activity::Quiet => ("quiet", ""),
                Activity::Dormant => ("dormant", DIM),
                Activity::Unknown => ("?", DIM),
            };
            let languages: Vec<&str> = n.languages.iter().take(2).map(|l| l.0.as_str()).collect();
            let uses = match (uses.is_empty(), linked.contains(&i)) {
                (true, false) => (String::from("no links found"), DIM),
                (true, true) => (String::new(), ""),
                (false, _) => (safe(&uses.join(", ")), ""),
            };
            rows.push(vec![
                (safe(&clip(&n.name, 44)), BOLD),
                (n.lines.to_string(), ""),
                (languages.join(", "), ""),
                (state.0.to_string(), state.1),
                uses,
            ]);
            if why {
                for b in because {
                    let empty = || (String::new(), "");
                    rows.push(vec![empty(), empty(), empty(), empty(), (safe(&b), DIM)]);
                }
            }
        }
        self.table(
            &[
                ("name", Left),
                ("lines", Right),
                ("languages", Left),
                ("state", Left),
                ("uses", Left),
            ],
            &rows,
        )?;
        self.line("")?;
        for (title, list) in [("used by", &v.used_by), ("uses", &v.uses)] {
            let names: BTreeSet<&str> = list.iter().map(|o| o.name.as_str()).collect();
            if !names.is_empty() {
                let some: Vec<String> = names.iter().take(12).map(|n| safe(n)).collect();
                let more = names.len().saturating_sub(some.len());
                let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                self.line(&format!("{title}, elsewhere: {}{more}", some.join(", ")))?;
            }
        }
        if v.hidden > 0 {
            self.line(&format!("{} examples, tests and tools not shown: add --all", v.hidden))?;
        }
        if !v.unread.is_empty() {
            let gaps: Vec<String> =
                v.unread.iter().take(6).map(|(l, n)| format!("{l} ({n} lines)")).collect();
            self.line(&format!(
                "imports are not read in {}, so links may be missing",
                gaps.join(", ")
            ))?;
        }
        Ok(())
    }

    fn heat_bar(&self, value: f64, max: f64) -> (String, &'static str) {
        const BLOCKS: [char; 8] = ['▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];
        let share = if max > 0.0 { (value / max).clamp(0.0, 1.0) } else { 0.0 };
        let eighths = ((share * 64.0).round() as usize).max(1);
        let mut bar = "█".repeat(eighths / 8);
        if !eighths.is_multiple_of(8) {
            bar.push(BLOCKS[eighths % 8 - 1]);
        }
        (bar, EMBER[((share * 5.0).round() as usize).min(5)])
    }

    pub fn reports(&self, reports: &[Report], store: &str) -> Result<()> {
        if self.json {
            let rows: Vec<_> = reports
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "name": r.name, "trunk": r.trunk_name, "branches": r.branches,
                        "new_commits": r.new_commits, "pruned_commits": r.pruned_commits,
                        "total_commits": r.total_commits, "changed_files": r.changed_files,
                        "removed_files": r.removed_files, "unchanged": r.unchanged,
                        "shallow": r.shallow, "named_files": r.named_files,
                        "strange_files": r.strange_files, "seconds": r.elapsed.as_secs_f64(),
                    })
                })
                .collect();
            return self.print_json(&rows);
        }
        for r in reports {
            let name = self.paint(BOLD, &safe(&r.name));
            let took = format!("{:.1}s", r.elapsed.as_secs_f64());
            if r.unchanged {
                self.line(&format!("{name}: already up to date ({} commits)", r.total_commits))?;
            } else {
                let mut parts = vec![format!("{} new commits", r.new_commits)];
                if r.pruned_commits > 0 {
                    parts.push(format!("{} dropped", r.pruned_commits));
                }
                parts.push(format!("{} files changed on {}", r.changed_files, safe(&r.trunk_name)));
                parts.push(format!("{} branch tips", r.branches));
                self.line(&format!("{name}: {} in {took}", parts.join(", ")))?;
            }
            if r.named_files > 0 {
                let others = match r.strange_files {
                    0 => String::new(),
                    n => format!(", without {n} that are not like that on {}", safe(&r.trunk_name)),
                };
                let files = r.named_files;
                self.line(&format!("  links of {files} files taken from the index{others}"))?;
            }
            if r.shallow {
                self.line(
                    "  shallow clone: history before its edge is unknown (`git fetch --unshallow`)",
                )?;
            }
        }
        // A URL may carry a password.
        if !cgraph_store::is_postgres(store) {
            self.line(&self.paint(DIM, &format!("index: {store}")))?;
        }
        Ok(())
    }

    pub fn hot(&self, rows: &[HotRow], q: &HotQuery, as_of: i64) -> Result<()> {
        if self.json {
            return self.print_json(&rows);
        }
        if rows.is_empty() {
            return self.line("nothing here has been touched");
        }
        let max = rows.iter().map(|r| r.score).fold(0.0, f64::max);
        let several = rows.iter().any(|r| r.repo != rows[0].repo);
        let table: Vec<Vec<(String, &str)>> = rows
            .iter()
            .map(|r| {
                let trend = match r.momentum {
                    Some(m) if m >= 1.5 => ("↑", RED),
                    Some(m) if m <= 0.67 => ("↓", CYAN),
                    _ => ("·", DIM),
                };
                let place = if several { format!("{}:{}", r.repo, r.path) } else { r.path.clone() };
                let place = if r.line > 0 && q.level == Level::Symbol {
                    format!("{place}:{}", r.line)
                } else {
                    place
                };
                let new = if r.pending { " (new)" } else { "" };
                vec![
                    self.heat_bar(r.score, max),
                    (format!("{:.2}", r.score), ""),
                    (trend.0.to_string(), trend.1),
                    (format!("{:.2}", r.ci), ""),
                    (if r.delta > 0.0 { format!("+{:.2}", r.delta) } else { "·".into() }, CYAN),
                    (r.commits.to_string(), ""),
                    (r.authors.to_string(), ""),
                    (r.dependents.to_string(), ""),
                    (r.last_touched.map_or("-".into(), |t| span((as_of - t).max(0))), ""),
                    (clip(&format!("{}{new}", safe(&r.name)), 48), BOLD),
                    (
                        if q.level == Level::Directory {
                            String::new()
                        } else {
                            clip(&safe(&place), 60)
                        },
                        DIM,
                    ),
                ]
            })
            .collect();
        self.table(
            &[
                ("heat", Left),
                ("", Right),
                ("", Left),
                ("ci", Right),
                ("+dev", Right),
                ("commits", Right),
                ("authors", Right),
                ("users", Right),
                ("age", Right),
                ("name", Left),
                ("", Left),
            ],
            &table,
        )?;
        let note = format!(
            "as of {}, half-life {}. ↑ heating up, ↓ cooling down",
            date(as_of),
            span(i64::from(q.half_life))
        );
        self.line(&self.paint(DIM, &note))
    }

    pub fn overview(&self, o: &Overview) -> Result<()> {
        if self.json {
            return self.print_json(o);
        }
        for r in &o.generated_from {
            self.line(&format!(
                "{}  trunk {} at {}",
                self.paint(BOLD, &safe(&r.name)),
                safe(&r.trunk),
                r.commit.as_deref().unwrap_or("nothing yet")
            ))?;
            self.line(&format!(
                "  {} on trunk, {} in flight, {}, {}",
                plural(r.commits_on_trunk, "commit"),
                r.commits_in_flight,
                plural(r.branches, "other branch"),
                plural(r.authors, "author")
            ))?;
        }
        let count = |m: &std::collections::BTreeMap<&str, usize>, keys: &[&str]| {
            keys.iter()
                .filter_map(|k| {
                    m.get(k).map(|n| format!("{n} {k}{}", if *n == 1 { "" } else { "s" }))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let kinds = ["file", "type", "interface", "function", "method", "external"];
        self.line(&format!("\n{}", self.paint(BOLD, "Structure")))?;
        self.line(&format!("  {}", count(&o.nodes, &kinds)))?;
        let sources: Vec<String> = o.provenance.iter().map(|(k, n)| format!("{n} {k}")).collect();
        self.line(&format!("  dependency edges by evidence: {}", sources.join(", ")))?;
        let f = &o.focus;
        self.line(&format!("\n{}", self.paint(BOLD, "Focus")))?;
        if o.generated_from.iter().all(|r| r.commits <= 1) {
            return self.line(
                "  This clone has a single commit, so nothing can be called recent.\n  \
                 `git fetch --unshallow` brings the history.",
            );
        }
        self.line(&format!(
            "  half of all activity is in {} of {} symbols; {} have gone cold",
            f.half_of_heat_in, f.symbols, f.cold
        ))?;
        self.line(&format!("  heat {:.1} on trunk, {:.1} only on branches", f.ci, f.delta))?;
        self.flow_lines(o)
    }

    fn flow_lines(&self, o: &Overview) -> Result<()> {
        let f = &o.flow;
        self.line(&format!("\n{}", self.paint(BOLD, "Flow")))?;
        self.line(&format!(
            "  {:.1} arrivals on trunk per week: {} merges, {} matched by content, {} direct",
            f.arrivals_per_week, f.merges, f.by_content, f.direct
        ))?;
        match (f.cycle_p50, f.cycle_p90) {
            (Some(a), Some(b)) => self.line(&format!(
                "  first commit to trunk: median {}, 90th percentile {} (evidence for {:.0}% of arrivals)",
                span(a),
                span(b),
                f.cycle_coverage * 100.0
            ))?,
            _ => self.line("  first commit to trunk: git shows too few branches to tell")?,
        }
        let r = &o.reverts;
        self.line(&format!(
            "  {} reverts ({:.1}% of commits), {} reapplied, {} partial",
            r.exact,
            r.rate * 100.0,
            r.reapplied,
            r.partial
        ))?;
        let b = &o.branches;
        self.line(&format!(
            "  branches: {} active, {} stale, {} landed",
            b.active, b.stale, b.landed
        ))
    }

    pub fn flow(&self, m: &Model) -> Result<()> {
        let o = m.overview(DEFAULT_HALF_LIFE);
        if self.json {
            return self.print_json(&serde_json::json!({
                "flow": o.flow, "reverts": o.reverts, "branches": o.branches,
                "timeline": m.timeline(),
            }));
        }
        self.flow_lines(&o)?;
        let t = m.timeline();
        let recent = &t.buckets[t.buckets.len().saturating_sub(60)..];
        let line = |values: Vec<u32>| {
            let max = values.iter().copied().max().unwrap_or(0).max(1);
            let level = |v: u32| if v == 0 { ' ' } else { LEVELS[(v * 7 / max) as usize] };
            values.into_iter().map(level).collect::<String>()
        };
        const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        self.line(&format!(
            "\n{} (last {}, one column per {})",
            self.paint(BOLD, "Activity"),
            span(t.step * recent.len() as i64),
            span(t.step)
        ))?;
        self.line(&format!("  trunk     {}", line(recent.iter().map(|b| b.ci).collect())))?;
        self.line(&format!("  branches  {}", line(recent.iter().map(|b| b.delta).collect())))?;
        self.line(&format!("  arrivals  {}", line(recent.iter().map(|b| b.arrivals).collect())))
    }

    pub fn detail(&self, d: &Detail) -> Result<()> {
        if self.json {
            return self.print_json(d);
        }
        let r = &d.row;
        self.line(&format!("{} {}", self.paint(DIM, r.kind), self.paint(BOLD, &safe(&r.id))))?;
        if r.line > 0 && r.kind != "file" {
            self.line(&format!("  {}:{}-{}", safe(&r.path), r.line, d.end))?;
        }
        self.line(&format!(
            "  heat {:.2} on trunk, {:.2} on branches; {} by {}{}",
            r.ci,
            r.delta,
            plural(r.commits as usize, "commit"),
            plural(r.authors as usize, "author"),
            r.last_touched.map_or(String::new(), |t| format!(", last on {}", date(t)))
        ))?;
        if !d.versions.is_empty() {
            self.line(&format!("  locked at {}", safe(&d.versions.join(", "))))?;
        }
        if !d.in_flight_on.is_empty() {
            let on = safe(&d.in_flight_on.join(", "));
            self.line(&self.paint(CYAN, &format!("  being changed on {on}")))?;
        }
        let total: u32 = d.blast_radius.iter().sum();
        if total > 0 {
            let steps: Vec<String> = d.blast_radius.iter().map(u32::to_string).collect();
            self.line(&format!("  blast radius {total} ({} by distance)", steps.join(" + ")))?;
        }
        if d.calls_may_be_missing {
            let note = "  other methods share this name: calls through a value are not linked";
            self.line(&self.paint(DIM, note))?;
        }
        for (title, links) in [("Used by", &d.used_by), ("Uses", &d.uses)] {
            if links.is_empty() {
                continue;
            }
            self.line(&format!("\n{}", self.paint(BOLD, title)))?;
            for l in links.iter().take(12) {
                let how = if l.provenance == "syntax" {
                    l.kind.to_string()
                } else {
                    format!("{}, {}", l.kind, l.provenance)
                };
                self.line(&format!("  {}  {}", safe(&l.id), self.paint(DIM, &how)))?;
            }
            if links.len() > 12 {
                self.line(&self.paint(DIM, &format!("  and {} more", links.len() - 12)))?;
            }
        }
        if !d.history.is_empty() {
            self.line(&format!("\n{}", self.paint(BOLD, "History")))?;
            for h in &d.history {
                let mark = if h.dev { self.paint(CYAN, "branch ") } else { "trunk  ".into() };
                self.line(&format!(
                    "  {}  {mark}{:<8} {}  {}",
                    h.commit.oid,
                    h.verb,
                    safe(&h.commit.subject),
                    self.paint(
                        DIM,
                        &format!("{}, {}", safe(&h.commit.author), date(h.commit.time))
                    )
                ))?;
            }
        }
        Ok(())
    }

    pub fn neighborhood(&self, n: &Neighborhood) -> Result<()> {
        if self.json {
            return self.print_json(n);
        }
        self.line(&self.paint(BOLD, &safe(&n.root)))?;
        let mut distance = 0;
        for r in n.nodes.iter().filter(|r| r.distance > 0) {
            if r.distance != distance {
                distance = r.distance;
                let what = if n.direction == "dependents" { "uses it" } else { "is used by it" };
                let title = match distance {
                    1 => format!("{what} directly"),
                    d => format!("{what} at {d} steps"),
                };
                self.line(&self.paint(DIM, &format!("  {title}")))?;
            }
            self.line(&format!("    {}  {}", safe(&r.id), self.paint(DIM, r.kind)))?;
        }
        if distance == 0 {
            self.line("  nothing found")?;
        }
        if n.omitted > 0 {
            self.line(&self.paint(DIM, &format!("  {} more left out (raise --limit)", n.omitted)))?;
        }
        Ok(())
    }

    pub fn dot(&self, n: &Neighborhood) -> Result<()> {
        let quote = |s: &str| format!("\"{}\"", safe(s).replace('\\', "\\\\").replace('"', "\\\""));
        self.line("digraph cgraph {\n  rankdir=LR;\n  node [shape=box, fontname=\"monospace\"];")?;
        for r in &n.nodes {
            let bold = if r.distance == 0 { ", style=bold" } else { "" };
            self.line(&format!("  {} [label={}{bold}];", quote(&r.id), quote(&r.name)))?;
        }
        for e in &n.edges {
            let style = if e.provenance == "inferred" { ", style=dashed" } else { "" };
            self.line(&format!(
                "  {} -> {} [label={}{style}];",
                quote(&e.from),
                quote(&e.to),
                quote(e.kind)
            ))?;
        }
        self.line("}")
    }

    pub fn mermaid(&self, n: &Neighborhood) -> Result<()> {
        let ix = |id: &str| n.nodes.iter().position(|r| r.id == id).unwrap_or(0);
        self.line("graph LR")?;
        for (i, r) in n.nodes.iter().enumerate() {
            let name =
                safe(&r.name).replace('"', "#quot;").replace('<', "#lt;").replace('>', "#gt;");
            self.line(&format!("  n{i}[\"{name}\"]"))?;
        }
        for e in &n.edges {
            let arrow = if e.provenance == "inferred" { "-.->" } else { "-->" };
            self.line(&format!("  n{} {arrow}|{}| n{}", ix(&e.from), e.kind, ix(&e.to)))?;
        }
        Ok(())
    }

    pub fn contention(&self, c: &Contention, limit: usize) -> Result<()> {
        if self.json {
            return self.print_json(c);
        }
        let active: Vec<&BranchRow> = c.branches.iter().filter(|b| b.state == "active").collect();
        if active.is_empty() {
            return self.line("no branch has work that is not on trunk");
        }
        let rows: Vec<Vec<(String, &str)>> = active
            .iter()
            .take(limit)
            .map(|b| {
                vec![
                    (clip(&safe(&b.name), 48), BOLD),
                    (b.ahead.to_string(), ""),
                    (b.symbols.to_string(), ""),
                    (b.contended.to_string(), if b.contended > 0 { RED } else { DIM }),
                    (safe(&b.last.author), DIM),
                ]
            })
            .collect();
        self.table(
            &[
                ("branch", Left),
                ("ahead", Right),
                ("symbols", Right),
                ("contended", Right),
                ("", Left),
            ],
            &rows,
        )?;
        if !c.overlaps.is_empty() {
            self.line(&format!("\n{}", self.paint(BOLD, "Changed on several branches")))?;
        }
        for o in c.overlaps.iter().take(limit) {
            self.line(&format!(
                "  {}  {}",
                safe(&o.id),
                self.paint(DIM, &safe(&o.branches.join(" | ")))
            ))?;
        }
        if !c.crossings.is_empty() {
            self.line(&format!(
                "\n{}",
                self.paint(BOLD, "Changed on one branch, used by another's changes")
            ))?;
        }
        for x in c.crossings.iter().take(limit) {
            self.line(&format!(
                "  {} {} is used by {} {}",
                safe(&x.callee),
                self.paint(DIM, &format!("({})", safe(&x.changed_on))),
                safe(&x.caller),
                self.paint(DIM, &format!("({})", safe(&x.used_on)))
            ))?;
        }
        Ok(())
    }

    pub fn reverts(&self, rows: &[RevertRow]) -> Result<()> {
        if self.json {
            return self.print_json(&rows);
        }
        if rows.is_empty() {
            return self.line("nothing on trunk has been undone");
        }
        for r in rows {
            let style = if r.kind == "revert" { RED } else { DIM };
            self.line(&format!(
                "{}  {}  {}  {}",
                date(r.by.time),
                self.paint(style, &format!("{:<7}", r.kind)),
                r.by.oid,
                safe(&r.by.subject)
            ))?;
            if let (Some(of), Some(after)) = (&r.of, r.after) {
                self.line(&self.paint(
                    DIM,
                    &format!(
                        "            undoes {} after {}: {}",
                        of.oid,
                        span(after),
                        safe(&of.subject)
                    ),
                ))?;
            }
        }
        Ok(())
    }

    pub fn coupling(&self, rows: &[CouplingRow]) -> Result<()> {
        if self.json {
            return self.print_json(&rows);
        }
        if rows.is_empty() {
            return self.line("no two files have changed together often enough to say");
        }
        let table: Vec<Vec<(String, &str)>> = rows
            .iter()
            .map(|r| {
                vec![
                    (format!("{}%", r.percent), BOLD),
                    (r.together.to_string(), ""),
                    if r.linked { ("linked".into(), DIM) } else { ("hidden".into(), RED) },
                    (clip(&safe(&r.a), 60), ""),
                    (clip(&safe(&r.b), 60), ""),
                ]
            })
            .collect();
        self.table(
            &[("together", Right), ("commits", Right), ("", Left), ("", Left), ("", Left)],
            &table,
        )
    }

    pub fn checks(&self, checks: &[Check]) -> Result<()> {
        if self.json {
            let rows: Vec<_> = checks
                .iter()
                .map(|c| {
                    serde_json::json!({ "name": c.name, "passed": c.passed(), "detail": c.detail,
                        "problems": c.problems })
                })
                .collect();
            return self.print_json(&rows);
        }
        for c in checks {
            let mark = if c.passed() { self.paint(GREEN, "ok  ") } else { self.paint(RED, "FAIL") };
            let detail = if c.passed() { self.paint(DIM, &c.detail) } else { String::new() };
            self.line(&format!("{mark}  {}  {detail}", c.name))?;
            for p in c.problems.iter().take(10) {
                self.line(&format!("      {}", safe(p)))?;
            }
            if c.problems.len() > 10 {
                self.line(&format!("      and {} more", c.problems.len() - 10))?;
            }
        }
        Ok(())
    }
}

/// The brief as text.
fn brief(b: &Brief, paint: impl Fn(&str, &str) -> String) -> String {
    let mut out: Vec<String> = Vec::new();
    let title = |text: &str| paint(BOLD, text);
    let dim = |text: &str| paint(DIM, text);
    let several = b.repositories > 1;
    // In one repository its name is noise.
    let place = |id: &str| {
        let bare = id.split_once(':').filter(|(_, path)| !several && !path.is_empty());
        safe(bare.map_or(id, |(_, path)| path))
    };
    let quote = |about: &Option<(String, String)>, indent: &str| {
        about
            .as_ref()
            .map(|(said, at)| format!("{indent}{} {}", safe(said), dim(&format!("({})", safe(at)))))
    };
    let read = |r: &Reading| format!("     {}  {}", place(&r.id), dim(&r.why));

    let languages: Vec<&str> = b.languages.iter().take(4).map(|(l, _)| l.as_str()).collect();
    let across = if several {
        format!(" in {}", plural(b.repositories, "repository"))
    } else {
        String::new()
    };
    out.push(format!(
        "{}{across}, {} lines of code, mostly {}. As of {}.",
        title(&plural(b.systems, "system")),
        thousands(b.lines),
        languages.join(", "),
        date(b.as_of)
    ));
    out.extend(quote(&b.about, ""));

    out.push(String::new());
    out.push(title("Read in this order"));
    let mut n = 0;
    let mut number = || {
        n += 1;
        format!("{n:>2}.")
    };
    if !b.documents.is_empty() {
        out.push(format!("{} The documents about the whole", number()));
        out.extend(b.documents.iter().map(read));
    }
    for s in &b.steps {
        let lines = dim(&format!("{} lines", thousands(s.lines)));
        out.push(format!("{} {}  {lines}  {}", number(), title(&safe(&s.name)), s.why.join("; ")));
        out.extend(quote(&s.about, "     "));
        out.extend(s.read.iter().map(read));
        if !s.ask.is_empty() {
            out.push(dim(&format!("     ask {}", safe(&s.ask.join(" or ")))));
        }
    }

    let mut section = |name: &str, note: &str, rows: Vec<String>| {
        if !rows.is_empty() {
            out.push(String::new());
            out.push(format!("{}  {}", title(name), dim(note)));
            out.extend(rows.into_iter().map(|r| format!("  {r}")));
        }
    };
    let careful = b.careful.iter().map(|c| {
        let mut why = vec![format!("{} in 180 days", plural(c.commits, "commit"))];
        if c.fixes > 0 {
            why.push(format!(
                "{} of them {}",
                c.fixes,
                if c.fixes == 1 { "a fix" } else { "fixes" }
            ));
        }
        why.push(if c.people == 1 {
            "by 1 person".into()
        } else {
            format!("by {} people", c.people)
        });
        if c.users > 1 {
            why.push(format!("{} files import it", c.users));
        }
        format!("{}  {}", place(&c.id), dim(&why.join(", ")))
    });
    section(
        "Likely to need fixes next",
        "most changed lately, recent changes counting more",
        careful.collect(),
    );
    let orphans = b.orphans.iter().map(|o| {
        let why = format!(
            "{} files elsewhere import it, last change {}, by {}",
            o.users,
            date(o.last),
            safe(&o.authors.join(", "))
        );
        format!("{}/  {}", place(&o.id), dim(&why))
    });
    section(
        "Relied on, and hardly known any more",
        "nearly all commits by people who changed nothing in 180 days",
        orphans.collect(),
    );
    let entangled = b.entangled.iter().map(|e| {
        let why = format!("{} commits, {}% of the rarer one's", e.commits, e.percent);
        format!("{} and {}  {}", place(&e.a), place(&e.b), dim(&why))
    });
    section("Change together", "with nothing found that links them", entangled.collect());
    let outdated = b.outdated.iter().map(|o| {
        let mut why = Vec::new();
        if !o.gone.is_empty() {
            let list: Vec<String> =
                o.gone.iter().take(3).map(|(p, l)| format!("{} (line {l})", safe(p))).collect();
            let more = o.gone.len().saturating_sub(3);
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            why.push(format!("mentions {}{more}, gone since", list.join(", ")));
        }
        if o.behind > 0 {
            let since = o.changed.map(date).unwrap_or_default();
            why.push(format!(
                "{} to its code since it last changed, {since}",
                plural(o.behind, "commit")
            ));
        }
        format!("{}  {}", place(&o.id), dim(&why.join("; ")))
    });
    section("Documents likely to mislead", "", outdated.collect());
    section("Not known", "", b.gaps.iter().map(|g| safe(g)).collect());
    out.join("\n") + "\n"
}

/// 1.2k, 340k, 5.7M.
fn thousands(n: usize) -> String {
    let text = match n {
        0..1_000 => return n.to_string(),
        1_000..10_000 => format!("{:.1}k", n as f64 / 1e3),
        10_000..1_000_000 => format!("{}k", n / 1_000),
        _ => format!("{:.1}M", n as f64 / 1e6),
    };
    text.replace(".0", "")
}

fn verb(kind: LinkKind) -> &'static str {
    match kind {
        LinkKind::Imports => "imports",
        LinkKind::Calls => "calls",
        LinkKind::Reaches => "reaches",
        LinkKind::Together => "changes with",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_escapes_are_defused() {
        assert_eq!(safe("a\x1b[2Jb\nc"), "a\u{fffd}[2Jb\u{fffd}c");
        assert_eq!(safe_lines("a\x1b[2J\nb\r"), "a\u{fffd}[2J\nb\u{fffd}");
    }

    #[test]
    fn clipping_counts_characters() {
        assert_eq!(clip("héllo", 5), "héllo");
        assert_eq!(clip("héllo", 3), "…lo");
    }
}
