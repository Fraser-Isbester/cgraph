// Export this repository's own index into public/demo, and capture the command output that
// the landing page quotes. Nothing on the site about a codebase is made up.
// Usage: node scripts/demo.mjs <path to cgraph>

import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { tmpdir } from "node:os";

const cgraph = resolve(process.argv[2] ?? "../target/release/cgraph");
const root = resolve("..");
const out = resolve("public/demo");
const scratch = mkdtempSync(join(tmpdir(), "cgraph-demo-"));
const db = join(scratch, "index.db");
try {
  rmSync(out, { recursive: true, force: true });
  execFileSync(cgraph, ["--db", db, "index", root, "--name", "cgraph"], { stdio: "inherit" });
  execFileSync(cgraph, ["--db", db, "--frozen", "export", out], { stdio: "inherit" });
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
