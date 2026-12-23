import { api } from "./api.js";
import { ago, area, columns, count, day, h, legend, moment } from "./charts.js";
import { GraphView, heatColor, ramp } from "./graph.js";

const $ = (id) => document.getElementById(id);
const CI = "var(--ci)", DEV = "var(--dev)";
const LENSES = [
  ["dev", "All branches", "Activity on every branch"],
  ["ci", "Trunk", "Only what has reached trunk"],
  ["delta", "Unlanded", "Only what has not reached trunk"],
];
const HALF_LIVES = [[2, "2 days"], [7, "1 week"], [14, "2 weeks"], [30, "1 month"], [90, "3 months"], [365, "1 year"]];

// Goes up with everything that replaces the panel or the page, so that a late answer can tell
// that nobody is waiting for it any more.
let viewSeq = 0;
const state = { lens: "dev", halfLife: 14, map: null, timeline: null, overview: null, view: null, playing: false };

const names = (id) => {
  const [place, symbol] = splitId(id);
  return symbol ?? place.split("/").pop() ?? id;
};
function splitId(id) {
  const at = id.indexOf("::");
  return at < 0 ? [id, null] : [id.slice(0, at), id.slice(at + 2)];
}
const linkTo = (id) => `#/map/${encodeURIComponent(id)}`;
const node = (id, text) => h("a", { class: "id", href: linkTo(id), title: id }, text ?? names(id));
const failure = (e) => h("p", { class: "empty" }, e.message);

// ---- start ----

async function start() {
  try {
    [state.overview, state.map, state.timeline] = await Promise.all([api.overview(state.halfLife), api.map(), api.timeline()]);
  } catch (e) {
    $("page").hidden = false;
    $("map").hidden = true;
    $("page").replaceChildren(h("h1", {}, "Nothing to show"), failure(e));
    return;
  }
  header();
  try {
    state.view = new GraphView($("gl"), $("labels"), {
      onSelect: (id) => { location.hash = id ? linkTo(id) : "#/map"; },
      onHover: tooltip,
    });
    window.cgraph = state.view; // For the console, and for tests.
    state.view.inset = insets();
    state.view.setMap(state.map);
    controls();
    timeStrip();
  } catch (e) {
    $("map").replaceChildren(h("div", { class: "unavailable" }, h("p", {}, `${e.message}. The other views work without it.`)));
  }
  search();
  grip();
  addEventListener("hashchange", route);
  addEventListener("resize", () => { if (state.view) state.view.inset = insets(); });
  addEventListener("keydown", keys);
  route();
  api.follow(refresh, (up) => {
    $("live").className = up ? "on" : "off";
    $("live").textContent = up ? "live" : "reconnecting";
  });
  if (api.isStatic) $("live").textContent = `snapshot of ${day(state.map.latest)}`;
}

const insets = () => (innerWidth > 900 ? { left: 0, right: 0, top: 62, bottom: 100 } : { left: 0, right: 0, top: 88, bottom: 84 });

function header() {
  const repos = state.overview.generated_from;
  const one = repos[0];
  $("where").textContent = repos.length === 1 ? `${one.name} · ${one.trunk}` : `${repos.length} repositories`;
  $("where").title = repos.map((r) => `${r.name}: ${r.trunk} at ${r.commit ?? "no commits"}`).join("\n");
  document.title = `${repos.length === 1 ? one.name : `${repos.length} repositories`} · cgraph`;
}

/** Something was committed. Bring every view up to date and show where it landed. */
async function refresh(tick) {
  const [overview, map, timeline] = await Promise.all([api.overview(state.halfLife), api.map(), api.timeline()]);
  const wasNow = state.view && state.view.time >= state.map.latest;
  Object.assign(state, { overview, map, timeline });
  header();
  if (state.view) {
    if (wasNow) state.view.time = map.latest;
    state.view.setMap(map);
    timeStrip();
    state.view.pulse(tick.pulse);
  }
  if (overview.half_life_days !== state.halfLife) recount(); // Changed while this was loading.
  route();
}

// ---- routing ----

function route() {
  viewSeq++;
  const [, name = "map", ...rest] = location.hash.split("/");
  const id = rest.length ? decodeURIComponent(rest.join("/")) : null;
  document.querySelectorAll("nav a").forEach((a) => {
    if (a.getAttribute("href") === `#/${name}`) a.setAttribute("aria-current", "page"); else a.removeAttribute("aria-current");
  });
  const pages = { hot: hotPage, branches: branchesPage, flow: flowPage };
  const page = pages[name];
  $("map").hidden = !!page;
  $("panel").hidden = $("grip").hidden = !!page;
  $("page").hidden = !page;
  if (state.view) state.view.paused = !!page;
  if (page) {
    page();
  } else {
    state.view?.select(id);
    if (id) detailPanel(id); else hottestPanel();
  }
}

// ---- map furniture ----

function controls() {
  const lens = h("div", { class: "segmented", role: "group", "aria-label": "Which activity" }, LENSES.map(([key, text, title]) =>
    h("button", { type: "button", title, "aria-pressed": String(state.lens === key), onclick: () => {
      state.lens = key; state.view.setLens(key); controls(); hottestIfOpen();
    } }, text)));
  const life = h("label", { title: "Time for a change to lose half its heat" }, "Half-life ",
    h("select", { onchange: (e) => { state.halfLife = Number(e.target.value); state.view.setHalfLife(state.halfLife); recount(); } },
      HALF_LIVES.map(([days, text]) => h("option", { value: days, selected: days === state.halfLife }, text))));
  const toggle = (key, text) => h("label", {},
    h("input", { type: "checkbox", checked: state.view.show[key], onchange: (e) => { state.view.setShow(key, e.target.checked); hottestIfOpen(); } }), text);
  const onlyHot = h("label", { title: "Hide everything except hot code and what it directly uses" },
    h("input", { type: "checkbox", id: "only-hot", checked: state.view.onlyHot, onchange: (e) => { state.view.setOnlyHot(e.target.checked); hottestIfOpen(); } }), "Only hot");
  // An export holds answers for one half-life only.
  $("controls").replaceChildren(lens, api.isStatic ? "" : life, onlyHot, toggle("external", "Packages"), toggle("other", "Other files"),
    h("button", { type: "button", class: "plain", onclick: () => state.view.fit() }, "Fit"));

  const swatches = [0, 0.2, 0.4, 0.6, 0.8, 0.95].map((v) => h("i", { style: { background: ramp(v) } }));
  $("legend").replaceChildren(
    h("span", { class: "ramp" }, "cold", swatches, "hot"),
    h("span", {}, h("i", { class: "ring" }), "unlanded work"),
    h("span", {}, h("i", { class: "ring hollow" }), "new on a branch"),
    state.map.omitted ? h("span", { class: "dim" }, `${count(state.map.omitted)} more symbols counted in their files`) : "");
}

function timeStrip() {
  const { buckets, step } = state.timeline;
  if (buckets.length < 2) { $("time").replaceChildren(); return; }
  const first = buckets[0].start, last = state.map.latest;
  const max = Math.max(...buckets.map((b) => b.ci + b.delta), 1);
  // Square root, so that one big import does not flatten every ordinary week.
  const tall = (v) => Math.sqrt(v / max) * 34;
  const w = 1000 / buckets.length;
  const bars = buckets.map((b, i) => {
    const all = tall(b.ci + b.delta), ci = b.ci ? all * (b.ci / (b.ci + b.delta)) : 0;
    return [
      ci ? h("rect", { x: i * w, y: 36 - ci, width: Math.max(w - (w > 4 ? 1 : 0), 0.7), height: ci, fill: CI }) : null,
      b.delta ? h("rect", { x: i * w, y: 36 - all, width: Math.max(w - (w > 4 ? 1 : 0), 0.7), height: all - ci, fill: DEV }) : null,
    ];
  });
  const shade = h("rect", { y: 0, height: 36, fill: "var(--ground)", opacity: 0.68 });
  const strip = h("svg", { viewBox: "0 0 1000 36", preserveAspectRatio: "none", "aria-hidden": "true" }, bars, shade);
  const label = h("output", {});
  const range = h("input", { type: "range", min: first, max: last, step: Math.max(1, Math.floor((last - first) / 2000)), value: state.view.time, "aria-label": "Point in time", oninput: () => { stop(); go(Number(range.value)); } });
  const play = h("button", { type: "button", class: "play", onclick: () => (state.playing ? stop() : run()) });
  const paint = () => {
    const t = state.view.time, x = ((t - first) / (last - first)) * 1000;
    shade.setAttribute("x", x); shade.setAttribute("width", Math.max(0, 1000 - x));
    label.textContent = t >= last ? `${step < 86400 ? moment(last) : day(last)} (latest)` : step < 86400 ? moment(t) : day(t);
    play.textContent = state.playing ? "Pause" : "Replay";
    play.setAttribute("aria-label", state.playing ? "Pause" : "Replay history");
  };
  const go = (t) => { state.view.setTime(t >= last - Number(range.step) ? last : t); range.value = t; paint(); hottestIfOpen(); };
  const stop = () => { state.playing = false; paint(); };
  function run() {
    state.playing = true;
    let t = state.view.time >= last ? first : state.view.time, then = performance.now();
    const pace = (last - first) / 24; // The whole history in 24 seconds.
    const step = (now) => {
      if (!state.playing || !range.isConnected) return;
      t += ((now - then) / 1000) * pace;
      then = now;
      go(Math.min(t, last));
      if (t >= last) stop(); else requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }
  state.togglePlay = () => (state.playing ? stop() : run());
  state.playing = false;
  $("time").replaceChildren(play, h("div", { class: "track" }, strip, range), label);
  paint();
}

function tooltip(i, [x, y]) {
  const tip = $("tip"), v = state.view;
  if (i < 0) { tip.hidden = true; return; }
  const n = state.map.nodes[i], heat = v.kind[i] === 1 ? v.cellHeat[i] : v.ci[i] + v.delta[i];
  tip.replaceChildren(
    h("b", {}, n.name), h("div", { class: "dim" }, `${n.kind}${n.pending ? ", only on a branch" : ""} · ${splitId(n.id)[0]}`),
    h("div", {}, `heat ${heat.toFixed(2)}`, v.delta[i] > 0.005 ? ` (${v.delta[i].toFixed(2)} unlanded)` : "", ` · ${count(n.dependents)} direct ${n.dependents === 1 ? "user" : "users"}`));
  tip.hidden = false;
  const box = $("map").getBoundingClientRect();
  tip.style.left = `${Math.min(x + 16, box.width - tip.offsetWidth - 8)}px`;
  tip.style.top = `${Math.min(y + 16, box.height - tip.offsetHeight - 8)}px`;
}

// ---- side panel ----

let panelPending = false;
function hottestIfOpen() {
  if (panelPending || location.hash.split("/")[2]) return;
  panelPending = true;
  setTimeout(() => { panelPending = false; if (!location.hash.split("/")[2]) hottestPanel(); }, 120);
}

function hottestPanel() {
  const { focus } = state.overview;
  const rows = state.view ? state.view.hottest(40) : [];
  const max = rows[0]?.heat ?? 1;
  const past = state.view && state.view.time < state.map.latest;
  const only = state.view?.kept;
  $("panel").replaceChildren(
    h("h2", {}, past ? `Hottest on ${day(state.view.time)}` : "Hottest now"),
    past || state.overview.half_life_days !== state.halfLife ? "" : h("p", { class: "dim" }, `Half of all recent activity is in ${count(focus.half_of_heat_in)} of ${count(focus.symbols)} symbols. ${count(focus.cold)} have gone cold.`),
    only?.hot?.size ? h("p", { class: "dim", id: "focus" }, `Showing only the ${count(only.hot.size)} that hold half of the heat here, and ${count(only.used.size)} more that they use directly.`) : "",
    rows.length ? h("ol", { class: "rank" }, rows.map((r) => h("li", {},
      h("a", { href: linkTo(r.node.id), title: r.node.id },
        h("span", { class: "name" }, r.node.name),
        h("span", { class: "value" }, r.heat.toFixed(2)),
        h("span", { class: "bar" },
          r.ci > 0.004 ? h("i", { style: { width: `${(r.ci / max) * 100}%`, background: CI } }) : null,
          r.delta > 0.004 ? h("i", { style: { width: `${(r.delta / max) * 100}%`, background: DEV } }) : null),
        h("span", { class: "path" }, splitId(r.node.id)[0].split(":").slice(1).join(":")))))) : h("p", { class: "empty" }, "Everything was cold. A longer half-life remembers further back."),
    rows.length ? legend([{ name: "trunk", color: CI }, { name: "unlanded", color: DEV }]) : "");
}

/** Numbers that the server works out depend on the half-life too. */
async function recount() {
  const id = selectedId();
  if (id) detailPanel(id); else hottestPanel();
  if (api.isStatic) return;
  const halfLife = state.halfLife, before = state.overview, overview = await api.overview(halfLife);
  if (halfLife !== state.halfLife || before !== state.overview) return; // Something newer is there.
  state.overview = overview;
  hottestIfOpen();
}

const selectedId = () => { const at = location.hash.split("/").slice(2).join("/"); return at ? decodeURIComponent(at) : null; };

async function detailPanel(id) {
  const seq = ++viewSeq, panel = $("panel");
  let d;
  try { d = await api.detail(id, state.halfLife); } catch (e) {
    if (seq === viewSeq) panel.replaceChildren(h("a", { class: "back", href: "#/map" }, "Back"), h("h2", {}, names(id)), failure(e));
    return;
  }
  if (seq !== viewSeq) return;
  const [place, symbol] = splitId(d.id);
  const parts = place.split(":").slice(1).join(":").split("/");
  const crumbs = parts.map((p, i) => [i ? "/" : "", i === parts.length - 1 && !symbol ? p : node(`${d.repo}:${parts.slice(0, i + 1).join("/")}`, p)]);
  const blast = d.blast_radius.reduce((a, b) => a + b, 0);
  const links = (title, list) => list.length ? section(`${title} (${count(list.length)})`,
    h("ul", { class: "links" }, more(list, 10, (l) => h("li", {}, node(l.id, l.name), h("span", { class: "dim" }, ` ${l.kind.replace("_", " ")}${l.provenance === "inferred" ? ", by name only" : ""}`))))) : null;
  const onMap = state.view?.index.has(d.id);
  const away = onMap ? [...d.used_by, ...d.uses].filter((l) => !state.view.index.has(l.id)).length : 0;
  const isolate = onMap && h("button", { type: "button", id: "isolate", title: "Show only this, what uses it and what it uses", "aria-pressed": String(state.view.isolated), onclick: () => {
    state.view.setIsolated(!state.view.isolated);
    isolate.setAttribute("aria-pressed", String(state.view.isolated));
  } }, "Focus");
  panel.replaceChildren(...[
    h("div", { class: "top" }, h("a", { class: "back", href: "#/map" }, "Back"), isolate || ""),
    h("h2", { class: "mono" }, symbol ?? (parts.at(-1) || d.repo)),
    h("p", { class: "dim crumbs" }, `${d.kind} in `, crumbs, d.line && symbol ? `:${d.line}` : ""),
    h("dl", { class: "facts" },
      fact("Trunk heat", d.ci.toFixed(2)), fact("Unlanded", d.delta.toFixed(2)),
      fact("Commits", count(d.commits)), fact("Authors", count(d.authors)),
      fact("Last change", d.last_touched ? day(d.last_touched) : "never"), fact("Trend", trend(d.momentum))),
    state.view && !onMap ? h("p", { class: "dim" }, "Too quiet to have its own dot on a map this large. Its heat is on the file.") : null,
    away ? h("p", { class: "dim" }, `The map leaves out ${count(away)} of the ${count(d.used_by.length + d.uses.length)} listed here.`) : null,
    d.versions.length ? h("p", {}, `Locked at ${d.versions.join(", ")}`) : null,
    d.in_flight_on.length ? h("p", { class: "note" }, `Being changed on ${d.in_flight_on.join(", ")}`) : null,
    blast ? section("Blast radius", h("p", {}, `A change here could reach ${count(blast)} ${blast === 1 ? "place" : "places"}.`), steps(d.blast_radius)) : null,
    d.children.length ? section(`Contains (${count(d.children.length)})`, h("ul", { class: "links" }, more(d.children, 12, (c) =>
      h("li", {}, h("i", { class: "dot", style: { background: heatColor(c.dev) } }), node(c.id, c.name), h("span", { class: "dim" }, ` ${c.dev > 0.005 ? c.dev.toFixed(2) : "cold"}`))))) : null,
    d.calls_may_be_missing ? h("p", { class: "dim" }, "Other methods share this name, so calls to it through a value are not linked.") : null,
    links("Used by", d.used_by), links("Uses", d.uses),
    d.people.length ? section("People", h("ul", { class: "links" }, more(d.people, 5, (a) => h("li", {}, a.name, h("span", { class: "dim" }, ` ${count(a.commits)} ${a.commits === 1 ? "commit" : "commits"}`))))) : null,
    d.history.length ? section("History", h("ul", { class: "history" }, more(d.history, 12, (c) =>
      h("li", { class: c.dev ? "dev" : "" }, h("span", { class: "subject" }, c.subject || "(no message)"), h("span", { class: "dim" }, `${day(c.time)} · ${c.author} · ${c.oid.slice(0, 8)}${c.dev ? " · unlanded" : ""}`))))) : null,
    !api.isStatic && d.language ? sourceSection(d) : null,
  ].filter(Boolean));
  panel.scrollTop = 0;
}

const section = (title, ...body) => h("section", {}, h("h3", {}, title), body);
const fact = (name, value) => h("div", {}, h("dt", {}, name), h("dd", {}, value));
const trend = (m) => (m == null ? "none" : m >= 1.5 ? "heating up" : m <= 0.67 ? "cooling down" : "steady");

function steps(list) {
  const max = Math.max(...list);
  return h("ol", { class: "steps" }, list.map((n, i) => h("li", {},
    h("span", {}, i === 0 ? "directly" : `${i + 1} steps`), h("span", { class: "bar" }, h("i", { style: { width: `${(n / max) * 100}%`, background: CI } })), h("span", {}, count(n)))));
}

function more(list, few, draw) {
  const shown = list.slice(0, few).map(draw);
  if (list.length <= few) return shown;
  const button = h("button", { type: "button", class: "plain", onclick: () => row.replaceWith(...list.slice(few).map(draw)) }, `Show ${count(list.length - few)} more`);
  const row = h("li", {}, button);
  return [...shown, row];
}

/** The text of every line, with what the server knows about its parts. */
function colored({ text, runs }) {
  const lines = [[]];
  let at = 0;
  for (const [length, kind] of runs.length ? runs : [[text.length, "plain"]]) {
    text.slice(at, at + length).split("\n").forEach((part, i) => {
      if (i) lines.push([]);
      if (part) lines.at(-1).push(kind === "plain" ? part : h("span", { class: kind }, part));
    });
    at += length;
  }
  return lines;
}

function sourceSection(d) {
  const body = h("div", {});
  const open = async () => {
    try {
      const s = await api.source(d.id, state.halfLife);
      const lines = s.text.split("\n");
      const whole = !splitId(d.id)[1];
      const from = whole ? 1 : d.line, to = whole ? Math.min(lines.length, 1500) : d.end;
      const heat = new Array(lines.length + 2).fill(null);
      for (const [a, b, v] of s.spans) for (let i = a; i <= b; i++) heat[i] = v;
      const code = colored(s);
      body.replaceChildren(h("pre", { class: "source" }, lines.slice(from - 1, to).map((text, i) => {
        const v = heat[from + i];
        return h("div", {}, h("i", { style: v == null ? {} : { background: heatColor(v) } }), h("span", { class: "no" }, String(from + i)), h("code", {}, text ? code[from + i - 1] : " "));
      })));
    } catch (e) { body.replaceChildren(failure(e)); }
  };
  body.append(h("button", { type: "button", onclick: open }, "Show source"));
  return section("Source", body);
}

// ---- pages ----

const page = (...content) => $("page").replaceChildren(...content.flat().filter(Boolean));

const hot = { lens: "dev", level: "symbol", q: "" };
async function hotPage() {
  const body = h("div", {});
  const choose = (key, options) => h("div", { class: "segmented", role: "group" }, options.map(([value, text, title]) =>
    h("button", { type: "button", title, "aria-pressed": String(hot[key] === value), onclick: () => { hot[key] = value; hotPage(); } }, text)));
  let wait;
  const filter = h("input", { type: "search", placeholder: "Filter by path or name", "aria-label": "Filter by path or name", value: hot.q, oninput: () => {
    hot.q = filter.value;
    viewSeq++;
    clearTimeout(wait);
    wait = setTimeout(() => { if (filter.isConnected) load(); }, 150);
  } });
  page(h("h1", {}, "Hot"), h("p", { class: "lead" }, `Code ranked by recent structural change. Formatting, comments and pure moves do not count, and neither do generated or vendored files. A change loses half its heat every ${api.isStatic ? state.overview.half_life_days : state.halfLife} days.`),
    h("div", { class: "filters" },
      choose("lens", [...LENSES, ["risk", "Risk", "Activity weighted by how much depends on it"]]),
      choose("level", [["symbol", "Symbols"], ["file", "Files"], ["dir", "Directories"]]), filter), body);
  async function load() {
    const seq = ++viewSeq;
    let rows;
    try { rows = await api.hot({ lens: hot.lens, level: hot.level, q: hot.q, limit: 100, half_life_days: state.halfLife }); } catch (e) {
      if (seq === viewSeq) body.replaceChildren(failure(e));
      return;
    }
    if (seq !== viewSeq) return;
    if (!rows.length) { body.replaceChildren(h("p", { class: "empty" }, hot.lens === "delta" ? "Every branch has landed." : "Nothing matches.")); return; }
    const max = rows[0].score;
    body.replaceChildren(h("div", { class: "scroll" }, h("table", {},
      h("thead", {}, h("tr", {}, ["Name", "Heat", "Trunk", "Unlanded", "Trend", "Commits", "Authors", "Users", "Last change"].map((t, i) => h("th", { scope: "col", class: i > 1 ? "num" : "" }, t)))),
      h("tbody", {}, rows.map((r) => h("tr", {},
        h("th", { scope: "row" }, node(r.id, r.name), r.pending ? h("span", { class: "tag" }, "new") : null, hot.level === "dir" ? null : h("div", { class: "path" }, r.path + (hot.level === "symbol" && r.line ? `:${r.line}` : ""))),
        h("td", { class: "heat" }, h("span", { class: "bar" }, h("i", { style: { width: `${(r.score / max) * 100}%`, background: heatColor(r.dev) } })), r.score.toFixed(2)),
        h("td", { class: "num" }, r.ci.toFixed(2)), h("td", { class: "num" }, r.delta > 0 ? r.delta.toFixed(2) : "0"),
        h("td", { class: "num" }, trend(r.momentum)), h("td", { class: "num" }, count(r.commits)), h("td", { class: "num" }, count(r.authors)), h("td", { class: "num" }, count(r.dependents)),
        h("td", { class: "num" }, r.last_touched ? day(r.last_touched) : "")))))));
  }
  load();
}

async function branchesPage() {
  const seq = ++viewSeq;
  page(h("h1", {}, "Branches"));
  let c;
  try { c = await api.contention(); } catch (e) {
    if (seq === viewSeq) page(h("h1", {}, "Branches"), failure(e));
    return;
  }
  if (seq !== viewSeq) return;
  const active = c.branches.filter((b) => b.state === "active"), rest = c.branches.length - active.length;
  const stale = c.branches.filter((b) => b.state === "stale").length;
  page(h("h1", {}, "Branches"),
    h("p", { class: "lead" }, "Work that has not reached trunk, and where it collides. Squashed and rebased branches are recognised by content and count as landed."),
    active.length ? h("div", { class: "scroll" }, h("table", {},
      h("thead", {}, h("tr", {}, ["Branch", "Commits ahead", "Symbols changed", "Also changed elsewhere", "Last commit"].map((t, i) => h("th", { scope: "col", class: i && i < 4 ? "num" : "" }, t)))),
      h("tbody", {}, active.map((b) => h("tr", {}, h("th", { scope: "row", class: "mono" }, b.name), h("td", { class: "num" }, count(b.ahead)), h("td", { class: "num" }, count(b.symbols)),
        h("td", { class: "num" }, b.contended ? h("strong", { class: "warn" }, count(b.contended)) : "0"),
        h("td", {}, b.last.subject, h("div", { class: "path" }, `${b.last.author} · ${day(b.last.time)}`))))))) : h("p", { class: "empty" }, "No active branch has unlanded work."),
    rest ? h("p", { class: "dim" }, `Not listed: ${count(rest - stale)} landed, and ${count(stale)} with no commit in the 90 days before the latest one.`) : null,
    c.overlaps.length ? section("Changed on several branches", h("ul", { class: "cards" }, more(c.overlaps, 20, (o) =>
      h("li", {}, node(o.id, o.name), h("div", { class: "path" }, o.path), h("div", { class: "tags" }, o.branches.map((b) => h("span", { class: "tag" }, b))))))) : null,
    c.crossings.length ? section("Changed on one branch, relied on by another", h("ul", { class: "cards" }, more(c.crossings, 20, (x) =>
      h("li", {}, h("div", {}, node(x.callee), " ", h("span", { class: "tag" }, x.changed_on)), h("div", { class: "dim" }, "is used by"), h("div", {}, node(x.caller), " ", h("span", { class: "tag" }, x.used_on)))))) : null);
}

async function flowPage() {
  const seq = ++viewSeq;
  page(h("h1", {}, "Flow"));
  let reverts, coupling;
  try { [reverts, coupling] = await Promise.all([api.reverts(), api.coupling()]); } catch (e) {
    if (seq === viewSeq) page(h("h1", {}, "Flow"), failure(e));
    return;
  }
  if (seq !== viewSeq) return;
  const { flow, reverts: undone, branches } = state.overview, { buckets, step } = state.timeline;
  const span = (s) => (s == null ? "unknown" : s < 3600 ? `${Math.round(s / 60)} min` : s < 172800 ? `${(s / 3600).toFixed(1)} h` : `${(s / 86400).toFixed(1)} d`);
  const tile = (value, name, note) => h("div", { class: "tile" }, h("b", {}, value), h("span", {}, name), h("small", {}, note));
  const activity = [{ key: "ci", name: "on trunk", color: CI }, { key: "delta", name: "unlanded", color: DEV }];
  const file = (id) => node(id, splitId(id)[0].split(":").slice(1).join(":"));
  page(h("h1", {}, "Flow"),
    h("p", { class: "lead" }, "How work reaches trunk, from the commit graph and content alone."),
    h("div", { class: "tiles" },
      tile(flow.arrivals_per_week.toFixed(1), "arrivals on trunk per week", `${count(flow.merges)} merges, ${count(flow.by_content)} squashed or rebased, ${count(flow.direct)} direct`),
      tile(span(flow.cycle_p50), "median, first commit to trunk", flow.cycle_p50 == null ? "git holds no evidence of branches" : `90th percentile ${span(flow.cycle_p90)}; evidence for ${Math.round(flow.cycle_coverage * 100)}% of arrivals`),
      tile(`${(undone.rate * 100).toFixed(1)}%`, "of trunk commits reverted", `${count(undone.exact)} exact, ${count(undone.partial)} partial, ${count(undone.reapplied)} reapplied`),
      tile(count(branches.active), "active branches", `${count(branches.stale)} stale, ${count(branches.landed)} landed`)),
    buckets.length > 1 ? [
      section("Symbols changed", legend(activity), columns(buckets, step, activity, { label: "Symbols changed over time, on trunk and unlanded" })),
      section("Symbols alive on trunk", area(buckets, step, [{ key: "symbols", name: "symbols", color: CI }], { label: "Number of symbols on trunk over time" })),
      section("Arrivals on trunk", columns(buckets, step, [{ key: "arrivals", name: "arrivals", color: CI }], { height: 110, label: "Arrivals on trunk over time" })),
    ] : null,
    section("Undone work", reverts.length ? h("ul", { class: "history wide" }, more(reverts, 12, (r) => h("li", {}, h("span", { class: "tag" }, r.kind), " ", h("span", { class: "subject" }, r.by.subject),
      h("span", { class: "dim" }, `${day(r.by.time)} · ${r.by.author} · ${r.by.oid.slice(0, 8)}`), r.of ? h("span", { class: "dim" }, `undoes “${r.of.subject}” after ${ago(r.after)}`) : h("span", { class: "path" }, `restores ${r.symbols.slice(0, 4).map(names).join(", ")}${r.symbols.length > 4 ? ` and ${count(r.symbols.length - 4)} more` : ""}`)))) : h("p", { class: "empty" }, "Nothing on trunk has been undone.")),
    section("Files that change together", coupling.length ? [
      h("p", { class: "dim" }, "“Hidden” means no import or call connects them, so the link lives only in people’s heads."),
      h("div", { class: "scroll" }, h("table", {}, h("thead", {}, h("tr", {}, ["Together", "Commits", "", "File", "File"].map((t, i) => h("th", { scope: "col", class: i < 2 ? "num" : "" }, t)))),
        h("tbody", {}, coupling.slice(0, 30).map((c) => h("tr", {}, h("td", { class: "num" }, `${c.percent}%`), h("td", { class: "num" }, count(c.together)), h("td", {}, h("span", { class: c.linked ? "tag" : "tag warn" }, c.linked ? "linked" : "hidden")), h("td", {}, file(c.a)), h("td", {}, file(c.b)))))))]
      : h("p", { class: "empty" }, "No two files have changed together three times yet.")));
}

// ---- width of the panel ----

function grip() {
  const el = $("grip"), usual = 360;
  let width = usual;
  try { width = Number(localStorage.getItem("cgraph.panel")) || usual; } catch { /* Storage can be turned off. */ }
  const most = () => Math.max(usual, innerWidth - 420); // Leave some of the map.
  const show = () => {
    const now = Math.round(Math.min(most(), Math.max(280, width)));
    document.documentElement.style.setProperty("--panel", `${now}px`);
    el.setAttribute("aria-valuemin", 280); el.setAttribute("aria-valuemax", most()); el.setAttribute("aria-valuenow", now);
    return now;
  };
  const set = (to) => {
    width = to;
    width = show();
    try { localStorage.setItem("cgraph.panel", width); } catch { /* It is only remembered until the page closes. */ }
  };
  el.addEventListener("pointerdown", (e) => { el.setPointerCapture(e.pointerId); e.preventDefault(); });
  el.addEventListener("pointermove", (e) => { if (el.hasPointerCapture(e.pointerId)) set(innerWidth - e.clientX); });
  el.addEventListener("dblclick", () => set(usual));
  el.addEventListener("keydown", (e) => {
    const step = { ArrowLeft: 40, ArrowRight: -40 }[e.key];
    if (step) { set(width + step); e.preventDefault(); }
  });
  addEventListener("resize", show);
  show();
}

// ---- search and keys ----

function search() {
  const input = $("search"), list = $("found");
  let seq = 0, at = -1;
  const close = () => { seq++; list.hidden = true; at = -1; input.setAttribute("aria-expanded", "false"); input.removeAttribute("aria-activedescendant"); };
  const mark = () => [...list.children].forEach((li, i) => {
    li.setAttribute("aria-selected", String(i === at));
    if (i === at) { input.setAttribute("aria-activedescendant", li.id); li.scrollIntoView({ block: "nearest" }); }
  });
  input.addEventListener("input", async () => {
    const mine = ++seq, q = input.value.trim();
    if (!q) { close(); return; }
    const ids = await api.search(q).catch(() => []);
    if (mine !== seq) return;
    at = ids.length ? 0 : -1;
    list.replaceChildren(...(ids.length ? ids.map((id, i) => h("li", { role: "option", id: `found-${i}`, onpointerdown: (e) => { e.preventDefault(); pick(id); } }, h("b", {}, names(id)), h("span", { class: "path" }, splitId(id)[0]))) : [h("li", { class: "empty" }, "No match")]));
    list.dataset.ids = JSON.stringify(ids);
    list.hidden = false;
    input.setAttribute("aria-expanded", "true");
    mark();
  });
  const pick = (id) => { location.hash = linkTo(id); input.value = ""; input.blur(); close(); };
  input.addEventListener("keydown", (e) => {
    const ids = JSON.parse(list.dataset.ids ?? "[]");
    if (e.key === "ArrowDown") { at = Math.min(at + 1, ids.length - 1); mark(); e.preventDefault(); }
    else if (e.key === "ArrowUp") { at = Math.max(at - 1, 0); mark(); e.preventDefault(); }
    else if (e.key === "Enter" && !list.hidden && ids[at]) pick(ids[at]);
    else if (e.key === "Escape") { close(); input.blur(); }
  });
  input.addEventListener("blur", close);
}

function keys(e) {
  if (e.metaKey || e.ctrlKey || e.altKey || e.target.closest("input:not([type=checkbox]), select, textarea")) return;
  if (e.key === " " && e.target.closest("button, input")) return; // It presses them.
  const v = state.view, onMap = !$("map").hidden;
  if (e.key === "/") { $("search").focus(); e.preventDefault(); }
  else if (!onMap || !v) return;
  else if (e.key === "Escape") location.hash = "#/map";
  else if (e.key === "f") v.fit();
  else if (e.key === "o") $("isolate")?.click();
  else if (e.key === "h") $("only-hot").click();
  else if (e.key === "+" || e.key === "=") v.zoom(1.3);
  else if (e.key === "-") v.zoom(1 / 1.3);
  else if (e.key === " ") { state.togglePlay?.(); e.preventDefault(); }
}

start();
