import { mediaFile, type Body, type Design, type Snapshot } from "./snapshot";

function token(value: string): string {
  if (!/^[a-z][a-z0-9_]{0,63}$/.test(value)) throw new Error("Unsafe design token");
  return value;
}
function integer(value: number, min: number, max: number): number {
  if (!Number.isSafeInteger(value) || value < min || value > max) throw new Error("Invalid design number");
  return value;
}
const px = (value: number) => integer(value, 0, 10000) + "px";
function family(value: string): string {
  switch (value) {
    case "sans_serif": return "sans-serif";
    case "serif": return "serif";
    case "monospace": return "monospace";
    default: throw new Error("Unknown font family");
  }
}
function color(design: Design, name: string): string {
  const rgb = design.colors[token(name)];
  return "rgb(" + [rgb.red, rgb.green, rgb.blue].map(v => integer(v, 0, 255)).join(",") + ")";
}
function typography(design: Design, name: string): string {
  const t = design.typography[token(name)];
  const font = design.fonts[token(t.font)];
  const fonts = font.kind === "asset" ? "alegria-" + token(t.font) + "," + family(font.family) : family(font.family);
  return [
    "font-family:" + fonts, "font-size:" + px(t.size_px),
    "font-weight:" + integer(t.weight, 100, 900),
    "line-height:" + integer(t.line_height_percent, 50, 400) + "%",
    "color:" + color(design, t.foreground), "background-color:" + color(design, t.background),
  ].join(";");
}

export function pageStyle(snapshot: Snapshot, templateName: string | null): string {
  const design = snapshot.design.design;
  const template = design.templates[token(templateName ?? design.default_template)];
  let css = "body{" + typography(design, template.body_typography) + "}";
  for (const [name, font] of Object.entries(design.fonts)) {
    if (font.kind === "asset") {
      const file = mediaFile(snapshot, font);
      if (!["woff", "woff2"].includes(file.inspection.format)) throw new Error("Invalid font asset");
      css += "@font-face{font-family:alegria-" + token(name) + ";src:url(/" +
        file.relativePath + ");font-display:swap}";
    }
  }
  for (const grid of design.grid) {
    css += "@media(min-width:" + px(grid.min_width_px) + "){.site-shell{max-width:" +
      px(grid.max_content_width_px) + ";padding-inline:" + px(design.spacing_px[token(grid.gutter)]) +
      "}.content-grid{grid-template-columns:repeat(" + integer(grid.columns, 1, 24) +
      ",minmax(0,1fr));gap:" + px(design.spacing_px[token(grid.gap)]) + "}}";
  }
  return css;
}
export function blockStyle(design: Design, templateName: string | null, kind: Body["kind"]): string {
  const template = design.templates[token(templateName ?? design.default_template)];
  const style = template.components[kind] ?? design.components[kind];
  if (!["full", "column"].includes(style.width) || !["start", "center", "end"].includes(style.alignment)) {
    throw new Error("Invalid component style");
  }
  return [
    typography(design, style.typography), "padding:" + px(design.spacing_px[token(style.padding)]),
    "gap:" + px(design.spacing_px[token(style.gap)]), "border-radius:" + px(design.radius_px[token(style.radius)]),
    "grid-column:" + (style.width === "full" ? "1/-1" : "auto"), "text-align:" + style.alignment,
  ].join(";");
}
