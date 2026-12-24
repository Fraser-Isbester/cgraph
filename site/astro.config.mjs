import { site } from "labs/theme";
import { defineConfig } from "astro/config";

export default defineConfig(
  site("cgraph", {
    sidebar: [
      { label: "Use it", items: ["start", "interface", "agents", "fused"] },
      { label: "Understand it", items: ["heat", "content", "flow", "design"] },
      { label: "Look it up", items: ["cli"] },
    ],
  }),
);
