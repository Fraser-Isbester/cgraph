// Takes the site's screenshots from the real program, on cgraph's own published history.
// Usage: node screenshots.mjs [path to cgraph]
// Run it after the interface changes, and commit the images.

import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const cgraph = resolve(process.argv[2] ?? "../target/debug/cgraph");
const out = fileURLToPath(new URL("../site/src/assets/", import.meta.url));
const scratch = mkdtempSync(join(tmpdir(), "cgraph-shots-"));
const repo = join(scratch, "cgraph");

let server, browser;
try {
  // A fresh clone of the default branch: nothing from this checkout, its branches or its index.
  execFileSync("git", ["clone", "-q", "--single-branch", "https://github.com/Fraser-Isbester/cgraph", repo]);
  server = spawn(cgraph, ["-C", repo, "serve", "--port", "0"], { stdio: ["ignore", "pipe", "inherit"] });
  const [line] = await once(server.stdout, "data");
  const url = String(line).match(/http:\S+/)[0];

  browser = await chromium.launch(process.env.CHROMIUM ? { executablePath: process.env.CHROMIUM } : {});
  const open = async (width, height, view = "map") => {
    const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 2 });
    await page.goto(new URL(`#/${view}`, url).href);
    await page.waitForTimeout(6000); // The layout has no "finished" signal; it settles well inside this.
    return page;
  };
  const save = (page, name) => page.screenshot({ path: join(out, `${name}.jpg`), type: "jpeg", quality: 88 });

  // Each size is the one it is shown at, so the text stays readable.
  await save(await open(1152, 740), "map");
  await save(await open(390, 620), "map-phone");
  await save(await open(960, 640, "systems"), "systems");
  const detail = await open(960, 640);
  await detail.getByText("Linker.go_module", { exact: true }).first().click();
  await detail.waitForTimeout(3000);
  await save(detail, "detail");
} finally {
  await browser?.close();
  server?.kill();
  rmSync(scratch, { recursive: true, force: true });
}
