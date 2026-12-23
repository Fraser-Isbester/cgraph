// Where data comes from: a running server, or files written by `cgraph export`.

const isStatic = document.documentElement.hasAttribute("data-static");

async function get(url) {
  const response = await fetch(url);
  if (!response.ok) {
    const body = await response.json().catch(() => ({}));
    throw new Error(body.error ?? `${response.status} ${response.statusText}`);
  }
  return response.json();
}

const live = {
  isStatic: false,
  overview: (halfLife) => get(`api/overview?half_life_days=${halfLife}`),
  map: () => get("api/map"),
  hot: (o) => get(`api/hot?${new URLSearchParams(o)}`),
  detail: (id, halfLife) => get(`api/detail?${new URLSearchParams({ id, half_life_days: halfLife })}`),
  source: (id, halfLife) => get(`api/source?${new URLSearchParams({ id, half_life_days: halfLife })}`),
  search: (q) => get(`api/search?${new URLSearchParams({ q, limit: 12 })}`),
  timeline: () => get("api/timeline"),
  contention: () => get("api/contention"),
  coupling: () => get("api/coupling?limit=60"),
  reverts: () => get("api/reverts?limit=60"),
  /** Calls back on every publication after the first; reports connection state. */
  follow(onTick, onState) {
    const events = new EventSource("api/events");
    let seen = null;
    events.onopen = () => onState(true);
    events.onerror = () => onState(false);
    events.onmessage = (e) => {
      const tick = JSON.parse(e.data);
      if (seen !== null && tick.generation !== seen) onTick(tick);
      seen = tick.generation;
    };
  },
};

const SHARD = 40;
const once = new Map();
const file = (name) => {
  if (!once.has(name)) once.set(name, get(`data/${name}.json`));
  return once.get(name);
};

const exported = {
  isStatic: true,
  overview: () => file("overview"),
  map: () => file("map"),
  async hot({ lens, level, q, limit }) {
    const rows = await file(`hot-${lens}-${level}`);
    const needle = (q ?? "").toLowerCase();
    return rows.filter((r) => r.id.toLowerCase().includes(needle)).slice(0, limit);
  },
  async detail(id) {
    const { nodes } = await file("map");
    const at = nodes.findIndex((n) => n.id === id);
    if (at < 0) throw new Error("This export has no details for that node.");
    return (await file(`detail-${Math.floor(at / SHARD)}`))[id];
  },
  source: async () => { throw new Error("Source is not part of an export."); },
  async search(q) {
    const needle = q.toLowerCase();
    const { nodes } = await file("map");
    const hits = nodes.filter((n) => n.id.toLowerCase().includes(needle));
    const rank = (n) => (n.name.toLowerCase() === needle ? 0 : n.name.toLowerCase().includes(needle) ? 1 : 2);
    return hits.sort((a, b) => rank(a) - rank(b) || a.id.length - b.id.length).slice(0, 12).map((n) => n.id);
  },
  timeline: () => file("timeline"),
  contention: () => file("contention"),
  coupling: () => file("coupling"),
  reverts: () => file("reverts"),
  follow() {},
};

export const api = isStatic ? exported : live;
