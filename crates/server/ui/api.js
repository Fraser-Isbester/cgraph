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
  brief: () => get("api/brief"),
  places: () => get("api/places"),
  systems: (id) => get(`api/systems?${new URLSearchParams({ id })}`),
  hot: (o) => get(`api/hot?${new URLSearchParams(o)}`),
  detail: (id, halfLife) => get(`api/detail?${new URLSearchParams({ id, half_life_days: halfLife })}`),
  source: (id, halfLife) => get(`api/source?${new URLSearchParams({ id, half_life_days: halfLife })}`),
  search: (q) => get(`api/search?${new URLSearchParams({ q, limit: 12 })}`),
  timeline: () => get("api/timeline"),
  contention: () => get("api/contention"),
  coupling: () => get("api/coupling?limit=60"),
  reverts: () => get("api/reverts?limit=60"),
  /**
   * Calls `show` whenever the index is not the one last shown, one call at a time, and again
   * until it succeeds. Reports whether the page is up to date with a server it can reach.
   */
  follow(show, onState, onIndexing) {
    const events = new EventSource("api/events");
    let shown = null, latest = null, busy = false;
    const report = (ok) => onState(ok && events.readyState === EventSource.OPEN);
    const catchUp = async () => {
      if (busy) return;
      busy = true;
      // The first event says where things stand, which may be past what the page loaded.
      for (let wait = 1000; latest.generation !== (shown ?? loaded);) {
        const tick = latest;
        try {
          await show(tick);
          shown = tick.generation;
          wait = 1000;
          report(true);
        } catch {
          report(false);
          await new Promise((done) => setTimeout(done, wait));
          wait = Math.min(wait * 2, 30_000);
        }
      }
      busy = false;
    };
    events.addEventListener("indexing", (e) => onIndexing(JSON.parse(e.data)));
    events.onopen = () => report(!busy);
    events.onerror = () => report(false);
    events.onmessage = (e) => { latest = JSON.parse(e.data); catchUp(); };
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
  async brief() {
    const brief = await file("brief");
    if (!brief) throw new Error("The repositories were not there when this was exported, so it has no brief.");
    return brief;
  },
  places: () => file("places"),
  async systems(id) {
    const at = (await file("systems-ids")).indexOf(id);
    if (at < 0) throw new Error(id ? "This export does not go that deep. A live server does." : "The repositories were not there when this was exported, so it has no systems.");
    return (await file(`systems-${Math.floor(at / SHARD)}`))[id];
  },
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
