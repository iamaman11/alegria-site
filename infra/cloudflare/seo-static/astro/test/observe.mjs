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
// The authored planning fixture moved Paris before building the snapshot.
const paris = "/en/ci-native-travel/destinations/paris/";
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
      const page = await context.newPage();
      page.setDefaultTimeout(10000);
      // Use the same page-scoped CDP Fetch mechanism as the native
      // Browser owner. Never continue a request to the network.
      const cdp = await context.newCDPSession(page);
      await cdp.send("Network.enable");
      await cdp.send("Network.setCacheDisabled", {cacheDisabled:true});
      const requests = [];
      cdp.on("Fetch.requestPaused", async event => {
        const {requestId, request, resourceType} = event;
        const url = new URL(request.url);
        let target = routes.get(url.pathname);
        if (!target && /^\/_astro\/[A-Za-z0-9._-]+\.css$/.test(url.pathname)) {
          target = [url.pathname.slice(1), "text/css; charset=utf-8"];
        }
        requests.push(resourceType + " " + request.method + " " + url.href);
        if (url.origin !== origin || url.search || request.method !== "GET" || !target) {
          unexpected.push(url.href);
          await cdp.send("Fetch.failRequest", {requestId, errorReason:"BlockedByClient"})
            .catch(error => unexpected.push(error.message));
          return;
        }
        try {
          const body = await readFile(join(root, target[0]));
          await cdp.send("Fetch.fulfillRequest", {
            requestId, responseCode:200,
            responseHeaders:[{name:"Content-Type",value:target[1]}],
            body:body.toString("base64"),
          });
          served.add(url.pathname);
        } catch (error) {
          unexpected.push(url.pathname + ": " + error.message);
          await cdp.send("Fetch.failRequest", {requestId,errorReason:"Failed"})
            .catch(failure => unexpected.push(failure.message));
        }
      });
      await cdp.send("Fetch.enable", {patterns:[{urlPattern:"*",requestStage:"Request"}]});
      page.on("requestfailed", request => unexpected.push(request.url() + ": " + request.failure()?.errorText));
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
      const parisLink = page.getByRole("navigation").getByRole("link", {name:"Paris guide", exact:true});
      assert.equal(await parisLink.getAttribute("href"), paris);
      try {
        await Promise.all([
          page.waitForURL(origin + paris, {waitUntil:"load"}),
          parisLink.click(),
        ]);
      } catch (error) {
        throw new Error("Navigation failed; CDP requests=" + JSON.stringify(requests) +
          "; denied/failed=" + JSON.stringify(unexpected), {cause:error});
      }
      assert.equal(await page.getByRole("heading", {level:1}).textContent(), "Paris guide");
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
