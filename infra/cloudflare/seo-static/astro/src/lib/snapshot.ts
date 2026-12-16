// Presentation projection of the validated Rust AstroSiteSnapshotV1 wire.
// It is not a second CMS or an authority to publish.
import { readFileSync } from "node:fs";
import { isAbsolute } from "node:path";

export type Link = { kind: "page"; page_key: string } | { kind: "external"; url: string };
export type Inline = { kind: "text" | "strong" | "emphasis"; text: string } |
  { kind: "link"; text: string; target: Link };
export type Media = { storage_key: string; content_hash: string; alt: string; decorative: boolean; caption: string | null };
type Card = { title: string; description: string; target: Link; media: Media | null };
type Question = { question: string; answer: Inline[] };
type Column = { label: string; unit: string | null };
type Series = { label: string; unit: string | null; decimal_places: number; values: (number | bigint)[] };
export type Body =
  | { kind: "heading"; level: number; text: string }
  | { kind: "text"; runs: Inline[] }
  | { kind: "list"; ordered: boolean; items: Inline[][] }
  | { kind: "table"; columns: Column[]; rows: string[][] }
  | { kind: "media"; media: Media }
  | { kind: "cards"; cards: Card[] }
  | { kind: "faq"; items: Question[] }
  | { kind: "quote"; text: string; source: unknown }
  | { kind: "chart"; categories: string[]; series: Series[] }
  | { kind: "call_to_action"; label: string; target: Link };
export type Block = { key: string; body: Body };
type Font = { kind: "system"; family: string } |
  { kind: "asset"; storage_key: string; content_hash: string; family: string };
type Typography = { font: string; size_px: number; weight: number; line_height_percent: number; foreground: string; background: string };
type Style = { typography: string; padding: string; gap: string; radius: string; width: "full" | "column"; alignment: "start" | "center" | "end" };
type Template = { body_typography: string; header: boolean; navigation: boolean; footer: boolean; components: Partial<Record<Body["kind"], Style>> };
type Grid = { min_width_px: number; columns: number; max_content_width_px: number; gutter: string; gap: string };
export type Design = {
  colors: Record<string, { red: number; green: number; blue: number }>;
  fonts: Record<string, Font>;
  spacing_px: Record<string, number>;
  radius_px: Record<string, number>;
  typography: Record<string, Typography>;
  grid: Grid[];
  components: Record<Body["kind"], Style>;
  templates: Record<string, Template>;
  default_template: string;
};
type Binding = { asset_key: string; revision: number | bigint; variant: string; storage_key: string; content_hash: string; font?: string | null };
type Inspection = { content_hash: string; byte_length: number; format: string; dimensions: { width: number; height: number } | null };
type Manifest = { storage_key: string; inspection: Inspection };
type Material = { manifest: Manifest };
type Asset = { draft: { asset_key: string; site: { tenant_id: string; site_key: string } }; revision: number | bigint; original: Material; variants: Record<string, Material> };
export type Page = {
  url_path: string; locale: string; template: string | null;
  revision: { page: { tenant_id: string; site_key: string; page_key: string }; revision_id: string;
    content: { title: string; meta_description: string | null; blocks: Block[] } };
  media_bindings: Binding[];
};
type RoutePlan = {
  page: { tenant_id: string; site_key: string; page_key: string };
  plan: { revision: number | bigint; public_path: string; content_revision: string;
    action: { kind: "keep" | "retire" } | { kind: "move"; to_path: string } };
  dispatch_key: string;
};
export type Snapshot = {
  design: { scope: { tenant_id: string; site_key: string }; summary: { revision: number | bigint }; design: Design };
  design_media: Binding[];
  pages: Page[];
  media: { asset: Asset }[];
  route_plans: RoutePlan[];
  published_route_plans: RoutePlan[];
};

// Each private build runs in a fresh process with one immutable input.
// Avoid parsing every revision again on every rendered page.
let loaded: { path: string; snapshot: Snapshot } | undefined;

export function loadSnapshot(): Snapshot {
  const path = process.env.ALEGRIA_ASTRO_SNAPSHOT;
  if (!path || !isAbsolute(path)) throw new Error("Private Astro snapshot path required");
  if (loaded?.path === path) return loaded.snapshot;
  // Node 26 provides original numeric lexemes. Do not lose authored i64 chart
  // values or revision numbers at the JavaScript boundary.
  const snapshot = JSON.parse(readFileSync(path, "utf8"), (_key, value: unknown, context?: { source: string }) => {
    if (typeof value === "number" && !Number.isSafeInteger(value)) {
      if (!context || !/^-?\d+$/.test(context.source)) throw new Error("Invalid snapshot integer");
      return BigInt(context.source);
    }
    return value;
  }) as Snapshot;
  loaded = {path, snapshot};
  return snapshot;
}

const extensions: Record<string, string> = {
  png: "png", jpeg: "jpg", gif: "gif", webp: "webp", avif: "avif", pdf: "pdf",
  woff: "woff", woff2: "woff2", wave: "wav", ogg: "ogg", iso_base_media: "bmff",
};

export type AssetFile = { relativePath: string; inspection: Inspection };
export function selectedAssets(snapshot: Snapshot): Map<string, AssetFile> {
  const selected = new Map<string, AssetFile>();
  const bindings = [...snapshot.design_media, ...snapshot.pages.flatMap(page => page.media_bindings)];
  for (const binding of bindings) {
    const matches = snapshot.media.filter(({asset}) =>
      asset.draft.asset_key === binding.asset_key && asset.revision === binding.revision);
    if (matches.length !== 1) throw new Error("Exact media revision missing");
    const asset = matches[0].asset;
    if (asset.draft.site.tenant_id !== snapshot.design.scope.tenant_id ||
        asset.draft.site.site_key !== snapshot.design.scope.site_key) throw new Error("Foreign asset");
    const material = binding.variant === "original" ? asset.original : asset.variants[binding.variant];
    const manifest = material?.manifest;
    if (!manifest || manifest.storage_key !== binding.storage_key ||
        manifest.inspection.content_hash !== binding.content_hash) throw new Error("Media binding mismatch");
    const inspection = manifest.inspection;
    const extension = extensions[inspection.format];
    if (!extension || !/^[a-f0-9]{64}$/.test(inspection.content_hash) ||
        !Number.isSafeInteger(inspection.byte_length) || inspection.byte_length < 1) throw new Error("Invalid media identity");
    const relativePath = "_alegria/media/" + inspection.content_hash + "." + extension;
    selected.set(binding.storage_key + "|" + binding.content_hash, {relativePath, inspection});
  }
  return selected;
}

const files = new WeakMap<Snapshot, Map<string, AssetFile>>();
export function mediaFile(snapshot: Snapshot, media: Pick<Media, "storage_key" | "content_hash">): AssetFile {
  let assets = files.get(snapshot);
  if (!assets) {
    assets = selectedAssets(snapshot);
    files.set(snapshot, assets);
  }
  const file = assets.get(media.storage_key + "|" + media.content_hash);
  if (!file) throw new Error("Unbound media");
  return file;
}

type Routes = { paths: Map<string, Page>; keys: Map<string, Page> };
const indexes = new WeakMap<Snapshot, Routes>();
export function routes(snapshot: Snapshot): Routes {
  let index = indexes.get(snapshot);
  if (!index) {
    index = {paths:new Map(), keys:new Map()};
    for (const page of snapshot.pages) {
      index.paths.set(page.url_path, page);
      index.keys.set(page.revision.page.page_key, page);
    }
    if (index.keys.size !== snapshot.pages.length) throw new Error("Duplicate Astro page identity");
    indexes.set(snapshot, index);
  }
  return index;
}

export function href(snapshot: Snapshot, link: Link): string {
  if (link.kind === "page") {
    const page = routes(snapshot).keys.get(link.page_key);
    if (!page) throw new Error("Internal link target absent from candidate: " + link.page_key);
    return pageHref(page);
  }
  const url = new URL(link.url);
  if (url.protocol !== "https:" || url.username || url.password) throw new Error("Unsafe external link");
  return url.href;
}

// The runtime, not a CMS field or a caller path, supplies the configured
// release origin. Absence always means a private, non-indexable preview.
// Even release-mode output remains private until the owner admits it.
export function releaseOrigin(): string | undefined {
  const raw = process.env.ALEGRIA_ASTRO_RELEASE_ORIGIN;
  if (raw === undefined) return undefined;
  const url = new URL(raw);
  if (url.protocol !== "https:" || url.origin !== raw || url.username ||
      url.password || url.port || !url.hostname.includes(".") ||
      ["localhost", "example.com", "www.example.com", "127.0.0.1"].includes(url.hostname) ||
      /^\d+(?:\.\d+){3}$/.test(url.hostname)) {
    throw new Error("Configured HTTPS release origin required");
  }
  return url.origin;
}

// Match the existing delivery owner's canonical route contract: root retains
// its slash, nested canonical URLs omit the final slash. Files stay directory
// index.html assets. Private preview retains its directory-style paths.
function canonicalPath(page: Page): string {
  return page.url_path === "/" ? "/" : page.url_path.slice(0, -1);
}

export function pageHref(page: Page): string {
  return releaseOrigin() === undefined ? page.url_path : canonicalPath(page);
}

export function canonicalUrl(origin: string, page: Page): string {
  return origin + canonicalPath(page);
}

// The snapshot contains selected routes, not the live planning tree. Use
// only real, navigable ancestors as directories, just as breadcrumbs use
// actual paths. Explicit links in authored content are never filtered.
const MAX_SHARED_LINKS = 16;
type Menu = { shared: Page[]; children: Page[] };
const menus = new WeakMap<Snapshot, Map<string, Menu>>();

export function navigationFor(snapshot: Snapshot, page: Page): Menu {
  if (snapshot.pages.length <= MAX_SHARED_LINKS) return {shared:snapshot.pages, children:[]};
  let index = menus.get(snapshot);
  if (!index) {
    index = new Map<string, Menu>();
    const design = snapshot.design.design;
    const enabled = snapshot.pages.filter(p =>
      design.templates[p.template ?? design.default_template].navigation);
    // Partial previews may lack a home page. Keep a real directory reachable
    // even then, without emitting a guessed link to a missing root.
    const directory = enabled.reduce((best,p) =>
      p.url_path.length < best.url_path.length ? p : best, enabled[0]);
    if (!directory) return {shared:[],children:[]};
    const byPath = new Map(enabled.map(p=>[p.url_path,p]));
    const shared = [directory];
    for (const p of enabled) index.set(p.url_path,{shared,children:[]});
    for (const target of snapshot.pages) {
      if (target === directory) continue;
      let path = target.url_path;
      let parent: Page | undefined;
      while (!parent && path !== "/") {
        path = path.slice(0,path.lastIndexOf("/",path.length-2)+1);
        parent = byPath.get(path);
      }
      index.get((parent ?? directory).url_path)!.children.push(target);
    }
    const root = index.get(directory.url_path)!;
    if (root.children.length < MAX_SHARED_LINKS) {
      shared.push(...root.children);
      root.children = [];
    }
    menus.set(snapshot,index);
  }
  return index.get(page.url_path) ?? {shared:[],children:[]};
}

// Breadcrumbs are a projection of actual pages in this immutable
// snapshot, not inferred non-existent folders or mutable navigation rows.
export function breadcrumbPages(snapshot: Snapshot, page: Page): Page[] {
  const paths = routes(snapshot).paths;
  const result = [page];
  let path = page.url_path;
  while (path !== "/") {
    path = path.slice(0, path.lastIndexOf("/", path.length - 2) + 1);
    const parent = paths.get(path);
    if (parent) result.push(parent);
  }
  return result.reverse();
}

// Derive only structured facts represented by the same rendered content.
// FAQ answers contain the visible text of every typed inline run. No
// guessed Article/Product type, Markdown heuristics or raw schema input.
export function pageStructuredData(snapshot: Snapshot, page: Page, origin: string): string {
  const graph: object[] = [{
    "@type": "WebPage",
    name: page.revision.content.title,
    url: canonicalUrl(origin, page),
    inLanguage: page.locale,
    ...(page.revision.content.meta_description ? {description: page.revision.content.meta_description} : {}),
  }];
  const breadcrumbs = breadcrumbPages(snapshot, page);
  const template = snapshot.design.design.templates[page.template ?? snapshot.design.design.default_template];
  if (template.navigation && breadcrumbs.length > 1) {
    graph.push({
      "@type": "BreadcrumbList",
      itemListElement: breadcrumbs.map((entry, index) => ({
        "@type": "ListItem",
        position: index + 1,
        name: entry.revision.content.title,
        item: canonicalUrl(origin, entry),
      })),
    });
  }
  const questions = page.revision.content.blocks.flatMap(({body}) =>
    body.kind === "faq" ? body.items.map(item => ({
      "@type": "Question",
      name: item.question,
      acceptedAnswer: {"@type": "Answer", text: item.answer.map(run => run.text).join("")},
    })) : []);
  if (questions.length > 0) graph.push({"@type": "FAQPage", mainEntity: questions});
  // JSON-LD script content is raw HTML text; escape script delimiters even
  // when authored titles, questions or answers include closing tags.
  return JSON.stringify({"@context": "https://schema.org", "@graph": graph})
    .replace(/[<>&]/g, char => "\\u" + char.charCodeAt(0).toString(16).padStart(4, "0"));
}

function xmlEscape(value: string): string {
  return value.replace(/[&<>"']/g, ch =>
    ({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&apos;"}[ch] ?? ch));
}

// Limits apply to uncompressed XML, including the envelope.
export function releaseSitemaps(snapshot: Snapshot, origin: string): Map<string,string> {
  const maxBytes = 50 * 1024 * 1024;
  const header = '<?xml version="1.0" encoding="UTF-8"?>\n';
  const ns = ' xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">';
  const start = header + '<urlset' + ns + "\n";
  const end = "</urlset>\n";
  const files = new Map<string,string>();
  let rows: string[] = [];
  let size = Buffer.byteLength(start + end);
  function flush() {
    files.set("sitemap-" + (files.size + 1) + ".xml", start + rows.join("") + end);
    rows = [];
    size = Buffer.byteLength(start + end);
  }
  for (const page of snapshot.pages) {
    const row = "  <url><loc>" + xmlEscape(canonicalUrl(origin, page)) + "</loc></url>\n";
    const length = Buffer.byteLength(row);
    if (rows.length === 50000 || size + length > maxBytes) flush();
    if (size + length > maxBytes) throw new Error("Sitemap entry too large");
    rows.push(row);
    size += length;
  }
  if (!files.size) return new Map([["sitemap.xml", start + rows.join("") + end]]);
  flush();
  const index = header + "<sitemapindex" + ns + "\n" + [...files.keys()].map(name =>
    "  <sitemap><loc>" + xmlEscape(origin + "/" + name) + "</loc></sitemap>\n").join("") +
    "</sitemapindex>\n";
  if (files.size > 50000 || Buffer.byteLength(index) > maxBytes) throw new Error("Sitemap index too large");
  files.set("sitemap.xml", index);
  return files;
}

export function validateRoutes(snapshot: Snapshot): void {
  const paths = new Set<string>();
  for (const page of snapshot.pages) {
    const path = page.url_path;
    if (!path.startsWith("/") || !path.endsWith("/") || path.includes("//") ||
        /[?#%\\\s\u0000-\u001f]/u.test(path) ||
        path.split("/").some(part => part === "." || part === "..") ||
        path.startsWith("/_alegria/") || path.startsWith("/_astro/") ||
        paths.has(path.toLowerCase())) throw new Error("Unsafe or duplicate Astro route");
    if (page.revision.page.tenant_id !== snapshot.design.scope.tenant_id ||
        page.revision.page.site_key !== snapshot.design.scope.site_key) throw new Error("Foreign page");
    paths.add(path.toLowerCase());
  }
  routes(snapshot);
  if (!paths.size) throw new Error("No pages in candidate");
}

export function decimal(value: number | bigint, places: number): string {
  if (!Number.isInteger(places) || places < 0 || places > 18) throw new Error("Invalid chart scale");
  const number = BigInt(value);
  const sign = number < 0n ? "-" : "";
  const digits = (number < 0n ? -number : number).toString().padStart(places + 1, "0");
  return sign + (places ? digits.slice(0, -places) + "." + digits.slice(-places) : digits);
}
