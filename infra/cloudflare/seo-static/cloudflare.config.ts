// Alegria SEO static site: isolated from CRM staging and all existing routes.
// Only publish real expert-approved generated artifacts; never ship fixtures.
// Only the dedicated account's static Worker namespace is allowed; no custom DNS.
import { defineConfig } from "cf/config";

const workerName = process.env.ALEGRIA_CF_WORKER_NAME;
if (!workerName || !/^alegria-seo-[a-z0-9](?:[a-z0-9-]{0,49}[a-z0-9])?$/.test(workerName) || workerName.length > 63) {
  throw new Error("Explicit dedicated static Worker name required");
}

export default defineConfig({
  accountId: "78e5fcb3762c1473113d51838556da74",
  worker: {
    name: workerName,
    compatibilityDate: "2026-11-08",
    workersDev: true,
    assets: {
      // Match the canonical non-root URLs in the immutable release manifest.
      htmlHandling: "drop-trailing-slash",
      notFoundHandling: "none",
    },
  },
});
