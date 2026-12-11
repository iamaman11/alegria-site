import assert from "node:assert/strict";
import { test } from "node:test";
import worker from "./route-worker.ts";

const origin = "https://alegria-seo-ci-routes.alegria-site.workers.dev";
const effects = [
  {kind: "permanent_redirect", from_path: "/old", to_path: "/guide"},
  {kind: "permanent_redirect", from_path: "/stary-łódź", to_path: "/nowy-łódź"},
  {kind: "gone", path: "/retired"},
];

test("exact native route responses and static asset delegation", async () => {
  const delegated = [];
  const env = {
    ROUTE_EFFECTS: effects,
    ASSETS: {async fetch(request) {
      delegated.push(new URL(request.url).pathname);
      return new Response("static asset", {status: 200});
    }},
  };
  for (const method of ["GET", "HEAD"]) {
    for (const path of ["/old", "/old/", "/old?x=1"]) {
      const result = await worker.fetch(new Request(origin + path, {method}), env);
      assert.equal(result.status, 301);
      assert.equal(result.headers.get("location"), origin + "/guide");
    }
    const unicode = await worker.fetch(new Request(origin + "/stary-łódź", {method}), env);
    assert.equal(unicode.status, 301);
    assert.equal(unicode.headers.get("location"), new URL("/nowy-łódź", origin).href);
    for (const path of ["/retired", "/retired/"]) {
      const result = await worker.fetch(new Request(origin + path, {method}), env);
      assert.equal(result.status, 410);
      assert.equal(result.headers.get("location"), null);
      assert.equal(await result.text(), "");
    }
  }
  assert.deepEqual(delegated, []);
  for (const path of ["/guide", "/old/child", "/oldish", "/retired/child", "/_astro/site.css"]) {
    const result = await worker.fetch(new Request(origin + path), env);
    assert.equal(result.status, 200);
    assert.equal(await result.text(), "static asset");
  }
  assert.deepEqual(delegated, ["/guide", "/old/child", "/oldish", "/retired/child", "/_astro/site.css"]);
  const foreign = { ...env, ROUTE_EFFECTS: [
    {kind: "permanent_redirect", from_path: "/old", to_path: "https://foreign.example/"},
  ]};
  await assert.rejects(worker.fetch(new Request(origin + "/old"), foreign), /Foreign route/);
});
