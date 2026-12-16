#!/usr/bin/env python3
"""Check staged Astro links and flag editorial review candidates offline.

Warnings do not prove duplicate intent. Numeric differences can distinguish
real products, and search engines may generate their own snippets.
"""

from __future__ import annotations

import argparse
import json
import re
from collections import Counter, defaultdict, deque
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urljoin, urlsplit
from xml.etree import ElementTree

SITEMAP = "{http://www.sitemaps.org/schemas/sitemap/0.9}"


def normalized(value: str) -> str:
    return " ".join(value.casefold().split())


# Exclude shared furniture and the unique page title from main copy.
EXCLUDED = {"nav", "h1", "script", "style", "template", "noscript", "footer", "header"}


class Document(HTMLParser):
    def __init__(self) -> None:
        super().__init__()
        self.links: list[str] = []
        self.canonicals: list[str] = []
        self.ids: set[str] = set()
        self.base: str | None = None
        self.noindex = False
        self.in_title = False
        self.title = ""
        self.in_main = False
        self.has_main = False
        self.excluded_depth = 0
        self.copy_parts: list[str] = []
        self.descriptions: list[str] = []

    def handle_starttag(self, tag, attrs):
        values = {key: value or "" for key, value in attrs}
        if tag == "main":
            self.in_main = True
            self.has_main = True
        if tag in EXCLUDED:
            self.excluded_depth += 1
        if tag == "meta" and values.get("name", "").lower() == "description":
            self.descriptions.append(normalized(values.get("content", "")))
        if values.get("id"):
            self.ids.add(values["id"])
        if tag == "a" and values.get("name"):
            self.ids.add(values["name"])
        if tag == "title":
            self.in_title = True
        if tag == "meta" and values.get("name", "").lower() in {"robots", "googlebot"}:
            directives = values.get("content", "").lower().replace(",", " ").split()
            self.noindex |= bool({"noindex", "none"}.intersection(directives))
        if "href" in values:
            if tag in {"a", "area"}:
                self.links.append(values["href"])
            if tag == "base" and self.base is None:
                self.base = values["href"]
            if tag == "link" and "canonical" in values.get("rel", "").lower().split():
                self.canonicals.append(values["href"])

    def handle_endtag(self, tag):
        if tag == "main":
            self.in_main = False
        if tag in EXCLUDED:
            self.excluded_depth = max(0, self.excluded_depth - 1)
        if tag == "title":
            self.in_title = False

    def handle_data(self, data):
        if self.in_main and not self.excluded_depth:
            self.copy_parts.append(data)
        if self.in_title:
            self.title += data


def audit(root: Path, origin: str) -> dict:
    host = urlsplit(origin)
    if (host.scheme != "https" or not host.hostname or host.username is not None
            or origin != "https://" + host.netloc or host.port not in (443, None)):
        raise ValueError("Expected an HTTPS origin without a path")
    files = set()
    pages: dict[str, Document] = {}
    for path in root.rglob("*"):
        if path.is_symlink():
            raise ValueError("Symbolic link in release")
        if not path.is_file():
            continue
        name = "/" + path.relative_to(root).as_posix()
        files.add(name)
        if path.name == "index.html":
            route = name.removesuffix("/index.html") or "/"
            page = Document()
            page.feed(path.read_text(encoding="utf-8"))
            page.close()
            pages[route] = page
    if "/" not in pages or "/sitemap.xml" not in files:
        raise ValueError("Expected index.html and sitemap.xml in a complete staged release")
    def sitemap(name, allow_index=False):
        path = root / name
        if path.stat().st_size > 50 * 1024 * 1024:
            raise ValueError("Oversized sitemap")
        xml = ElementTree.parse(path).getroot()
        if not 1 <= len(xml) <= 50000:
            raise ValueError("Invalid sitemap length")
        if xml.tag == SITEMAP + "urlset":
            yield from ((loc.text or "").strip() for loc in xml.findall(f"{SITEMAP}url/{SITEMAP}loc"))
        elif allow_index and xml.tag == SITEMAP + "sitemapindex":
            for entry in xml:
                loc = entry.findtext(SITEMAP + "loc", "").strip()
                if entry.tag != SITEMAP + "sitemap" or not re.fullmatch(
                        re.escape(origin) + r"/sitemap-[1-9][0-9]*[.]xml", loc):
                    raise ValueError("Invalid local sitemap reference")
                yield from sitemap(loc[len(origin) + 1:])
        else:
            raise ValueError("Expected sitemap urlset or root index")

    locations = Counter(sitemap("sitemap.xml", True))
    expected = {origin + key for key in pages}
    edges: dict[str, set[str]] = {key: set() for key in pages}
    titles: dict[str, list[str]] = defaultdict(list)
    descriptions: dict[str, list[str]] = defaultdict(list)
    copies: dict[str, list[str]] = defaultdict(list)
    warnings: dict[str, list] = defaultdict(list)
    problems: dict[str, list] = defaultdict(list)
    for url in sorted(expected.difference(locations)):
        problems["missing_from_sitemap"].append(url)
    for url, count in sorted(locations.items()):
        if count > 1:
            problems["duplicate_in_sitemap"].append(url)
        if url not in expected:
            problems["unknown_in_sitemap"].append(url)
    for route, page in sorted(pages.items()):
        address = origin + route
        if page.canonicals != [address]:
            problems["canonical_mismatch"].append(route)
        if page.noindex:
            problems["noindex"].append(route)
        if not any(page.descriptions):
            warnings["missing_description"].append(route)
        if len(page.descriptions) > 1:
            warnings["multiple_descriptions"].append(route)
        for description in sorted(set(filter(None, page.descriptions))):
            descriptions[description].append(route)
        copy = normalized(" ".join(page.copy_parts))
        if copy:
            copies[re.sub(r"\d+", "#", copy)].append(route)
        elif page.has_main:
            warnings["empty_main_text"].append(route)
        else:
            warnings["missing_main"].append(route)
        title = normalized(page.title)
        if title:
            titles[title].append(route)
        else:
            problems["missing_title"].append(route)
        for href in sorted(set(page.links)):
            try:
                link = urlsplit(urljoin(urljoin(address, page.base or ""), href))
                if (link.scheme != "https" or link.hostname != host.hostname
                        or link.port not in (443, None)):
                    continue
            except ValueError:
                problems["invalid_link"].append([route, href])
                continue
            path = unquote(link.path) or "/"
            target = path.removesuffix("/index.html").rstrip("/") or "/"
            if target not in pages:
                if path not in files:
                    problems["missing_target"].append([route, href])
                continue
            if target != route:
                edges[route].add(target)
            if link.fragment and unquote(link.fragment) not in pages[target].ids:
                problems["missing_fragment"].append([route, href])
    for group in titles.values():
        if len(group) > 1:
            problems["duplicate_title"].append(group)
    for key, groups in (("duplicate_description", descriptions), ("similar_main_text", copies)):
        for group in groups.values():
            if len(group) > 1:
                warnings[key].append(group)
    depths = {"/": 0}
    queue = deque(["/"])
    while queue:
        current = queue.popleft()
        for other in edges[current]:
            if other not in depths:
                depths[other] = depths[current] + 1
                queue.append(other)
    incoming = Counter(target for targets in edges.values() for target in targets)
    for page in sorted(pages):
        if page != "/" and not incoming[page]:
            problems["no_incoming_links"].append(page)
        if page not in depths:
            problems["unreachable_from_home"].append(page)
    return {
        "pages": len(pages), "sitemap_entries": sum(locations.values()),
        "distinct_internal_edges": sum(map(len, edges.values())),
        "reachable": len(depths), "click_depth": dict(sorted(Counter(depths.values()).items())),
        "problems": dict(problems), "warnings": dict(warnings),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--origin", required=True)
    parser.add_argument("--fail-on-warnings", action="store_true",
                        help="Also fail on description issues or absent or repeated main copy")
    args = parser.parse_args()
    result = audit(args.directory, args.origin)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    raise SystemExit(int(bool(result["problems"] or (args.fail_on_warnings and result["warnings"]))))
