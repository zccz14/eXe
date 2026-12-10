import { bindings, defineConfig, triggers } from "cf/config";

export default defineConfig({
  worker: {
    name: "exe",
    entrypoint: "./worker/src/index.ts",
    compatibilityDate: "2026-10-01",
    assets: {
      notFoundHandling: "single-page-application",
      // The installer paths are the worker's, not the SPA's: without them the
      // catch-all page answers `curl .../install.sh` with HTML.
      runWorkerFirst: [
        "/api/*",
        "/v1/*",
        "/download/*",
        "/install.sh",
        "/install.ps1",
      ],
    },
    env: {
      ASSETS: bindings.assets(),
      BLOBS: bindings.r2({ name: "exe-blobs" }),
      DB: bindings.d1({
        name: "exe",
        id: "0db45c1a-59da-4109-87fc-d025cf4d3aad",
      }),
      CONSOLE_ORIGINS: bindings.text("https://exe-console.pages.dev"),
      GITHUB_REPO: bindings.text("zccz14/eXe"),
    },
    domains: ["exe.ntnl.io"],
    triggers: [triggers.scheduled({ schedule: "*/15 * * * *" })],
    observability: { enabled: true },
  },
});
