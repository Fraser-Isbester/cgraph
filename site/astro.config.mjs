import starlight from "@astrojs/starlight";
import { defineConfig } from "astro/config";

const repo = "https://github.com/Fraser-Isbester/cgraph";

export default defineConfig({
  site: "https://fraser-isbester.github.io",
  base: "/cgraph",
  trailingSlash: "always",
  integrations: [
    starlight({
      title: "cgraph",
      logo: { src: "./src/assets/icon.svg", alt: "" },
      favicon: "/favicon.svg",
      social: [{ icon: "github", label: "GitHub", href: repo }],
      editLink: { baseUrl: `${repo}/edit/main/site/` },
      customCss: ["./src/styles/docs.css"],
      sidebar: [
        { label: "Use it", items: ["start", "interface", "agents", "fused", "cli"] },
        { label: "Understand it", items: ["heat", "content", "flow", "design"] },
      ],
    }),
  ],
});
