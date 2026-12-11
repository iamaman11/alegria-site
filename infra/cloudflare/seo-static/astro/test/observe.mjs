// CI-only observation of the exact native owner's private Astro artifact.
// No listener, public URL, deployment, page scripts or external fetch.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { dirname, isAbsolute, join } from "node:path";
import { createRequire } from "node:module";

const [root, media] = process.argv.slice(2);
const cli = process.env.PLAYWRIGHT_CLI_JS;
assert.ok(root && isAbsolute(root) && cli && isAbsolute(cli));
assert.match(media, /^_alegria\/media\/[a-f0-9]{64}\.webp$/);
const { chromium } = createRequire(import.meta.url)(dirname(cli));
const origin = "https://preview.invalid";
const cities = "/en/ci-native-travel/cities/";
const paris = cities + "paris/";
const routes = new Map([
  [cities, [cities.slice(1) + "index.html", "text/html; charset=utf-8"]],
  [paris, [paris.slice(1) + "index.html", "text/html; charset=utf-8"]],
  ["/" + media, [media, "image/webp"]],
]);

const browser = await chromium.launch({headless:true, chromiumSandbox:true, timeout:30000});
try {
  for (const width of [390, 1280]) {
    const context = await browser.newContext({
      viewport:{width, height:800}, offline:true, javaScriptEnabled:false,
      serviceWorkers:"block",
    });
    try {
      const unexpected = [];
      const served = new Set();
      await context.route("**/*", async route => {
        const url = new URL(route.request().url());
        let target = routes.get(url.pathname);
        if (!target && /^\/_astro\/[A-Za-z0-9._-]+\.css$/.test(url.pathname)) {
          target = [url.pathname.slice(1), "text/css; charset=utf-8"];
        }
        if (url.origin !== origin || url.search || route.request().method() !== "GET" || !target) {
          unexpected.push(url.href);
          await route.abort();
          return;
        }
        try {
          const body = await readFile(join(root, target[0]));
          await route.fulfill({status:200, contentType:target[1], body});
          served.add(url.pathname);
        } catch (error) {
          unexpected.push(url.pathname + ": " + error.message);
          await route.abort();
        }
      });
      const page = await context.newPage();
      page.setDefaultTimeout(10000);
      page.on("requestfailed", request => unexpected.push(request.url()));
      const response = await page.goto(origin + cities, {waitUntil:"load"});
      assert.equal(response?.status(), 200);
      assert.equal(await page.getByRole("heading", {level:1}).textContent(), "Cities — travel guide");
      assert.equal(await page.locator('meta[name="robots"]').getAttribute("content"), "noindex,nofollow");
      assert.equal(await page.locator("body").getAttribute("data-design-revision"), "2");
      const photo = page.getByRole("img", {name:"City photo"});
      await photo.scrollIntoViewIfNeeded();
      const image = await photo.evaluate(async element => {
        await element.decode();
        return {width:element.naturalWidth, height:element.naturalHeight};
      });
      assert.ok(image.width > 0 && image.height > 0);
      assert.ok(served.has("/" + media), "real candidate media must be served");
      const layout = await page.locator(".site-shell").evaluate(shell => ({
        width:shell.getBoundingClientRect().width,
        padding:getComputedStyle(shell).paddingInlineStart,
        scroll:document.documentElement.scrollWidth,
        client:document.documentElement.clientWidth,
      }));
      assert.equal(layout.padding, "24px");
      assert.ok(layout.width > 0 && layout.width <= Math.min(width, 720), JSON.stringify(layout));
      assert.ok(layout.scroll <= layout.client, JSON.stringify(layout));
      await Promise.all([
        page.waitForURL(origin + paris),
        page.getByRole("navigation").getByRole("link", {name:"Paris", exact:true}).click(),
      ]);
      assert.equal(await page.getByRole("heading", {level:1}).textContent(), "Paris");
      assert.ok(served.has(cities) && served.has(paris));
      assert.deepEqual(unexpected, []);
      console.log("CI_NATIVE_ASTRO_VIEWPORT=PASS width=" + width + " exact_media responsive_css internal_navigation");
    } finally {
      await context.close();
    }
  }
  console.log("CI_NATIVE_ASTRO_BROWSER=PASS offline_sandbox exact_private_artifact");
} finally {
  await browser.close();
}
