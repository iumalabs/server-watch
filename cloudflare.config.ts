import { bindings, defineConfig, exports } from "cf/config";

export default defineConfig(({ mode }) => {
  // Used by e2e/: a Telegram server of its own, and seconds instead of minutes.
  const test = mode === "test";
  const name = test ? "server-watch-test" : "server-watch";
  return {
    worker: {
      name,
      compatibilityDate: "2026-12-01",
      // Written by worker-build, see wrangler.config.ts.
      entrypoint: "build/index.js",
      // Set by whoever deploys: no settings of an installation in this public repository.
      workersDev: process.env.WORKERS_DEV !== "false",
      previewUrls: false,
      observability: { enabled: true },
      exports: { Watch: exports.durableObject({ storage: "sqlite" }) },
      env: {
        WATCH: bindings.durableObject({ worker: name, exportName: "Watch" }),
        TELEGRAM_API: bindings.text(test ? "http://127.0.0.1:18081" : "https://api.telegram.org"),
        SILENCE_SECONDS: bindings.text(test ? "3" : "300"),
        BATTERY_SECONDS: bindings.text(test ? "1" : "120"),
        RETRY_SECONDS: bindings.text(test ? "1" : "60"),
        REPORT_TOKEN: test ? bindings.text("report") : bindings.secret(),
        READ_TOKEN: test ? bindings.text("read") : bindings.secret(),
        TELEGRAM_TOKEN: test ? bindings.text("bot") : bindings.secret(),
        TELEGRAM_CHAT_ID: test ? bindings.text("42") : bindings.secret(),
      },
    },
  };
});
