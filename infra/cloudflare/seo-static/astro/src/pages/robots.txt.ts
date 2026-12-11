// Private candidates are never public delivery artifacts.
export function GET() {
  return new Response("User-agent: *\nDisallow: /\n", {headers: {"Content-Type": "text/plain"}});
}
