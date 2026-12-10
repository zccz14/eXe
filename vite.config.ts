import { cloudflare } from "@cloudflare/vite-plugin";
import { defineConfig } from "vite";

// The console SPA is built by `console/` into `console/dist`. Exposing that
// directory as `publicDir` lets `@cloudflare/vite-plugin` bundle the Worker
// entrypoint and copy the built console assets into `.cloudflare/output/v1/`.
export default defineConfig({
  plugins: [cloudflare()],
  publicDir: "console/dist",
  server: {
    port: 8787,
    host: "127.0.0.1",
  },
});
