// The map: files as cells, symbols as points inside them, heat as light.
//
// WebGL draws cells, points and edges. A 2D canvas on top draws text. All heat is computed
// here from raw events, so moving through time or changing the half-life is immediate.

/** Same curve in the shader (`tone`) and for text and legends (`heatColor`). */
export const tone = (h) => 1 - Math.exp(-0.85 * h);

const RAMP = [
  [0.00, [0x4a, 0x43, 0x3d]], [0.18, [0x7a, 0x3b, 0x22]], [0.42, [0xc2, 0x4c, 0x16]],
  [0.68, [0xf5, 0x84, 0x1f]], [0.88, [0xff, 0xc2, 0x4d]], [1.00, [0xff, 0xf3, 0xcf]],
];

/**
 * One change's heat is shared among everything the commit touched, so absolute values depend
 * on how a team commits. Colour is relative to the repository's own busiest symbols.
 */
let exposure = 1;

export const heatColor = (h) => ramp(tone(h * exposure));

export function ramp(t) {
  const i = Math.max(1, RAMP.findIndex(([at]) => at >= t));
  const [[a, from], [b, to]] = [RAMP[i - 1], RAMP[i]];
  const k = (t - a) / (b - a);
  return `rgb(${from.map((c, j) => Math.round(c + (to[j] - c) * k)).join(" ")})`;
}

const glslRamp = `
vec3 ramp(float t) {
  ${RAMP.map(([at, c], i) => `const vec3 c${i} = vec3(${c.map((v) => (v / 255).toFixed(4)).join(", ")});`).join("\n  ")}
  vec3 color = c0;
  ${RAMP.slice(1).map(([at], i) => `color = mix(color, c${i + 1}, clamp((t - ${RAMP[i][0].toFixed(2)}) / ${(at - RAMP[i][0]).toFixed(2)}, 0.0, 1.0));`).join("\n  ")}
  return color;
}`;

const POINT_VS = `#version 300 es
layout(location=0) in vec2 corner;
layout(location=1) in vec2 center;
layout(location=2) in vec4 a;      // radius, ci, delta, visibility
layout(location=3) in vec4 b;      // kind, pending, emphasis, pulse age (s, <0 none)
uniform vec4 view;                 // offset, scale
uniform vec2 size;
out vec2 at; out vec4 va; out vec4 vb; out float px;
void main() {
  float heat = 1.0 - exp(-0.85 * (a.y + a.z));
  float reach = b.x < 0.5 ? 1.0 : 3.0 + heat * 6.0;
  if (b.w >= 0.0) reach = max(reach, 14.0);
  px = max(a.x * view.z, b.x < 0.5 ? 0.0 : 1.1);
  at = corner * reach;
  vec2 screen = center * view.z + view.xy + corner * reach * px;
  gl_Position = vec4(screen / size * 2.0 - 1.0, 0.0, 1.0);
  gl_Position.y *= -1.0;
  va = a; vb = b;
}`;

const POINT_FS = `#version 300 es
precision highp float;
in vec2 at; in vec4 va; in vec4 vb; in float px;
out vec4 color;
${glslRamp}
void main() {
  float d = length(at), edge = 1.2 / max(px, 0.5);
  float total = va.y + va.z, heat = 1.0 - exp(-0.85 * total);
  float seen = va.w * mix(0.13, 1.0, vb.z);
  if (vb.x < 0.5) {                                 // file cell
    float inside = 1.0 - smoothstep(1.0 - edge, 1.0, d);
    float rim = inside * smoothstep(1.0 - 2.2 * edge, 1.0 - edge, d);
    vec3 warm = mix(vec3(0.17, 0.155, 0.14), ramp(heat), heat * 0.5);
    float fill = 0.42 + 0.18 * heat;
    color = vec4(warm * (0.38 * inside * fill + rim * 0.75), inside * fill) * seen;
    return;
  }
  float core = 1.0 - smoothstep(1.0 - edge, 1.0 + edge * 0.5, d);
  vec3 tint = ramp(1.0 - exp(-0.85 * va.y));
  if (vb.x > 1.5) tint = vec3(0.42, 0.45, 0.47);     // external package
  if (vb.y > 0.5) core *= smoothstep(0.45 - edge, 0.45, d); // only on a branch: hollow
  if (vb.y > 0.5) tint = vec3(0.20, 0.55, 0.93);
  color = vec4(tint * core, core);
  color.rgb += tint * exp(-1.1 * max(d - 0.6, 0.0)) * heat * 0.42 * (1.0 - core);
  if (va.z > 0.004) {                               // unlanded work: a blue ring
    float w = max(0.28, edge * 1.4), r = 1.75;
    float ring = smoothstep(w, w * 0.4, abs(d - r)) * min(1.0, 0.45 + va.z);
    color = mix(color, vec4(0.20, 0.55, 0.93, 1.0), ring);
  }
  if (vb.w >= 0.0) {                                // just committed: a ripple
    float k = vb.w / 2.4, r = 1.0 + 12.0 * k;
    color.rgb += vec3(1.0, 0.95, 0.8) * smoothstep(0.9, 0.0, abs(d - r)) * (1.0 - k);
  }
  color *= seen;
}`;

const EDGE_VS = `#version 300 es
layout(location=0) in vec2 strip;  // along 0..1, side -1..1
layout(location=1) in vec4 ends;
layout(location=2) in vec4 c;      // heat, emphasis (0 faint, 1 uses it, 2 it uses), phase, visibility
uniform vec4 view; uniform vec2 size; uniform float ratio;
out float along; out float side; out vec4 vc;
void main() {
  vec2 p = ends.xy * view.z + view.xy, q = ends.zw * view.z + view.xy, d = q - p;
  vec2 bend = (p + q) * 0.5 + vec2(-d.y, d.x) * 0.14;
  float t = strip.x, s = 1.0 - t;
  vec2 at = s * s * p + 2.0 * s * t * bend + t * t * q;
  vec2 tangent = normalize(2.0 * s * (bend - p) + 2.0 * t * (q - bend) + 1e-5);
  at += vec2(-tangent.y, tangent.x) * strip.y * ratio * (c.y > 0.5 ? 1.5 : 1.0);
  gl_Position = vec4(at / size * 2.0 - 1.0, 0.0, 1.0);
  gl_Position.y *= -1.0;
  along = t; side = strip.y; vc = c;
}`;

const EDGE_FS = `#version 300 es
precision highp float;
in float along; in float side; in vec4 vc;
uniform float clock; uniform float focus; uniform float motion; uniform float faint;
out vec4 color;
${glslRamp}
void main() {
  float soft = 1.0 - smoothstep(0.35, 1.0, abs(side));
  float heat = vc.x;
  vec3 tint = mix(vec3(0.36, 0.33, 0.31), ramp(heat), 0.25 + heat * 0.75);
  float alpha = mix(0.07 * faint, 0.34, heat) * mix(1.0, 0.12, focus);
  if (vc.y > 1.5) { tint = vec3(0.62, 0.64, 0.66); alpha = 0.5; }
  else if (vc.y > 0.5) { tint = vec3(1.0, 0.76, 0.42); alpha = 0.7; }
  // Sparks run from changed code towards whatever depends on it.
  float show = max(heat - 0.3, vc.y > 0.5 && vc.y < 1.5 ? 0.6 : 0.0) * motion * (vc.y > 0.5 ? 1.0 : 1.0 - focus);
  float s = fract((1.0 - along) - clock * 0.16 - vc.z);
  float spark = smoothstep(0.93, 1.0, s) * show;
  color = vec4(tint * alpha + ramp(0.85) * spark, alpha) * soft * vc.w;
}`;

const SPACING = 8.5;
const PULSE_SECONDS = 2.4;
// "Only hot" keeps the fewest symbols that together hold this share of the heat. A share fits a
// quiet repository as well as a busy one, which no fixed amount of heat does.
const HOT_SHARE = 0.5;
// With little going on, half of it is too little to see.
const HOT_LEAST = 20;
const PACK_PAUSE = 400; // ms

export class GraphView {
  constructor(gl, labels, { onSelect, onHover }) {
    this.glCanvas = gl;
    this.labelCanvas = labels;
    this.onSelect = onSelect;
    this.onHover = onHover;
    this.camera = { x: 0, y: 0, scale: 1 };
    this.target = null;
    this.halfLife = 14;
    this.lens = "dev";
    this.show = { external: false, other: false };
    this.onlyHot = false;
    this.isolated = false; // Only the selection and its direct neighbours. Ends with the selection.
    this.kept = null; // With either of these: what is drawn. `hot` and `used` say how it came to be.
    this.selected = -1;
    this.hovered = -1;
    this.pulses = new Map();
    this.follow = true; // Whether the camera goes along when the layout changes.
    this.packing = false; this.packedAt = -Infinity; this.moving = false;
    this.reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
    this.jobs = 0;
    const context = gl.getContext("webgl2", { antialias: false, premultipliedAlpha: true, alpha: false });
    if (!context) throw new Error("WebGL 2 is not available in this browser");
    this.gl = context;
    this.text = labels.getContext("2d");
    this.setup();
    this.listen();
    new ResizeObserver(() => this.resize()).observe(gl.parentElement);
    this.resize();
    this.frame = this.frame.bind(this);
    requestAnimationFrame(this.frame);
  }

  // ---- data ----

  setMap(map) {
    const old = this.places();
    const keep = this.selected >= 0 ? this.map.nodes[this.selected].id : null;
    this.map = map;
    this.index = new Map(map.nodes.map((n, i) => [n.id, i]));
    this.children = map.nodes.map(() => []);
    map.nodes.forEach((n, i) => { if (n.parent != null) this.children[n.parent].push(i); });
    this.selected = keep ? this.index.get(keep) ?? -1 : -1;
    this.near = null; // Until it is selected again.
    this.hovered = -1;
    this.time ??= map.latest;
    this.uses = map.nodes.map(() => []);
    this.usedBy = map.nodes.map(() => []);
    for (const [s, d] of map.edges) { this.uses[s].push(d); this.usedBy[d].push(s); }
    this.arrange(old);
    this.peak = undefined;
    this.reheat();
  }

  /** Whether only a part of the map is wanted, which then gets a layout of its own. */
  get partial() { return this.onlyHot || this.isolated; }

  /** Where every node is, in the layout of the whole map and on screen, for the next `arrange`. */
  places() {
    const out = new Map();
    this.map?.nodes.forEach((n, i) => out.set(n.id, { home: [this.home.x[i], this.home.y[i]], now: [this.x[i], this.y[i], this.radius[i]] }));
    return out;
  }

  /** Decide what is shown, group symbols into cells, and start the layout. */
  arrange(old = new Map()) {
    const { nodes, edges } = this.map;
    const n = nodes.length;
    const places = () => ({ x: new Float32Array(n), y: new Float32Array(n), radius: new Float32Array(n) });
    this.home = places(); // In the layout of the whole map.
    this.goal = places(); // Where a node belongs in what is shown now.
    Object.assign(this, places()); // Where it is drawn, on its way to the goal.
    this.kind = new Uint8Array(n); // 0 not drawn, 1 cell, 2 point, 3 external
    this.cellOf = new Int32Array(n).fill(-1);
    this.cells = [];
    this.stopPacking(); // It knows nodes by the indices of the previous map.
    this.inside = new Map();
    this.offsets = new Float32Array(n * 2);
    this.kept = this.placed = null; // Their indices are from the previous map.
    nodes.forEach((node, i) => {
      const external = node.kind === "external";
      const isFile = node.kind === "file";
      if (!(external || isFile)) return;
      if (external ? !this.show.external || !this.usedBy[i].length : node.muted && !this.show.other) return;
      const inside = [];
      const visit = (at) => this.children[at].forEach((c) => { inside.push(c); visit(c); });
      visit(i);
      inside.sort((a, b) => nodes[b].tokens - nodes[a].tokens || a - b);
      inside.forEach((s, k) => {
        [this.offsets[2 * s], this.offsets[2 * s + 1]] = spiral(k);
        this.home.radius[s] = Math.min(4.6, 1.5 + Math.sqrt(nodes[s].tokens) / 7);
        this.kind[s] = 2;
        this.cellOf[s] = i;
      });
      this.kind[i] = external ? 3 : 1;
      this.home.radius[i] = external ? 3.5 : cellRadius(inside.length);
      this.inside.set(i, inside);
      this.cellOf[i] = i;
      this.cells.push(i);
    });

    const slot = new Map(this.cells.map((c, k) => [c, k]));
    const weights = new Map();
    for (const [s, d] of edges) {
      const a = slot.get(this.cellOf[s]), b = slot.get(this.cellOf[d]);
      if (a === undefined || b === undefined || a === b) continue;
      const key = a < b ? a * 1e6 + b : b * 1e6 + a;
      weights.set(key, (weights.get(key) ?? 0) + 1);
    }
    const links = [...weights].map(([k, w]) => [Math.floor(k / 1e6), k % 1e6, w]);
    const chain = this.cells.map((c) => this.above(c));
    // Path order along a Hilbert curve: neighbours in the tree start as neighbours here.
    const side = 1 << Math.ceil(Math.log2(Math.max(2, Math.sqrt(this.cells.length))));
    const px = new Float32Array(this.cells.length), py = new Float32Array(this.cells.length);
    let known = 0;
    this.cells.forEach((c, k) => {
      const was = old.get(nodes[c].id);
      if (was) { [px[k], py[k]] = was.home; known++; return; }
      const [hx, hy] = hilbert(side, Math.floor((k * side * side) / this.cells.length));
      px[k] = (hx - side / 2) * 60; py[k] = (hy - side / 2) * 60;
    });
    const settled = known > this.cells.length * 0.6;
    this.place(px, py);
    if (this.partial) {
      // Go on from what is on screen. The layout of the part follows.
      nodes.forEach((node, i) => {
        const now = old.get(node.id)?.now ?? [this.home.x[i], this.home.y[i], this.home.radius[i]];
        [this.x[i], this.y[i], this.radius[i]] = now;
        [this.goal.x[i], this.goal.y[i], this.goal.radius[i]] = now;
      });
    } else if (!settled) this.fit(false);
    const id = ++this.jobs;
    this.worker?.terminate();
    this.worker = new Worker(new URL("layout.js", import.meta.url));
    this.touchedCamera = settled;
    this.worker.onmessage = ({ data }) => {
      if (data.id !== id) return;
      this.place(data.x, data.y);
      if (!this.touchedCamera && !this.partial) this.fit(false);
      this.settled = data.done;
      if (data.done && this.kept) this.pack();
    };
    const radius = Float32Array.from(this.cells, (c) => this.home.radius[c]);
    this.settled = false;
    this.worker.postMessage({ id, radius, chain, links, x: px, y: py, settled });

    this.drawn = this.map.edges
      .map((e, i) => i)
      .filter((i) => {
        const [s, d] = edges[i];
        return this.kind[s] && this.kind[d];
      });
    // The faint background web is for texture. Past this many lines it is only fog.
    this.edgeBudget = 9000;
    this.dirty = true;
  }

  /** The directories above a cell, nearest first. */
  above(c) {
    const { nodes } = this.map, up = [];
    for (let p = nodes[c].parent; p != null && up.length < 4; p = nodes[p].parent) up.push(p);
    return up;
  }

  /** Take over a layout of the whole map. */
  place(px, py) {
    const { x, y } = this.home;
    this.cells.forEach((c, k) => { x[c] = px[k]; y[c] = py[k]; });
    for (let i = 0; i < this.kind.length; i++) {
      if (this.kind[i] === 2) {
        const c = this.cellOf[i];
        x[i] = x[c] + this.offsets[2 * i];
        y[i] = y[c] + this.offsets[2 * i + 1];
      }
    }
    if (!this.partial) for (const key of ["x", "y", "radius"]) { this.goal[key].set(this.home[key]); this[key].set(this.home[key]); }
    this.dirty = true;
  }

  /**
   * Lay out just what is kept, close together. It starts from the whole map every time, so the
   * same part always looks the same and what was left stays left.
   */
  pack() {
    if (this.packing) { this.packAgain = true; return; }
    this.packing = true;
    // A replay changes what is hot all the time. Give each layout a moment to be seen.
    this.packTimer = setTimeout(() => this.packNow(), Math.max(0, this.packedAt + PACK_PAUSE - performance.now()));
  }

  stopPacking() {
    clearTimeout(this.packTimer);
    this.packer?.terminate();
    this.packing = this.packAgain = false;
  }

  packNow() {
    this.packAgain = false;
    const { edges } = this.map, { kept, home } = this;
    const cells = this.cells.filter((c) => kept.nodes.has(c));
    if (!cells.length) { this.packing = false; return; }
    const members = cells.map((c) => this.inside.get(c).filter((s) => kept.nodes.has(s)));
    const radius = Float32Array.from(cells, (c, k) => (this.kind[c] === 3 ? home.radius[c] : cellRadius(members[k].length)));
    const slot = new Map(cells.map((c, k) => [c, k])), weights = new Map();
    for (const e of this.drawn) {
      const [s, d] = edges[e];
      if (!kept.nodes.has(s) || !kept.nodes.has(d) || !this.relevant(s, d)) continue;
      const a = slot.get(this.cellOf[s]), b = slot.get(this.cellOf[d]);
      if (a === b) continue;
      const key = Math.min(a, b) * 1e6 + Math.max(a, b);
      weights.set(key, (weights.get(key) ?? 0) + 1);
    }
    const area = (list) => list.reduce((sum, r) => sum + r * r, 0);
    const shrink = Math.sqrt(area(radius) / area(this.cells.map((c) => home.radius[c])));
    this.packer = new Worker(new URL("layout.js", import.meta.url));
    this.packer.onmessage = ({ data }) => {
      if (!data.done) return;
      this.packer.terminate();
      this.packing = false;
      this.packedAt = performance.now();
      const { goal } = this, fresh = [];
      cells.forEach((c, k) => {
        goal.x[c] = data.x[k]; goal.y[c] = data.y[k]; goal.radius[c] = radius[k];
        members[k].forEach((s, at) => {
          const [dx, dy] = spiral(at);
          goal.x[s] = data.x[k] + dx; goal.y[s] = data.y[k] + dy; goal.radius[s] = home.radius[s];
        });
        for (const i of [c, ...members[k]]) if (this.placed && !this.placed.has(i)) fresh.push(i);
      });
      // What was not there before grows in its place instead of flying in from far away.
      for (const i of fresh) { this.x[i] = goal.x[i]; this.y[i] = goal.y[i]; this.radius[i] = 0; }
      this.placed = new Set(cells.flatMap((c, k) => [c, ...members[k]]));
      this.moving = true;
      if (this.follow) this.aim();
      if (this.packAgain) this.pack();
    };
    this.packer.postMessage({
      radius, chain: cells.map((c) => this.above(c)), links: [...weights].map(([k, w]) => [Math.floor(k / 1e6), k % 1e6, w]),
      x: Float32Array.from(cells, (c) => home.x[c] * shrink), y: Float32Array.from(cells, (c) => home.y[c] * shrink), settled: false,
    });
  }

  /** One frame of the way to where everything belongs. */
  move() {
    let far = 0;
    for (const key of ["x", "y", "radius"]) {
      const at = this[key], to = this.goal[key];
      for (let i = 0; i < at.length; i++) {
        const d = to[i] - at[i];
        if (!d) continue;
        if (this.reduced || Math.abs(d) < 0.05) at[i] = to[i]; else { at[i] += d * 0.14; far++; }
      }
    }
    this.moving = far > 0;
    this.dirty = true;
  }

  /** Whether a dependency matters to what is shown. How cold things relate is not about hot code. */
  relevant(s, d) {
    return !this.kept?.hot || this.kept.hot.has(s) || (!!this.near && (this.roots.has(s) || this.roots.has(d)));
  }

  setTime(time) { this.time = time; this.reheat(); }
  setHalfLife(days) { this.halfLife = days; this.peak = undefined; this.reheat(); }
  setLens(lens) {
    this.lens = lens;
    this.reheat();
    if (this.onlyHot) this.aim();
  }
  setIsolated(on) {
    this.isolated = on && this.selected >= 0;
    this.keep();
    this.aim();
  }
  setOnlyHot(on) {
    this.onlyHot = on;
    this.keep();
    this.aim();
  }
  setShow(what, on) {
    this.show[what] = on;
    this.arrange(this.places());
    this.reheat();
  }

  /** Heat of every node at `this.time`, by one pass over the events. */
  reheat() {
    const n = this.map.nodes.length;
    const [ci, delta] = this.heatAt(this.time);
    this.ci = ci; this.delta = delta;
    if (this.peak === undefined) {
      const { events, latest } = this.map, first = events.length ? events[0][1] : latest;
      this.peak = 0;
      for (let k = 1; k <= 16; k++) this.peak = Math.max(this.peak, this.busiest(this.heatAt(first + ((latest - first) * k) / 16)));
    }
    // Between "always bright" and "true to the all-time peak": a quiet month reads as quieter
    // than a busy one, and still shows where its work was.
    exposure = 2.2 / Math.max(Math.sqrt(this.peak * this.busiest([ci, delta])), 0.01);
    if (this.lens === "ci") delta.fill(0);
    if (this.lens === "delta") ci.fill(0);
    // Cells show what is inside them.
    this.cellHeat = new Float32Array(n);
    for (let i = 0; i < n; i++) {
      const c = this.cellOf[i];
      if (c >= 0) this.cellHeat[c] += ci[i] + delta[i];
    }
    this.keep();
  }

  /** Work out what is left on the map when only a part of it is wanted. */
  keep() {
    const before = this.kept?.nodes;
    this.dirty = true;
    this.kept = null;
    this.choose();
    const after = this.kept?.nodes;
    // Coming from the whole map, everything has a place already.
    if (!after || !before) this.placed = null;
    if (!after && !before) return;
    if (after && before?.size === after.size && [...after].every((i) => before.has(i))) return;
    // What is hidden waits in its place on the whole map, and comes from there when it is back.
    for (const key of ["x", "y", "radius"]) {
      const { [key]: home } = this.home, { [key]: goal } = this.goal;
      for (let i = 0; i < home.length; i++) if (!after?.has(i)) goal[i] = home[i];
    }
    this.moving = true;
    if (after) this.pack(); else this.stopPacking();
  }

  choose() {
    const around = this.near ? [...this.near].filter(([, d]) => d < 2 || d === 9).map(([i]) => i) : [];
    const withCells = (list) => new Set(list.flatMap((i) => (this.cellOf[i] >= 0 ? [i, this.cellOf[i]] : [i])));
    if (this.isolated) { this.kept = { nodes: withCells(around) }; return; }
    if (!this.onlyHot) return;
    const heat = (i) => this.ci[i] + this.delta[i];
    const warm = this.map.nodes.map((_, i) => i).filter((i) => this.kind[i] && heat(i) > 0.01).sort((a, b) => heat(b) - heat(a) || a - b);
    const enough = warm.reduce((sum, i) => sum + heat(i), 0) * HOT_SHARE;
    const hot = new Set();
    let held = 0, last = Infinity;
    for (const i of warm) {
      if (held >= enough && hot.size >= HOT_LEAST && heat(i) < last) break; // Equals stay together.
      hot.add(i); held += heat(i); last = heat(i);
    }
    const used = new Set();
    for (const i of hot) for (const u of this.uses[i]) if (this.kind[u] && this.exists(u) && !hot.has(u)) used.add(u);
    // Whatever is selected brings its own surroundings, so that links in the panel lead somewhere.
    this.kept = { nodes: withCells([...hot, ...used, ...around]), hot, used };
  }

  heatAt(when) {
    const { nodes, events } = this.map;
    const ci = new Float32Array(nodes.length), delta = new Float32Array(nodes.length);
    const life = this.halfLife * 86400;
    for (const [node, time, weight, dev] of events) {
      if (time > when) break;
      const value = (weight / 1e6) * Math.pow(2, -(when - time) / life);
      if (dev) delta[node] += value; else ci[node] += value;
    }
    return [ci, delta];
  }

  /** Heat of the tenth hottest symbol: what "hot" means here, without one outlier deciding. */
  busiest([ci, delta]) {
    const drawn = [];
    ci.forEach((v, i) => { if (this.kind[i] === 2 && v + delta[i] > 0) drawn.push(v + delta[i]); });
    return drawn.sort((a, b) => b - a)[Math.min(9, drawn.length - 1)] ?? 0;
  }

  /** Hottest symbols right now, for the side list. */
  hottest(count) {
    return this.map.nodes
      .map((node, i) => ({ node, i, heat: this.ci[i] + this.delta[i], ci: this.ci[i], delta: this.delta[i] }))
      .filter((r) => this.kind[r.i] && r.heat > 0.01 && !r.node.muted)
      .sort((a, b) => b.heat - a.heat || a.i - b.i)
      .slice(0, count);
  }

  pulse(ids) {
    const now = performance.now();
    for (const id of ids) {
      const i = this.index.get(id);
      if (i !== undefined) this.pulses.set(i, now);
    }
    this.dirty = true;
  }

  // ---- selection and camera ----

  select(id, { move = true } = {}) {
    const i = id == null ? -1 : this.index.get(id) ?? -1;
    this.selected = i;
    this.near = null;
    if (i >= 0) {
      // Everything a change here could reach, by distance, plus what this itself uses.
      const roots = [i];
      const down = (at) => this.children[at].forEach((c) => { roots.push(c); down(c); });
      down(i);
      this.near = new Map(roots.map((r) => [r, 0]));
      let edge = roots;
      for (let depth = 1; depth <= 3 && edge.length; depth++) {
        const next = [];
        for (const at of edge) for (const u of this.usedBy[at]) {
          if (!this.near.has(u)) { this.near.set(u, depth); next.push(u); }
        }
        edge = next;
      }
      this.roots = new Set(roots);
      for (const r of roots) for (const u of this.uses[r]) if (!this.near.has(u)) this.near.set(u, 9);
    }
    const ended = i < 0 && this.isolated;
    if (ended) this.isolated = false;
    this.keep();
    if (ended || (move && i >= 0)) this.aim();
  }

  lookAt(i) {
    const inside = [...this.roots].filter((r) => this.kind[r]);
    if (!inside.length) return;
    this.touchedCamera = true;
    // Take in what it is directly connected to, unless that is half the map.
    const linked = [...this.near].filter(([n, d]) => (d === 1 || d === 9) && this.kind[n]).map(([n]) => n);
    this.frameOn(linked.length <= 60 ? [...inside, ...linked] : inside, 70, 3.2);
  }

  /** Point the camera at what matters now, or leave it until that has been laid out. */
  aim() {
    this.follow = true;
    if (this.packing) return;
    if (this.selected >= 0 && !this.isolated) this.lookAt(this.selected); else this.fit();
  }

  fit(animate = true) {
    this.follow = true;
    const shown = this.kept ? [...this.kept.nodes].filter((i) => this.kind[i] && this.shown(i)) : [];
    this.frameOn(shown.length ? shown : this.cells, 30, 2.5, animate);
  }

  frameOn(list, pad, most, animate = true) {
    if (!list.length) return;
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (const i of list) {
      const r = this.goal.radius[i], x = this.goal.x[i], y = this.goal.y[i];
      x0 = Math.min(x0, x - r); x1 = Math.max(x1, x + r);
      y0 = Math.min(y0, y - r); y1 = Math.max(y1, y + r);
    }
    const inset = this.inset ?? { left: 0, right: 0, top: 0, bottom: 0 };
    const w = this.width - inset.left - inset.right, h = this.height - inset.top - inset.bottom;
    const scale = Math.min(most, w / (x1 - x0 + 2 * pad), h / (y1 - y0 + 2 * pad));
    const to = {
      scale,
      x: inset.left + w / 2 - ((x0 + x1) / 2) * scale,
      y: inset.top + h / 2 - ((y0 + y1) / 2) * scale,
    };
    if (animate && !this.reduced) this.target = to; else { this.camera = to; this.target = null; }
    this.dirty = true;
  }

  zoom(factor, cx = this.width / 2, cy = this.height / 2) {
    const c = this.camera, scale = Math.min(12, Math.max(0.03, c.scale * factor)), k = scale / c.scale;
    this.camera = { scale, x: cx - (cx - c.x) * k, y: cy - (cy - c.y) * k };
    this.target = null;
    this.touchedCamera = true; this.follow = false;
    this.dirty = true;
  }

  pick(sx, sy) {
    const { x, y, scale } = this.camera;
    const wx = (sx - x) / scale, wy = (sy - y) / scale;
    let best = -1, distance = Infinity, cell = -1;
    for (let i = 0; i < this.kind.length; i++) {
      if (!this.kind[i] || !this.shown(i)) continue;
      const d = Math.hypot(this.x[i] - wx, this.y[i] - wy);
      if (this.kind[i] === 1) { if (d < this.radius[i]) cell = i; continue; }
      const reach = Math.max(this.radius[i] + 2, 7 / scale);
      if (d < reach && d < distance) { best = i; distance = d; }
    }
    return best >= 0 ? best : cell;
  }

  exists(i) {
    const born = this.map.nodes[i].born;
    return born == null || born <= this.time;
  }

  shown(i) {
    return this.exists(i) && (!this.kept || this.kept.nodes.has(i)) && (!this.placed || this.placed.has(i));
  }

  listen() {
    const el = this.labelCanvas;
    const at = (e) => { const r = el.getBoundingClientRect(); return [e.clientX - r.left, e.clientY - r.top]; };
    const down = new Map();
    let moved = 0, spread = 0;
    el.addEventListener("pointerdown", (e) => {
      el.setPointerCapture(e.pointerId);
      down.set(e.pointerId, at(e));
      moved = 0; spread = 0;
    });
    el.addEventListener("pointermove", (e) => {
      const p = at(e);
      if (!down.has(e.pointerId)) {
        const i = this.map ? this.pick(...p) : -1;
        if (i !== this.hovered) { this.hovered = i; this.dirty = true; }
        el.style.cursor = i >= 0 ? "pointer" : "grab";
        this.onHover(i, p);
        return;
      }
      const old = down.get(e.pointerId);
      down.set(e.pointerId, p);
      if (down.size === 2) {
        const [a, b] = [...down.values()], d = Math.hypot(a[0] - b[0], a[1] - b[1]);
        if (spread) this.zoom(d / spread, (a[0] + b[0]) / 2, (a[1] + b[1]) / 2);
        spread = d; moved = 99;
        return;
      }
      moved += Math.abs(p[0] - old[0]) + Math.abs(p[1] - old[1]);
      if (moved > 4) {
        this.camera.x += p[0] - old[0]; this.camera.y += p[1] - old[1];
        this.target = null; this.touchedCamera = true; this.follow = false; this.dirty = true;
        this.onHover(-1, p);
      }
    });
    const up = (e) => {
      if (down.delete(e.pointerId) && moved <= 4 && e.type === "pointerup" && this.map) {
        const i = this.pick(...at(e));
        this.onSelect(i >= 0 ? this.map.nodes[i].id : null);
      }
    };
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
    el.addEventListener("pointerleave", () => { this.hovered = -1; this.onHover(-1, [0, 0]); this.dirty = true; });
    el.addEventListener("wheel", (e) => {
      e.preventDefault();
      this.zoom(Math.exp(-e.deltaY * (e.deltaMode ? 0.05 : 0.0016)), ...at(e));
    }, { passive: false });
  }

  // ---- drawing ----

  resize() {
    const box = this.glCanvas.parentElement.getBoundingClientRect();
    if (!box.width || !box.height) return;
    const first = !this.width;
    // What is in the middle stays there.
    if (!first) { this.camera.x += (box.width - this.width) / 2; this.camera.y += (box.height - this.height) / 2; this.target = null; }
    this.ratio = Math.min(devicePixelRatio || 1, 2);
    this.width = box.width; this.height = box.height;
    for (const c of [this.glCanvas, this.labelCanvas]) {
      c.width = Math.round(box.width * this.ratio); c.height = Math.round(box.height * this.ratio);
    }
    if (this.map && (first || !this.touchedCamera)) this.fit(false);
    this.dirty = true;
  }

  setup() {
    const gl = this.gl;
    const program = (vs, fs) => {
      const p = gl.createProgram();
      for (const [type, source] of [[gl.VERTEX_SHADER, vs], [gl.FRAGMENT_SHADER, fs]]) {
        const s = gl.createShader(type);
        gl.shaderSource(s, source); gl.compileShader(s); gl.attachShader(p, s);
        if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
      }
      gl.linkProgram(p);
      const at = (name) => gl.getUniformLocation(p, name);
      return { p, view: at("view"), size: at("size"), ratio: at("ratio"), clock: at("clock"), focus: at("focus"), motion: at("motion"), faint: at("faint") };
    };
    const array = (shape, sizes) => {
      const vao = gl.createVertexArray(), base = gl.createBuffer(), data = gl.createBuffer();
      gl.bindVertexArray(vao);
      gl.bindBuffer(gl.ARRAY_BUFFER, base);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(shape), gl.STATIC_DRAW);
      gl.enableVertexAttribArray(0);
      gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
      gl.bindBuffer(gl.ARRAY_BUFFER, data);
      const stride = sizes.reduce((a, b) => a + b, 0) * 4;
      let offset = 0;
      sizes.forEach((s, i) => {
        gl.enableVertexAttribArray(i + 1);
        gl.vertexAttribPointer(i + 1, s, gl.FLOAT, false, stride, offset);
        gl.vertexAttribDivisor(i + 1, 1);
        offset += s * 4;
      });
      return { vao, data, count: 0 };
    };
    const strip = [];
    for (let i = 0; i <= 14; i++) strip.push(i / 14, -1, i / 14, 1);
    this.pointProgram = program(POINT_VS, POINT_FS);
    this.edgeProgram = program(EDGE_VS, EDGE_FS);
    this.points = array([-1, -1, 1, -1, -1, 1, 1, 1], [2, 4, 4]);
    this.lines = array(strip, [4, 4]);
    gl.enable(gl.BLEND);
    // Premultiplied. Colour with zero alpha adds light, which is what glow is.
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
  }

  upload(now) {
    const gl = this.gl, n = this.kind.length, focus = this.near;
    const lit = (i) => {
      if (!focus) return 1;
      if (this.kind[i] === 1) return focus.has(i) || this.litCells.has(i) ? 1 : 0;
      return focus.has(i) ? 1 : 0;
    };
    if (focus) {
      this.litCells = new Set();
      for (const i of focus.keys()) if (this.cellOf[i] >= 0) this.litCells.add(this.cellOf[i]);
    }
    const out = [];
    const put = (i) => {
      const cell = this.kind[i] === 1;
      const age = this.pulses.has(i) ? (now - this.pulses.get(i)) / 1000 : -1;
      const grow = i === this.selected || i === this.hovered ? 1.35 : 1;
      out.push(
        this.x[i], this.y[i],
        cell ? this.radius[i] : this.radius[i] * grow,
        (cell ? this.cellHeat[i] * 0.12 : this.ci[i]) * exposure, cell ? 0 : this.delta[i] * exposure,
        this.shown(i) ? 1 : 0,
        cell ? 0 : this.kind[i] === 3 ? 2 : 1, this.map.nodes[i].pending ? 1 : 0, lit(i), cell ? -1 : age,
      );
    };
    for (const c of this.cells) if (this.kind[c] === 1) put(c);
    for (let i = 0; i < n; i++) if (this.kind[i] > 1) put(i);
    // A file's own top-level code has no point of its own; ripple the cell's centre.
    gl.bindBuffer(gl.ARRAY_BUFFER, this.points.data);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(out), gl.DYNAMIC_DRAW);
    this.points.count = out.length / 10;

    const { edges } = this.map, rows = [];
    const heatOf = (i) => (this.kind[i] === 1 ? 0 : tone((this.ci[i] + this.delta[i]) * exposure));
    let list = this.drawn.filter((e) => { const [s, d] = edges[e]; return this.shown(s) && this.shown(d) && this.relevant(s, d); });
    if (list.length > this.edgeBudget) {
      const own = (i) => focus && (this.roots.has(edges[i][0]) || this.roots.has(edges[i][1]));
      list = list
        .sort((a, b) => own(b) - own(a) || heatOf(edges[b][1]) - heatOf(edges[a][1]) || a - b)
        .slice(0, this.edgeBudget);
    }
    for (const e of list) {
      const [s, d] = edges[e];
      const emphasis = !focus ? 0 : this.roots.has(d) ? 1 : this.roots.has(s) ? 2 : 0;
      if (this.cellOf[s] === this.cellOf[d] && (!emphasis || this.kind[s] === 1 || this.kind[d] === 1)) continue;
      rows.push(this.x[s], this.y[s], this.x[d], this.y[d], heatOf(d), emphasis, (e * 0.618) % 1, 1);
    }
    gl.bindBuffer(gl.ARRAY_BUFFER, this.lines.data);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(rows), gl.DYNAMIC_DRAW);
    this.lines.count = rows.length / 8;
  }

  frame(now) {
    requestAnimationFrame(this.frame);
    if (!this.map || !this.width || document.hidden || this.paused) return;
    if (this.target) {
      const c = this.camera, t = this.target, k = 0.14;
      c.x += (t.x - c.x) * k; c.y += (t.y - c.y) * k; c.scale += (t.scale - c.scale) * k;
      if (Math.abs(t.scale - c.scale) < t.scale * 0.002 && Math.hypot(t.x - c.x, t.y - c.y) < 0.4) this.target = null;
      this.moved = true;
    }
    if (this.moving) this.move();
    for (const [i, at] of this.pulses) if (now - at > PULSE_SECONDS * 1000) this.pulses.delete(i);
    const animated = !this.reduced || this.pulses.size;
    if (!this.dirty && !this.moved && !animated) return;
    if (this.dirty || this.pulses.size) this.upload(now);

    const gl = this.gl, { x, y, scale } = this.camera, r = this.ratio;
    gl.viewport(0, 0, this.glCanvas.width, this.glCanvas.height);
    gl.clearColor(0.063, 0.055, 0.051, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    const use = (program) => {
      gl.useProgram(program.p);
      gl.uniform4f(program.view, x * r, y * r, scale * r, 0);
      gl.uniform2f(program.size, this.glCanvas.width, this.glCanvas.height);
    };
    const cells = this.cells.reduce((a, c) => a + (this.kind[c] === 1), 0);
    use(this.pointProgram);
    gl.bindVertexArray(this.points.vao);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, cells);
    use(this.edgeProgram);
    gl.uniform1f(this.edgeProgram.ratio, r * Math.min(1.1, 0.45 + scale * 0.5));
    gl.uniform1f(this.edgeProgram.clock, (now / 1000) % 1000);
    gl.uniform1f(this.edgeProgram.focus, this.near ? 1 : 0);
    gl.uniform1f(this.edgeProgram.faint, this.kept ? 3 : Math.min(1, Math.max(0.3, 2500 / this.lines.count)));
    gl.uniform1f(this.edgeProgram.motion, this.reduced ? 0 : 1);
    gl.bindVertexArray(this.lines.vao);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 30, this.lines.count);
    use(this.pointProgram);
    gl.bindVertexArray(this.points.vao);
    this.offsetInstances(cells);
    gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, this.points.count - cells);
    this.offsetInstances(0);
    if (this.dirty || this.moved || this.lastScale !== scale || this.lastX !== x || this.lastY !== y) this.write();
    [this.lastScale, this.lastX, this.lastY] = [scale, x, y];
    this.dirty = this.moved = false;
  }

  /** WebGL 2 has no base instance, so move the attribute pointers instead. */
  offsetInstances(first) {
    const gl = this.gl;
    gl.bindBuffer(gl.ARRAY_BUFFER, this.points.data);
    [[1, 2, 0], [2, 4, 8], [3, 4, 24]].forEach(([at, size, offset]) =>
      gl.vertexAttribPointer(at, size, gl.FLOAT, false, 40, first * 40 + offset));
  }

  /** Text, most important first, skipping whatever would overlap. */
  write() {
    const c = this.text, { x, y, scale } = this.camera, { nodes } = this.map;
    c.setTransform(this.ratio, 0, 0, this.ratio, 0, 0);
    c.clearRect(0, 0, this.width, this.height);
    c.textBaseline = "middle";
    c.lineJoin = "round";
    const taken = [];
    const put = (text, wx, wy, { font, color, dy = 0, center = true, force = false }) => {
      const sx = wx * scale + x, sy = wy * scale + y + dy;
      if (sx < -80 || sy < -20 || sx > this.width + 80 || sy > this.height + 20) return;
      c.font = font;
      const w = c.measureText(text).width, h = parseInt(font.match(/(\d+)px/)[1], 10) + 3;
      const box = [center ? sx - w / 2 : sx, sy - h / 2, w, h];
      if (!force && taken.some((b) => box[0] < b[0] + b[2] + 6 && b[0] < box[0] + box[2] + 6 && box[1] < b[1] + b[3] && b[1] < box[1] + box[3])) return;
      taken.push(box);
      c.strokeStyle = "rgb(16 14 13 / 0.85)"; c.lineWidth = 3;
      c.strokeText(text, box[0], sy);
      c.fillStyle = color;
      c.fillText(text, box[0], sy);
    };
    const mono = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace";
    const visible = (i) => this.kind[i] && this.shown(i) && (!this.near || this.near.has(i) || this.litCells?.has(i));

    for (const i of [this.hovered, this.selected]) {
      if (i >= 0 && this.kind[i]) {
        const below = this.kind[i] === 1 ? this.radius[i] * scale + 10 : -(this.radius[i] * scale + 11);
        put(nodes[i].name, this.x[i], this.y[i], { font: `600 13px ${mono}`, color: "#fff", dy: below, force: true });
      }
    }
    // Repositories, when there are several.
    const fused = nodes.filter((n) => n.kind === "repo").length > 1;
    if (fused && scale < 1.1 && !this.near) {
      const repos = new Map();
      for (const i of this.cells) {
        let p = i;
        while (nodes[p].parent != null) p = nodes[p].parent;
        if (nodes[p].kind !== "repo" || !this.shown(i)) continue;
        const g = repos.get(p) ?? [0, 0, 0], m = this.radius[i] ** 2;
        g[0] += this.x[i] * m; g[1] += this.y[i] * m; g[2] += m;
        repos.set(p, g);
      }
      for (const [p, g] of repos) put(nodes[p].name, g[0] / g[2], g[1] / g[2], { font: `700 22px system-ui, sans-serif`, color: "#fff" });
    }
    // Directories, when far enough out for them to be the unit of interest.
    if (scale < 1.1 && !this.near) {
      const groups = new Map();
      for (const i of this.cells) {
        const p = nodes[i].parent;
        if (p == null || !this.shown(i)) continue;
        const g = groups.get(p) ?? [0, 0, 0, Infinity];
        const m = this.radius[i] ** 2;
        g[0] += this.x[i] * m; g[1] += this.y[i] * m; g[2] += m;
        g[3] = Math.min(g[3], this.y[i] - this.radius[i]);
        groups.set(p, g);
      }
      for (const [p, g] of [...groups].sort((a, b) => b[1][2] - a[1][2]).slice(0, 40)) {
        if (fused && nodes[p].kind === "repo") continue;
        const path = nodes[p].kind === "repo" ? nodes[p].name : nodes[p].id.split(":").slice(1).join(":") + "/";
        put(path, g[0] / g[2], g[3], { font: `600 12px system-ui, sans-serif`, color: "#d9cfc4", dy: -10 });
      }
    }
    const hot = this.hottest(this.near ? 0 : 14);
    if (scale > 0.45) for (const h of hot) {
      if (this.kind[h.i] === 2) put(h.node.name, this.x[h.i], this.y[h.i], { font: `11px ${mono}`, color: ramp(Math.max(tone(h.heat * exposure), 0.55)), dy: -(this.radius[h.i] * scale + 9) });
    }
    if (scale > 0.7) for (const i of [...this.cells].sort((a, b) => this.radius[b] - this.radius[a])) {
      if (visible(i)) put(nodes[i].name, this.x[i], this.y[i], { font: `11px system-ui, sans-serif`, color: "#a89c90", dy: this.radius[i] * scale + 9 });
    }
    if (scale > 2.1 || this.near) for (let i = 0; i < nodes.length; i++) {
      if (this.kind[i] > 1 && visible(i)) put(nodes[i].name, this.x[i], this.y[i], { font: `10px ${mono}`, color: "#cfc5ba", dy: -(this.radius[i] * scale + 8) });
    }
  }
}

/** Where the k-th symbol of a file sits, and how large that makes the file. */
function spiral(k) {
  const r = SPACING * Math.sqrt(k + 0.4), angle = k * 2.399963;
  return [r * Math.cos(angle), r * Math.sin(angle)];
}
const cellRadius = (count) => SPACING * Math.sqrt(count + 0.8) + 4;

function hilbert(side, d) {
  let x = 0, y = 0;
  for (let s = 1; s < side; s *= 2) {
    const rx = 1 & (d >> 1), ry = 1 & (d ^ rx);
    if (!ry) { if (rx) { x = s - 1 - x; y = s - 1 - y; } [x, y] = [y, x]; }
    x += s * rx; y += s * ry;
    d >>= 2;
  }
  return [x, y];
}
