// Force layout for file cells, run in a worker.
//
// Only files are simulated. Symbols sit at fixed offsets inside their file, which keeps the
// problem small and the picture legible: a file is always one compact cell. There is no
// randomness, so the same code always produces the same map.

const THETA2 = 0.9;

onmessage = ({ data }) => {
  const { id, radius, chain, links, x, y, settled } = data;
  const n = radius.length;
  const vx = new Float32Array(n), vy = new Float32Array(n);
  const degree = new Float32Array(n);
  for (const [a, b] of links) { degree[a]++; degree[b]++; }

  // Files already placed barely move when a few are added.
  let alpha = settled ? 0.12 : 1;
  const steps = settled ? 90 : 320;
  const decay = 1 - Math.pow(0.004 / alpha, 1 / steps);

  for (let step = 0; step < steps; step++) {
    alpha *= 1 - decay;
    cohere(alpha);
    for (const [a, b, w] of links) {
      const dx = x[b] - x[a], dy = y[b] - y[a];
      const d = Math.hypot(dx, dy) || 1;
      const rest = radius[a] + radius[b] + 30;
      const pull = ((d - rest) / d) * alpha * Math.min(0.5, 0.12 + 0.05 * w) / Math.min(degree[a], degree[b]);
      const share = degree[a] / (degree[a] + degree[b]);
      vx[b] -= dx * pull * share; vy[b] -= dy * pull * share;
      vx[a] += dx * pull * (1 - share); vy[a] += dy * pull * (1 - share);
    }
    repel(alpha);
    for (let i = 0; i < n; i++) {
      vx[i] -= x[i] * 0.012 * alpha; vy[i] -= y[i] * 0.012 * alpha;
      vx[i] *= 0.62; vy[i] *= 0.62;
      x[i] += vx[i]; y[i] += vy[i];
    }
    separate();
    if (step % 8 === 0) postMessage({ id, x, y, done: false });
  }
  for (let i = 0; i < 12; i++) separate();
  postMessage({ id, x, y, done: true });

  // Files are drawn to the centre of each directory above them, the nearest most.
  function cohere(alpha) {
    const sums = new Map();
    for (let i = 0; i < n; i++) {
      for (const d of chain[i]) {
        let s = sums.get(d);
        if (!s) sums.set(d, (s = [0, 0, 0]));
        s[0] += x[i]; s[1] += y[i]; s[2]++;
      }
    }
    for (let i = 0; i < n; i++) {
      let k = 0.22 * alpha;
      for (const d of chain[i]) {
        const s = sums.get(d);
        vx[i] += (s[0] / s[2] - x[i]) * k;
        vy[i] += (s[1] / s[2] - y[i]) * k;
        k *= 0.5;
      }
    }
  }

  // Barnes-Hut repulsion, with a cell's area as its charge.
  function repel(alpha) {
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    for (let i = 0; i < n; i++) {
      x0 = Math.min(x0, x[i]); x1 = Math.max(x1, x[i]);
      y0 = Math.min(y0, y[i]); y1 = Math.max(y1, y[i]);
    }
    const size = Math.max(x1 - x0, y1 - y0, 1) * 1.001;
    const root = node(x0, y0, size);
    for (let i = 0; i < n; i++) insert(root, i, 0);
    for (let i = 0; i < n; i++) apply(root, i, alpha);
  }
  function node(cx, cy, size) { return { cx, cy, size, mx: 0, my: 0, m: 0, body: -1, kids: null }; }
  function charge(i) { return radius[i] * radius[i] * 0.9 + 60; }
  function insert(q, i, depth) {
    const m = charge(i);
    q.mx = (q.mx * q.m + x[i] * m) / (q.m + m);
    q.my = (q.my * q.m + y[i] * m) / (q.m + m);
    q.m += m;
    if (!q.kids && q.body < 0) { q.body = i; return; }
    if (depth > 24) return; // Coincident points: their mass is counted, that is enough.
    if (!q.kids) {
      q.kids = [null, null, null, null];
      const old = q.body;
      q.body = -1;
      down(q, old, depth);
    }
    down(q, i, depth);
  }
  function down(q, i, depth) {
    const half = q.size / 2;
    const right = x[i] >= q.cx + half ? 1 : 0, low = y[i] >= q.cy + half ? 1 : 0;
    const k = right + 2 * low;
    q.kids[k] ??= node(q.cx + right * half, q.cy + low * half, half);
    insert(q.kids[k], i, depth + 1);
  }
  function apply(q, i, alpha) {
    const dx = x[i] - q.mx, dy = y[i] - q.my;
    const d2 = dx * dx + dy * dy;
    if (q.body === i) return;
    if (!q.kids || q.size * q.size < THETA2 * d2) {
      const soft = Math.max(d2, 100);
      const k = (q.m * alpha * 0.55) / soft;
      const d = Math.sqrt(soft);
      vx[i] += (dx / d) * k * 6; vy[i] += (dy / d) * k * 6;
      return;
    }
    for (const kid of q.kids) if (kid) apply(kid, i, alpha);
  }

  // Push overlapping cells apart, looking only at neighbours in a grid.
  function separate() {
    let widest = 0;
    for (let i = 0; i < n; i++) widest = Math.max(widest, radius[i]);
    const cell = Math.max(widest * 2 + 8, 1);
    const grid = new Map();
    const key = (a, b) => a * 73856093 ^ b * 19349663;
    for (let i = 0; i < n; i++) {
      const k = key(Math.floor(x[i] / cell), Math.floor(y[i] / cell));
      const list = grid.get(k);
      if (list) list.push(i); else grid.set(k, [i]);
    }
    for (let i = 0; i < n; i++) {
      const gx = Math.floor(x[i] / cell), gy = Math.floor(y[i] / cell);
      for (let a = -1; a <= 1; a++) for (let b = -1; b <= 1; b++) {
        for (const j of grid.get(key(gx + a, gy + b)) ?? []) {
          if (j <= i) continue;
          let dx = x[j] - x[i], dy = y[j] - y[i];
          const want = radius[i] + radius[j] + 8;
          const d2 = dx * dx + dy * dy;
          if (d2 >= want * want) continue;
          if (d2 < 1e-6) { dx = 0.01 * (i + 1); dy = 0.01; }
          const d = Math.hypot(dx, dy);
          const push = (want - d) / d * 0.5;
          const mi = radius[j] ** 2 / (radius[i] ** 2 + radius[j] ** 2);
          x[i] -= dx * push * 2 * mi; y[i] -= dy * push * 2 * mi;
          x[j] += dx * push * 2 * (1 - mi); y[j] += dy * push * 2 * (1 - mi);
        }
      }
    }
  }
};
