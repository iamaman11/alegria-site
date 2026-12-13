// Native Cloudflare static Worker: only missing routes need code.
// Rules come from the release-bound typed manifest, never request inputs.
type RouteEffect =
  | { kind: "permanent_redirect"; from_path: string; to_path: string }
  | { kind: "gone"; path: string };

type Env = {
  ASSETS: { fetch(request: Request): Promise<Response> };
  ROUTE_EFFECTS: RouteEffect[];
};

function canonicalPath(path: string): string {
  return path === "/" ? "/" : path.replace(/\/$/, "");
}

function encodedPath(path: string, origin: string): string {
  return canonicalPath(new URL(path, origin).pathname);
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    const path = canonicalPath(url.pathname);
    if (request.method === "GET" || request.method === "HEAD") {
      for (const effect of env.ROUTE_EFFECTS) {
        const source = effect.kind === "gone" ? effect.path : effect.from_path;
        if (encodedPath(source, url.origin) !== path) continue;
        if (effect.kind === "gone") {
          return new Response(null, { status: 410 });
        }
        // A relative destination is always internal to this installed site.
        // Query parameters are deliberately not copied into the approved URL.
        const destination = new URL(effect.to_path, url.origin);
        if (destination.origin !== url.origin) {
          throw new Error("Foreign route destination");
        }
        return Response.redirect(destination, 301);
      }
    }
    return env.ASSETS.fetch(request);
  },
};
