import { site } from "labs/theme";
import { defineConfig } from "astro/config";

export default defineConfig(
  site("cgraph", {
    sidebar: [
      { label: "Guides", items: ["start", "interface", "agents", "fused"] },
      { label: "Concepts", items: ["heat", "content", "flow", "design"] },
      { label: "Reference", items: ["cli", "errors"] },
    ],
  }),
);
