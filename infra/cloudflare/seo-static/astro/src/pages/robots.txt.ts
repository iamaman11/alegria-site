import { releaseOrigin } from "../lib/snapshot";

export function GET() {
  const origin = releaseOrigin();
  const robots = origin
    ? "User-agent: *\nAllow: /\nSitemap: " + origin + "/sitemap.xml\n"
    : "User-agent: *\nDisallow: /\n";
  return new Response(robots, {headers: {"Content-Type": "text/plain"}});
}
