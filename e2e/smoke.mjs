// Drives the real binary with a real browser: builds a small repository, opens every page,
// commits while watching, then does the same against a static export.
// Usage: node smoke.mjs [path to cgraph] [directory for screenshots]

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { extname, join, resolve } from "node:path";
import { chromium } from "playwright";

const cgraph = resolve(process.argv[2] ?? "../target/debug/cgraph");
const shots = process.argv[3] && resolve(process.argv[3]);
const scratch = mkdtempSync(join(tmpdir(), "cgraph-e2e-"));
const repo = join(scratch, "shop");
let clock = 1_750_000_000;

const git = (...args) => execFileSync("git", ["-C", repo, ...args], {
  env: { ...process.env, GIT_AUTHOR_NAME: "Ana", GIT_AUTHOR_EMAIL: "ana@example.com", GIT_COMMITTER_NAME: "Ana", GIT_COMMITTER_EMAIL: "ana@example.com",
    GIT_AUTHOR_DATE: `@${clock} +0000`, GIT_COMMITTER_DATE: `@${clock} +0000`, GIT_CONFIG_GLOBAL: "/dev/null" },
});
const commit = (files, message) => {
  clock += 40_000;
  for (const [path, text] of Object.entries(files)) writeFileSync(join(repo, path), text);
  git("add", "-A");
  git("commit", "-qm", message);
};

mkdirSync(repo);
git("init", "-qb", "main");
commit({
  "price.py": "def total(items):\n    return sum(items)\n\ndef tax(x):\n    return x * 2\n",
  "cart.py": "from price import total, tax\n\ndef checkout(items):\n    return tax(total(items))\n",
  "main.go": "package main\n\nfunc main() { run() }\n\nfunc run() {}\n",
  "lib.rs": "pub struct Item;\nimpl Item { pub fn new() -> Item { Item } }\npub fn make() -> Item { Item::new() }\n",
}, "Open the shop");
commit({ "price.py": "def total(items):\n    return sum(items) + 1\n\ndef tax(x):\n    return x * 2\n" }, "<img src=x onerror=window.pwned=1>");
git("checkout", "-qb", "ana/discount");
commit({ "price.py": "def total(items):\n    return sum(items) + 1\n\ndef tax(x):\n    return x * 3\n\ndef discount(x):\n    return x - 1\n" }, "Add a discount");
git("checkout", "-q", "main");
git("checkout", "-qb", "ben/vat");
commit({ "price.py": "def total(items):\n    return sum(items) + 1\n\ndef tax(x):\n    return x * 1.2\n" }, "Use VAT");
git("checkout", "-q", "main");

// Three services in one repository: the page calls the cart and pay, and both use money.
const market = join(scratch, "market");
const deployment = (name, env = "") => `apiVersion: apps/v1\nkind: Deployment\nmetadata: {name: ${name}}\nspec:\n  template:\n    metadata: {labels: {app: ${name}}}\n    spec: {containers: [{name: c, image: market/${name}, env: [${env}]}]}\n---\napiVersion: v1\nkind: Service\nmetadata: {name: ${name}}\nspec: {selector: {app: ${name}}}\n`;
mkdirSync(market);
execFileSync("git", ["init", "-qb", "main", market]);
for (const [path, text] of Object.entries({
  "go.mod": "module ex.com/market\n",
  "web/package.json": '{"name": "web", "description": "The shop <b>window</b>", "main": "index.js"}',
  "web/index.js": "import { load } from './load.js';\nload(process.env.CART_ADDR);\n",
  "web/load.js": "export const load = (at) => fetch(at);\n",
  "web/Dockerfile": "FROM node\nCOPY . .\n",
  "cart/README.md": "# Cart\n\nKeeps what somebody is about to buy.\n",
  "cart/main.go": 'package main\n\nimport "ex.com/market/lib/money"\n\nfunc main() { money.Add() }\n',
  "cart/Dockerfile": "FROM golang\nCOPY . .\n",
  "pay/main.go": 'package main\n\nimport "ex.com/market/lib/money"\n\nfunc main() { money.Add() }\n',
  "pay/Dockerfile": "FROM golang\nCOPY . .\n",
  "lib/money/money.go": "package money\n\nfunc Add() {}\n",
  "k8s/all.yaml": [deployment("web", "{name: CART_ADDR, value: 'cart:80'}"), deployment("cart", "{name: CACHE, value: 'redis://cache:6379'}"), deployment("pay")].join("---\n"),
})) {
  mkdirSync(join(market, path, ".."), { recursive: true });
  writeFileSync(join(market, path), text);
}
execFileSync("git", ["-C", market, "add", "-A"]);
execFileSync("git", ["-C", market, "-c", "user.name=Ana", "-c", "user.email=ana@example.com", "commit", "-qm", "Open the market"]);

const browser = await chromium.launch(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {});
let server, files;

async function open(base, size = { width: 1360, height: 850 }, options = {}) {
  const page = await browser.newPage({ viewport: size, ...options });
  page.problems = [];
  page.on("pageerror", (e) => page.problems.push(e.message));
  page.on("console", (m) => { if (m.type() === "error") page.problems.push(m.text()); });
  await page.goto(base);
  return page;
}
const shot = async (page, name) => { if (shots) await page.screenshot({ path: join(shots, `${name}.png`) }); };

async function tour(base, name) {
  const page = await open(`${base}#/map`);
  await page.waitForFunction(() => window.cgraph?.settled && document.querySelectorAll(".rank li").length > 0);
  const lit = await page.evaluate(() => {
    // The frame has to be read in the same task that draws it.
    const g = window.cgraph, gl = g.gl, w = g.glCanvas.width, h = g.glCanvas.height;
    g.dirty = true; g.frame(performance.now());
    const px = new Uint8Array(w * h * 4);
    gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, px);
    let n = 0;
    for (let i = 0; i < px.length; i += 4) n += px[i] > 60;
    return n;
  });
  assert.ok(lit > 500, `the map drew only ${lit} bright pixels`);
  await shot(page, `${name}-map`);
  assert.equal(await page.getByLabel("Half-life").count(), name === "static" ? 0 : 1);

  const drawn = () => page.evaluate(() => { const g = window.cgraph; return g.map.nodes.filter((_, i) => g.kind[i] === 2 && g.shown(i)).map((n) => n.name).sort(); });
  const all = await drawn();
  await page.getByRole("button", { name: "Unlanded" }).click();
  await page.getByLabel("Only hot").check();
  await page.locator("#focus").waitFor();
  assert.deepEqual(await drawn(), ["discount", "tax"], "only what the two branches change");
  await page.getByRole("button", { name: "All branches" }).click();
  await shot(page, `${name}-hot`);
  await page.locator("#map").click({ position: { x: 5, y: 400 } });
  await page.keyboard.press("h");
  assert.deepEqual(await drawn(), all);

  await page.locator("#search").fill("tax");
  await page.locator("#found li").first().waitFor();
  await page.keyboard.press("Enter");
  await page.getByRole("heading", { name: "tax", exact: true }).waitFor();
  await page.getByRole("heading", { name: /^Used by/ }).waitFor();
  assert.match(await page.locator("#panel").innerText(), /checkout/);
  assert.match(await page.locator("#panel").innerText(), /ana\/discount/);
  const still = () => page.waitForFunction(() => { const g = window.cgraph; return !g.packing && !g.moving && !g.target; });
  // How far apart what is drawn lies, and where everything is.
  const spread = () => page.evaluate(() => { const g = window.cgraph, at = [...g.kind.keys()].filter((i) => g.kind[i] === 2 && g.shown(i)); const w = (v) => Math.max(...at.map((i) => v[i])) - Math.min(...at.map((i) => v[i])); return Math.hypot(w(g.x), w(g.y)); });
  const places = () => page.evaluate(() => [...window.cgraph.x, ...window.cgraph.y, ...window.cgraph.radius]);
  await still();
  const whole = await places(), wide = await spread();
  await page.getByRole("button", { name: "Focus" }).click();
  await still();
  assert.ok(await spread() < wide, "what is left moves together");
  assert.deepEqual(await drawn(), ["checkout", "tax"], "itself and its one caller");
  await page.locator("#panel").getByRole("link", { name: "checkout" }).click();
  await page.getByRole("heading", { name: "checkout", exact: true }).waitFor();
  await still();
  assert.deepEqual(await drawn(), ["checkout", "tax", "total"], "the focus moves with the selection");
  await page.keyboard.press("o");
  await still();
  assert.deepEqual(await drawn(), all);
  assert.deepEqual(await places(), whole, "and back to where it was");
  await page.keyboard.press("o");
  if (name === "live") {
    await page.getByRole("button", { name: "Show source" }).click();
    await page.locator(".source .keyword").first().waitFor();
    assert.match(await page.locator(".source").innerText(), /def checkout\(items\):\s+\d+\s+return tax\(total\(items\)\)/);
    assert.deepEqual(await page.locator(".source .function").allInnerTexts(), ["checkout", "tax", "total"]);
  }
  const panel = async () => (await page.locator("#panel").boundingBox()).width;
  const edge = await page.locator("#grip").boundingBox();
  await page.mouse.move(edge.x + 4, 400);
  await page.mouse.down();
  await page.mouse.move(edge.x - 196, 400, { steps: 4 });
  await page.mouse.up();
  assert.ok(Math.abs(await panel() - 560) < 6, `the panel is ${await panel()} wide`);
  await page.reload();
  await page.getByRole("heading", { name: "checkout", exact: true }).waitFor();
  assert.ok(Math.abs(await panel() - 560) < 6, "its width is remembered");
  await page.locator("#grip").dblclick();
  assert.equal(await panel(), 360);
  await page.waitForFunction(() => window.cgraph?.settled);
  await page.keyboard.press("Escape");
  await page.locator(".rank li").first().waitFor();
  assert.deepEqual(await drawn(), all);
  await shot(page, `${name}-detail`);

  await page.getByRole("link", { name: "Hot", exact: true }).click();
  await page.locator("tbody tr").first().waitFor();
  await page.getByRole("button", { name: "Unlanded" }).click();
  await page.waitForFunction(() => /tax|discount/.test(document.querySelector("tbody tr")?.innerText));
  await page.getByLabel("Filter by path or name").fill("zzz");
  await page.getByText("Nothing matches").or(page.getByText("Every branch has landed")).waitFor();

  await page.getByRole("link", { name: "Branches" }).click();
  await page.getByRole("heading", { name: "Changed on several branches" }).waitFor();
  assert.match(await page.locator("#page").innerText(), /ben\/vat/);
  await page.getByRole("link", { name: "Flow" }).click();
  await page.locator(".tile").nth(3).waitFor();
  assert.equal(await page.evaluate(() => window.pwned), undefined, "a commit message ran as markup");
  assert.deepEqual(page.problems, []);
  await page.close();
}

/** From the first screen into one system and back. */
async function systems(base, name) {
  const page = await open(base);
  const box = (label) => page.locator("#boxes a.box", { has: page.locator("text.name", { hasText: new RegExp(`^${label}$`) }) });
  await box("web").waitFor();
  await shot(page, `${name}-systems`);
  const top = (label) => page.waitForFunction((l) => [...document.querySelectorAll("#boxes a.box")].find((b) => b.querySelector(".name").textContent === l)?.getBoundingClientRect().top, label).then((h) => h.jsonValue());
  assert.ok(await top("web") < await top("cart"), "whoever uses something is above it");
  await box("cart").click();
  await page.getByRole("heading", { name: "cart", exact: true }).waitFor();
  const panel = page.locator("#panel");
  assert.match(await panel.innerText(), /Keeps what somebody is about to buy\.\s+cart\/README\.md/);
  assert.match(await panel.innerText(), /Is reached by, in configuration \(1\)\s+web/);
  await panel.locator("summary", { hasText: "web" }).click({ position: { x: 4, y: 10 } });
  await panel.getByText(/CART_ADDR.*k8s\/all\.yaml/).waitFor();
  await page.keyboard.press("Escape");
  await page.getByRole("heading", { name: /systems$/ }).waitFor();
  await box("web").focus();
  await page.keyboard.press("Enter");
  await page.getByText("The shop <b>window</b>").first().waitFor();
  await panel.getByRole("link", { name: "Look inside" }).click();
  await box("load.js").waitFor();
  assert.equal(await page.locator("#boxes .wire").count(), 1, "index.js imports load.js");
  await page.keyboard.press("Escape");
  await box("cart").waitFor();
  await page.getByRole("link", { name: "Where to start reading" }).click();
  await page.getByRole("heading", { name: "Read in this order" }).waitFor();
  assert.match(await page.locator("#page").innerText(), /cart\/main\.go\s+it starts here/);
  await shot(page, `${name}-brief`);
  await page.locator(".reading").getByRole("link", { name: "cart", exact: true }).click();
  await page.locator("#panel").getByText("Keeps what somebody is about to buy.").waitFor();
  await page.locator("#search").fill("web");
  await page.locator("#found li").first().getByText("system", { exact: true }).waitFor();
  await page.keyboard.press("Enter");
  await box("load.js").waitFor();
  assert.deepEqual(page.problems, []);
  await page.close();
}

try {
  // Live, from nothing: the systems are there while the first index is made.
  {
    const one = spawn(cgraph, ["-C", market, "serve", "--port", "0"], { stdio: ["ignore", "pipe", "inherit"] });
    try {
      const base = await new Promise((done, fail) => {
        one.on("exit", (code) => fail(new Error(`serve exited with ${code}`)));
        one.stdout.on("data", (d) => { const m = /http:\/\/[^\s]+/.exec(d); if (m) done(m[0]); });
      });
      await systems(base, "live");
      const page = await open(`${base}/#/map`);
      await page.waitForFunction(() => window.cgraph?.map.nodes.length > 0);
      await page.close();
    } finally { one.kill(); }
  }

  // Live.
  server = spawn(cgraph, ["-C", repo, "serve", "--port", "0"], { stdio: ["ignore", "pipe", "inherit"] });
  const base = await new Promise((done, fail) => {
    server.on("exit", (code) => fail(new Error(`serve exited with ${code}`)));
    server.stdout.on("data", (d) => { const m = /http:\/\/[^\s]+/.exec(d); if (m) done(m[0]); });
  });
  await tour(base, "live");

  const page = await open(`${base}/#/map`);
  await page.waitForFunction(() => window.cgraph?.settled);
  commit({ "cart.py": "from price import total, tax\n\ndef checkout(items):\n    return tax(total(items)) + 0\n" }, "Round");
  await page.waitForFunction(() => [...window.cgraph.pulses.keys()].some((i) => window.cgraph.map.nodes[i].name === "checkout"), null, { polling: 50 });
  // With only that change still warm, "only hot" is that function and the two it calls.
  await page.getByRole("button", { name: "Trunk" }).click();
  await page.evaluate(() => window.cgraph.setHalfLife(0.01));
  await page.getByLabel("Only hot").check();
  const left = await page.evaluate(() => { const g = window.cgraph; return g.map.nodes.filter((_, i) => g.kind[i] === 2 && g.shown(i)).map((n) => n.name).sort(); });
  assert.deepEqual(left, ["checkout", "tax", "total"]);
  assert.deepEqual(page.problems, []);
  await page.close();

  // A commit that lands after the page has its data but before it hears any news.
  const late = await browser.newPage();
  await late.route("**/api/events", async (route) => {
    const before = (await (await fetch(`${base}/api/overview`)).json()).generated_from[0].commits;
    commit({ "late.py": "def late():\n    return 1\n" }, "Slip in");
    while ((await (await fetch(`${base}/api/overview`)).json()).generated_from[0].commits === before) await new Promise((r) => setTimeout(r, 100));
    await route.continue();
  });
  await late.goto(base);
  await late.waitForFunction(() => window.cgraph?.map.nodes.some((n) => n.name === "late"));
  await late.close();

  // The connection drops while a refresh is loading: it has to be tried again without news.
  const flaky = await browser.newPage();
  await flaky.goto(base);
  await flaky.waitForFunction(() => window.cgraph?.settled && document.getElementById("live").className === "on");
  let dropped = 0;
  await flaky.route("**/api/map", (route) => (dropped++ ? route.continue() : route.abort()));
  commit({ "again.py": "def again():\n    return 1\n" }, "Drop out");
  await flaky.waitForFunction(() => window.cgraph.map.nodes.some((n) => n.name === "again"));
  await flaky.waitForFunction(() => document.getElementById("live").className === "on");
  assert.equal(dropped, 2);
  await flaky.close();

  // Answers that arrive after the question has changed.
  const slow = await browser.newPage();
  const held = [];
  const hold = (route) => new Promise((done) => held.push(async () => { await route.continue(); done(); }));
  const release = async (path) => { const answered = slow.waitForResponse(path); await held.shift()(); await (await answered).finished(); await slow.waitForTimeout(100); };
  const until = async (n) => { while (held.length < n) await slow.waitForTimeout(20); };
  await slow.goto(`${base}/#/hot`);
  await slow.locator("tbody tr").first().waitFor();
  await slow.route("**/api/hot?*q=checkout*", hold);
  await slow.getByLabel("Filter by path or name").fill("checkout");
  await until(1);
  await slow.getByLabel("Filter by path or name").fill("tax");
  await slow.waitForFunction(() => { const rows = [...document.querySelectorAll("tbody tr")]; return rows.length && rows.every((r) => /tax/.test(r.innerText)); });
  await release(/api\/hot\?.*q=checkout/);
  assert.match(await slow.locator("tbody").innerText(), /tax/, "an old filter's answer replaced a newer one");
  await slow.route("**/api/{contention,reverts}*", hold);
  for (const [name, path] of [["Branches", /api\/contention/], ["Flow", /api\/reverts/]]) {
    await slow.getByRole("link", { name }).click();
    await until(1);
    await slow.getByRole("link", { name: "Hot", exact: true }).click();
    await slow.locator("tbody tr").first().waitFor();
    await release(path);
    assert.equal(await slow.locator("#page h1").innerText(), "Hot", `${name} took over the page that was opened after it`);
  }
  await slow.route("**/api/search*", hold);
  await slow.locator("#search").fill("tax");
  await until(1);
  await slow.keyboard.press("Escape");
  await release(/api\/search/);
  assert.ok(await slow.locator("#found").isHidden(), "a search that was left opened itself again");
  await slow.close();

  const small = await open(`${base}/#/map`, { width: 390, height: 780 });
  await small.locator(".rank li").first().waitFor();
  assert.ok(await small.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "the page scrolls sideways on a phone");
  await shot(small, "phone");
  await small.close();

  // Without WebGL the rest still has to work.
  const plain = await browser.newPage();
  await plain.addInitScript(() => { const get = HTMLCanvasElement.prototype.getContext; HTMLCanvasElement.prototype.getContext = function (kind, ...a) { return kind === "webgl2" ? null : get.call(this, kind, ...a); }; });
  await plain.goto(`${base}/#/map`);
  await plain.getByText("WebGL 2 is not available").waitFor();
  await plain.getByRole("link", { name: "Hot", exact: true }).click();
  await plain.locator("tbody tr").first().waitFor();
  await plain.close();

  // Static, under a sub-path as on a project site.
  const out = join(scratch, "export");
  execFileSync(cgraph, ["-C", repo, "export", out]);
  const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".json": "application/json" };
  files = createServer((q, r) => {
    const path = new URL(q.url, "http://x").pathname.replace(/^\/demo\//, "/").replace(/\/$/, "/index.html");
    try {
      const body = readFileSync(join(out, path));
      r.writeHead(200, { "content-type": types[extname(path)] ?? "application/octet-stream" }).end(body);
    } catch { r.writeHead(404).end(); }
  });
  await new Promise((done) => files.listen(0, "127.0.0.1", done));
  await tour(`http://127.0.0.1:${files.address().port}/demo/`, "static");
  rmSync(out, { recursive: true });
  execFileSync(cgraph, ["-C", market, "export", out]);
  await systems(`http://127.0.0.1:${files.address().port}/demo/`, "static-");
  console.log("ok");
} finally {
  await browser.close();
  files?.close();
  server?.kill();
  rmSync(scratch, { recursive: true, force: true });
}
