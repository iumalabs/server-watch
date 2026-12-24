import { defineWranglerConfig } from "wrangler/experimental-config";

// How `cf` builds the Worker. Everything about the Worker itself is in cloudflare.config.ts.
export default defineWranglerConfig({
  build: { command: "worker-build --release", watchDir: "src" },
  types: { generate: false },
});
