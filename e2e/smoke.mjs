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
  const page = await open(base);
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

  await page.locator("#search").fill("tax");
  await page.locator("#found li").first().waitFor();
  await page.keyboard.press("Enter");
  await page.getByRole("heading", { name: "tax", exact: true }).waitFor();
  await page.getByRole("heading", { name: /^Used by/ }).waitFor();
  assert.match(await page.locator("#panel").innerText(), /checkout/);
  assert.match(await page.locator("#panel").innerText(), /ana\/discount/);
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

try {
  // Live.
  server = spawn(cgraph, ["-C", repo, "serve", "--port", "0"], { stdio: ["ignore", "pipe", "inherit"] });
  const base = await new Promise((done, fail) => {
    server.on("exit", (code) => fail(new Error(`serve exited with ${code}`)));
    server.stdout.on("data", (d) => { const m = /http:\/\/[^\s]+/.exec(d); if (m) done(m[0]); });
  });
  await tour(base, "live");

  const page = await open(base);
  await page.waitForFunction(() => window.cgraph?.settled);
  commit({ "cart.py": "from price import total, tax\n\ndef checkout(items):\n    return tax(total(items)) + 0\n" }, "Round");
  await page.waitForFunction(() => [...window.cgraph.pulses.keys()].some((i) => window.cgraph.map.nodes[i].name === "checkout"), null, { polling: 50 });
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

  const small = await open(base, { width: 390, height: 780 });
  await small.locator(".rank li").first().waitFor();
  assert.ok(await small.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "the page scrolls sideways on a phone");
  await shot(small, "phone");
  await small.close();

  // Without WebGL the rest still has to work.
  const plain = await browser.newPage();
  await plain.addInitScript(() => { const get = HTMLCanvasElement.prototype.getContext; HTMLCanvasElement.prototype.getContext = function (kind, ...a) { return kind === "webgl2" ? null : get.call(this, kind, ...a); }; });
  await plain.goto(base);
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
  console.log("ok");
} finally {
  await browser.close();
  files?.close();
  server?.kill();
  rmSync(scratch, { recursive: true, force: true });
}
