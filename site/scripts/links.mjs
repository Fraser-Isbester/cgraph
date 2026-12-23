// Every internal link in the built site must lead to a file, and every fragment to an id.
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";

const dist = "dist", base = "/labs/cgraph";
const pages = readdirSync(dist, { recursive: true }).map(String).filter((f) => f.endsWith(".html") && !f.startsWith("demo"));
const broken = [];
for (const page of pages) {
  const from = new URL(`http://site${base}/${page.replaceAll("\\", "/").replace(/index\.html$/, "")}`);
  for (const [, link] of readFileSync(join(dist, page), "utf8").matchAll(/(?:href|src)="([^"]+)"/g)) {
    const url = new URL(link.replaceAll("&amp;", "&"), from);
    if (url.host !== "site") continue;
    let file = join(dist, decodeURIComponent(url.pathname.slice(base.length)));
    if (existsSync(file) && statSync(file).isDirectory()) file = join(file, "index.html");
    const ok = url.pathname.startsWith(base) && existsSync(file)
      && (!url.hash || url.hash.startsWith("#/") || url.hash === "#_top" || readFileSync(file, "utf8").includes(`id="${decodeURIComponent(url.hash.slice(1))}"`));
    if (!ok) broken.push(`${page}: ${link}`);
  }
}
if (broken.length) {
  console.error(`broken links:\n${broken.join("\n")}`);
  process.exit(1);
}
console.log(`${pages.length} pages, no broken links`);
