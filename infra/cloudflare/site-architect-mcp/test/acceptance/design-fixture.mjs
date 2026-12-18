export const style = { typography: "body", padding: "small", gap: "small", radius: "none", width: "full", alignment: "start" };
const template = { body_typography: "body", header: true, navigation: true, footer: true, components: {} };
const kinds = ["heading", "text", "list", "table", "media", "cards", "faq", "quote", "chart", "call_to_action"];
export const design = {
  colors: { ink: { red: 20, green: 30, blue: 40 }, paper: { red: 255, green: 255, blue: 255 } },
  fonts: { body: { kind: "system", family: "sans_serif" } },
  spacing_px: { small: 8, large: 24 }, radius_px: { none: 0 },
  typography: { body: { font: "body", size_px: 16, weight: 400, line_height_percent: 150,
    foreground: "ink", background: "paper" } },
  grid: [
    { key: "base", min_width_px: 0, columns: 1, max_content_width_px: 720, gutter: "small", gap: "small" },
    { key: "wide", min_width_px: 960, columns: 3, max_content_width_px: 1280, gutter: "large", gap: "small" },
  ],
  components: Object.fromEntries(kinds.map(kind => [kind, style])),
  templates: { standard: template, local: { ...template, components: { text: style } } },
  default_template: "standard",
};
export const page = key => ({ key, locale: "en", market: "GB", topic_key: "products", kind: "article",
  intent: "informational", path: "/" + key + "/", seo_title: key, h1: key, breadcrumb: key, links: [] });
