// Small SVG charts, and the one way this UI makes elements. Text always goes in as text:
// names and commit messages come from repositories and are never treated as markup.

const SVG = new Set(["svg", "g", "rect", "path", "line", "text", "circle"]);
const namespace = "http://www.w3.org/2000/svg";

export function h(tag, props = {}, ...children) {
  const el = SVG.has(tag) || props.transform ? document.createElementNS(namespace, tag) : document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (v == null || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "style" && typeof v === "object") for (const [p, x] of Object.entries(v)) el.style.setProperty(p, x);
    else el.setAttribute(k, v === true ? "" : v);
  }
  el.append(...children.flat(3).filter((c) => c != null && c !== false));
  return el;
}

export const ago = (seconds) => {
  const s = Math.max(0, seconds), day = 86400;
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 2 * day) return `${Math.floor(s / 3600)}h`;
  if (s < 90 * day) return `${Math.floor(s / day)}d`;
  if (s < 730 * day) return `${Math.floor(s / (30 * day))}mo`;
  return `${Math.floor(s / (365 * day))}y`;
};
export const day = (t) => new Date(t * 1000).toISOString().slice(0, 10);
export const moment = (t) => new Date(t * 1000).toISOString().slice(0, 16).replace("T", " ");
export const count = (n) => n.toLocaleString("en");
/** 1.2k, 340k, 5.7M. */
export const short = (n) => (n < 1000 ? String(n) : n < 999_500 ? `${(n / 1000).toFixed(n < 9_950 ? 1 : 0)}k` : `${(n / 1e6).toFixed(1)}M`).replace(".0", "");

const nice = (max) => {
  const unit = 10 ** Math.floor(Math.log10(Math.max(max, 1)));
  return [1, 2, 5, 10].map((k) => k * unit).find((v) => v >= max);
};

/**
 * Columns over time, stacked bottom to top in `series` order, with a hover readout.
 * `series`: [{ key, name, color }].
 */
export function columns(buckets, step, series, { height = 150, label }) {
  const W = 1000, bottom = 22, top = 8, left = 38;
  const totals = buckets.map((b) => series.reduce((a, s) => a + b[s.key], 0));
  const max = nice(Math.max(...totals, 1));
  const x = (i) => left + (i * (W - left)) / buckets.length;
  const w = (W - left) / buckets.length;
  const y = (v) => top + (height - top - bottom) * (1 - v / max);
  const gap = w > 6 ? 2 : w > 3 ? 1 : 0;
  const marks = [];
  buckets.forEach((b, i) => {
    let at = 0;
    for (const s of series) {
      const v = b[s.key];
      if (!v) continue;
      const y1 = y(at), y0 = y(at + v);
      marks.push(h("rect", { x: x(i) + gap / 2, y: y0, width: Math.max(w - gap, 0.8), height: Math.max(y1 - y0 - (at ? 1 : 0), 0.8), fill: s.color, rx: Math.min(2, w / 4) }));
      at += v;
    }
  });
  return chart({ W, height, left, bottom, top, max, y, buckets, step, series, label, marks, x: (i) => x(i) + w / 2 });
}

/** One quantity over time. */
export function area(buckets, step, series, { height = 150, label }) {
  const W = 1000, bottom = 22, top = 8, left = 38, s = series[0];
  const max = nice(Math.max(...buckets.map((b) => b[s.key]), 1));
  const x = (i) => left + ((i + 0.5) * (W - left)) / buckets.length;
  const y = (v) => top + (height - top - bottom) * (1 - Math.max(v, 0) / max);
  const line = buckets.map((b, i) => `${i ? "L" : "M"}${x(i).toFixed(1)} ${y(b[s.key]).toFixed(1)}`).join("");
  const marks = [
    h("path", { d: `${line}L${x(buckets.length - 1)} ${y(0)}L${x(0)} ${y(0)}Z`, fill: s.color, opacity: 0.14 }),
    h("path", { d: line, fill: "none", stroke: s.color, "stroke-width": 2, "stroke-linejoin": "round" }),
  ];
  return chart({ W, height, left, bottom, top, max, y, buckets, step, series, label, marks, x });
}

function chart({ W, height, left, bottom, top, max, y, buckets, step, series, label, marks, x }) {
  const format = step < 86400 ? moment : day;
  const cursor = h("line", { y1: top, y2: height - bottom, stroke: "var(--ink-2)", "stroke-width": 1, visibility: "hidden" });
  const ticks = [0, max / 2, max].map((v) => [
    h("line", { x1: left, x2: W, y1: y(v), y2: y(v), stroke: "var(--line)", "stroke-width": 1 }),
    h("text", { x: left - 6, y: y(v) + 4, "text-anchor": "end" }, count(v)),
  ]);
  const at = [0, Math.floor((buckets.length - 1) / 2), buckets.length - 1];
  const dates = [...new Set(at)].map((i, n, all) =>
    h("text", { x: n === 0 ? left : x(i), y: height - 6, "text-anchor": n === 0 ? "start" : n === all.length - 1 ? "end" : "middle" }, day(buckets[i].start)));
  const svg = h("svg", { viewBox: `0 0 ${W} ${height}`, role: "img", "aria-label": label }, ticks, marks, dates, cursor);
  const tip = h("div", { class: "tip", hidden: true });
  const box = h("div", { class: "chart" }, svg, tip);
  svg.addEventListener("pointermove", (e) => {
    const r = svg.getBoundingClientRect();
    const px = ((e.clientX - r.left) / r.width) * W;
    const i = Math.min(buckets.length - 1, Math.max(0, Math.floor(((px - left) / (W - left)) * buckets.length)));
    cursor.setAttribute("x1", x(i)); cursor.setAttribute("x2", x(i)); cursor.setAttribute("visibility", "visible");
    tip.replaceChildren(h("b", {}, format(buckets[i].start)), ...series.map((s) =>
      h("div", {}, h("i", { style: { background: s.color } }), `${count(buckets[i][s.key])} ${s.name}`)));
    tip.hidden = false;
    const tx = (x(i) / W) * r.width;
    tip.style.left = `${tx > r.width / 2 ? tx - tip.offsetWidth - 10 : tx + 10}px`;
  });
  svg.addEventListener("pointerleave", () => { tip.hidden = true; cursor.setAttribute("visibility", "hidden"); });
  return box;
}

export const legend = (series) =>
  h("div", { class: "legend" }, series.map((s) => h("span", {}, h("i", { style: { background: s.color } }), s.name)));
