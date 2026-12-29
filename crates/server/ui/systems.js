// The map of systems: boxes in layers, whoever uses something above what it uses. Drawn as SVG
// because there are never more than a few dozen, and because boxes that are links can be
// reached with a keyboard and read aloud.

import { count, day, h, short } from "./charts.js";
import { ramp } from "./graph.js";

const WIDE = 178, TALL = 46, GAP = 14, ROW = 40, LAYER = 66, EDGE = 18;
const FOREIGN = new Set(["external", "unresolved"]);
const NETWORK = new Set(["calls", "reaches"]);

/** How busy, from 0 to 1, against the busiest one here. Square root: few are very busy. */
const warmth = (view) => {
  const most = Math.max(1, ...view.nodes.map((n) => n.recent_commits));
  return (n) => Math.sqrt(n.recent_commits / most);
};

const what = { program: "program", package: "package", repository: "repository", external: "not ours", unresolved: "code not found" };
/** The second line of a box. */
export function gist(n) {
  if (FOREIGN.has(n.kind)) return what[n.kind];
  const size = `${short(n.lines)} lines`;
  if (n.kind === "group") return `${count(n.holds)} systems · ${size}`;
  if (n.kind === "rest") return `${count(n.holds)} smaller · ${size}`;
  if (n.kind === "directory" || n.kind === "loose") return `${count(n.holds)} ${n.holds === 1 ? "file" : "files"} · ${size}`;
  return [n.languages[0]?.[0], size].filter(Boolean).join(" · ");
}

/** Where every box goes. Rows are as wide as `width` allows. */
function arrange(view, width) {
  const { nodes, edges } = view;
  const real = edges.filter((e) => e.kind !== "together");
  const linked = new Set(real.flatMap((e) => [e.from, e.to]));
  const across = Math.max(1, Math.floor((width - 2 * EDGE + GAP) / (WIDE + GAP)));
  const layers = [];
  const foreign = [], alone = [];
  nodes.forEach((n, i) => {
    if (FOREIGN.has(n.kind)) foreign.push(i);
    else if (!linked.has(i)) alone.push(i);
    else (layers[n.layer] ??= []).push(i);
  });
  const rows = layers.filter(Boolean);
  if (foreign.length) rows.push(foreign);

  // Put each box near the middle of what it is linked to, back and forth a few times.
  const near = nodes.map(() => []);
  for (const e of real) if (!e.implied) { near[e.from].push(e.to); near[e.to].push(e.from); }
  const at = new Float64Array(nodes.length);
  const place = (row) => row.forEach((i, k) => { at[i] = (k + 0.5) / row.length; });
  rows.forEach((row) => { row.sort((a, b) => nodes[b].lines - nodes[a].lines); place(row); });
  for (let pass = 0; pass < 8; pass++) {
    for (const row of pass % 2 ? [...rows].reverse() : rows) {
      const want = new Map(row.map((i) => [i, near[i].length ? near[i].reduce((s, j) => s + at[j], 0) / near[i].length : at[i]]));
      row.sort((a, b) => want.get(a) - want.get(b));
      place(row);
    }
  }

  const x = new Float64Array(nodes.length), y = new Float64Array(nodes.length);
  let top = EDGE;
  const lay = (row) => {
    // Rows of one layer are filled evenly, so that the last is not a single box.
    const lines = Math.ceil(row.length / across), per = Math.ceil(row.length / lines);
    for (let k = 0; k < row.length; k += per) {
      const line = row.slice(k, k + per), wide = line.length * (WIDE + GAP) - GAP;
      line.forEach((i, j) => { x[i] = (width - wide) / 2 + j * (WIDE + GAP); y[i] = top; });
      top += TALL + (k + per < row.length ? GAP + 8 : 0);
    }
  };
  rows.forEach((row, k) => { lay(row); top += k < rows.length - 1 ? LAYER : ROW; });
  let apart = null;
  if (alone.length) {
    alone.sort((a, b) => nodes[b].lines - nodes[a].lines);
    apart = top;
    top += 30;
    lay(alone);
    top += ROW;
  }
  return { x, y, height: top - ROW + EDGE, apart };
}

const ruler = document.createElement("canvas").getContext("2d");
/** `text`, cut to fit in `room` pixels. */
function fit(text, room, font) {
  ruler.font = `${font} system-ui, sans-serif`;
  if (ruler.measureText(text).width <= room) return text;
  if (text.includes("/")) return fit(text.slice(text.indexOf("/") + 1), room, font);
  while (text && ruler.measureText(`${text}…`).width > room) text = text.slice(0, -1);
  return `${text.trimEnd()}…`;
}

/**
 * Draw `view` into `box`. `link` makes the address of a box, `open` that of what is inside it.
 * Returns what to call when another box is selected.
 */
export function draw(box, view, { link, onOpen, tip }) {
  const width = Math.max(box.clientWidth, WIDE + 2 * EDGE);
  const { x, y, height, apart } = arrange(view, width);
  const heat = warmth(view);
  const pairs = new Map();
  for (const e of view.edges) {
    // One line for each pair, whatever the ways in which they are linked.
    const together = e.kind === "together";
    const key = `${e.from} ${e.to} ${together}`;
    const p = pairs.get(key) ?? { from: e.from, to: e.to, together, network: false, sure: false, implied: e.implied, against: e.against };
    p.network ||= NETWORK.has(e.kind);
    p.sure ||= e.certainty === "declared";
    pairs.set(key, p);
  }
  // What nearly everybody uses says little, and its lines hide the others.
  const users = new Map();
  for (const p of pairs.values()) if (!p.together) users.set(p.to, (users.get(p.to) ?? 0) + 1);
  const common = new Set([...users].filter(([, n]) => n >= 8 && n > view.nodes.length * 0.4).map(([i]) => i));

  const lines = [...pairs.values()].map((p) => {
    const down = y[p.to] > y[p.from];
    const x0 = x[p.from] + WIDE / 2, x1 = x[p.to] + WIDE / 2;
    const y0 = down ? y[p.from] + TALL : y[p.from], y1 = down ? y[p.to] : y[p.to] + TALL;
    const level = y[p.from] === y[p.to];
    const bend = level ? 34 : Math.max(24, Math.abs(y1 - y0) * 0.45);
    const d = level
      ? `M${x0} ${y0}C${x0} ${y0 - bend} ${x1} ${y0 - bend} ${x1} ${y0}`
      : `M${x0} ${y0}C${x0} ${y0 + (down ? bend : -bend)} ${x1} ${y1 - (down ? bend : -bend)} ${x1} ${y1}`;
    const kinds = [p.network ? "network" : "code", p.sure || p.together ? "" : "guess", p.together ? "together" : "", p.against ? "against" : "", p.implied || common.has(p.to) ? "quiet" : ""];
    const el = h("path", { d, class: `wire ${kinds.filter(Boolean).join(" ")}` });
    return { ...p, el };
  });

  const boxes = view.nodes.map((n, i) => {
    const faded = n.activity === "dormant" ? "dormant" : "";
    const text = fit(n.name, WIDE - (n.new ? 56 : 24), "600 13px");
    const g = h("a", { class: `box ${n.kind} ${faded}`, href: link(n.id), transform: `translate(${x[i]} ${y[i]})`, "aria-label": `${n.name}, ${gist(n)}` },
      n.kind === "group" || n.kind === "rest" ? h("rect", { x: 4, y: -4, width: WIDE - 8, height: TALL, rx: 7, class: "behind" }) : null,
      h("rect", { width: WIDE, height: TALL, rx: 7, class: "face" }),
      n.recent_commits ? h("rect", { x: 0, y: 8, width: 4, height: TALL - 16, rx: 2, fill: ramp(0.2 + 0.75 * heat(n)) }) : null,
      h("text", { x: 13, y: 20, class: "name" }, text),
      h("text", { x: 13, y: 36, class: "gist" }, fit(gist(n), WIDE - (common.has(i) ? 76 : 24), "11.5px")),
      n.new ? h("text", { x: WIDE - 10, y: 19, class: "new", "text-anchor": "end" }, "new") : null,
      common.has(i) ? h("text", { x: WIDE - 10, y: 36, class: "gist", "text-anchor": "end" }, `${users.get(i)} users`) : null);
    g.addEventListener("dblclick", (e) => { e.preventDefault(); if (n.opens) onOpen(n); });
    g.addEventListener("pointerenter", (e) => { if (e.pointerType === "mouse") { show(i); tip(n, g); } });
    g.addEventListener("pointerleave", () => { show(selected); tip(null); });
    g.addEventListener("focus", () => show(i));
    g.addEventListener("blur", () => show(selected));
    return g;
  });
  let selected = -1;

  /** Bring out one box with everything it is linked to. */
  function show(i) {
    const on = new Set([i]);
    for (const l of lines) {
      const mine = i >= 0 && (l.from === i || l.to === i);
      if (mine) { on.add(l.from); on.add(l.to); }
      l.el.classList.toggle("on", mine);
      if (mine) l.el.parentNode.append(l.el); // Above the others.
    }
    svg.classList.toggle("picked", i >= 0);
    boxes.forEach((b, k) => { b.classList.toggle("on", on.has(k)); b.classList.toggle("selected", k === selected); });
  }
  const svg = h("svg", { width, height, viewBox: `0 0 ${width} ${height}`, role: "group", "aria-label": "Map of systems" },
    h("g", {}, lines.map((l) => l.el)),
    apart == null ? null : h("text", { x: width / 2, y: apart + 14, class: "apart", "text-anchor": "middle" }, "No links found to or from these"),
    h("g", {}, boxes));
  box.replaceChildren(svg);
  return (id) => {
    selected = id ? view.nodes.findIndex((n) => n.id === id) : -1;
    show(selected);
    if (selected >= 0) {
      const top = y[selected] - 60, bottom = y[selected] + TALL + 60;
      if (top < box.scrollTop || bottom > box.scrollTop + box.clientHeight) box.scrollTo({ top });
    }
  };
}

export const legend = () => [
  h("span", {}, h("i", { class: "key code" }), "imports"),
  h("span", {}, h("i", { class: "key network" }), "talks to"),
  h("span", {}, h("i", { class: "key guess" }), "a guess"),
  h("span", {}, h("i", { class: "key against" }), "uses something above it"),
];

export const verbs = {
  imports: ["Imports", "Imported by"],
  calls: ["Calls over gRPC", "Called over gRPC by"],
  reaches: ["Is configured to reach", "Is reached by, in configuration"],
  together: ["Changes together with", "Changes together with"],
};

export function age(n) {
  if (!n.first) return "unknown";
  return `since ${day(n.first)}`;
}
