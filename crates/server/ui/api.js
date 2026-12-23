// Where data comes from: a running server, or files written by `cgraph export`.

const isStatic = document.documentElement.hasAttribute("data-static");

// The oldest index anything on the page came from.
let loaded = Infinity;

async function get(url) {
  const response = await fetch(url);
  const generation = response.headers.get("x-cgraph-generation");
  if (generation !== null) loaded = Math.min(loaded, Number(generation));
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
  /** Calls back whenever the index is not the one last shown; reports connection state. */
  follow(onTick, onState) {
    const events = new EventSource("api/events");
    let seen = null;
    events.onopen = () => onState(true);
    events.onerror = () => onState(false);
    events.onmessage = (e) => {
      const tick = JSON.parse(e.data);
      // The first event says where things stand, which may be past what the page loaded.
      if (tick.generation !== (seen ?? loaded)) onTick(tick);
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
    const at = (await file("ids")).indexOf(id);
    if (at < 0) throw new Error("This export has no details for that node.");
    return (await file(`detail-${Math.floor(at / SHARD)}`))[id];
  },
  source: async () => { throw new Error("Source is not part of an export."); },
  async search(q) {
    const needle = q.toLowerCase();
    const hits = (await file("ids")).filter((id) => id.toLowerCase().includes(needle));
    const name = (id) => id.toLowerCase().split(/::|\//).pop();
    const rank = (id) => (name(id) === needle ? 0 : name(id).includes(needle) ? 1 : 2);
    return hits.sort((a, b) => rank(a) - rank(b) || a.length - b.length).slice(0, 12);
  },
  timeline: () => file("timeline"),
  contention: () => file("contention"),
  coupling: () => file("coupling"),
  reverts: () => file("reverts"),
  follow() {},
};

export const api = isStatic ? exported : live;
