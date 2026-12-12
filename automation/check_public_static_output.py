#!/usr/bin/env python3
from __future__ import annotations

import argparse
import hashlib
import json
import re
import xml.etree.ElementTree as ET
from pathlib import Path
from urllib.parse import urlparse

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_OUTPUT = ROOT / "app" / "rust" / "dist" / "static-site"
OPAQUE_SEGMENT = re.compile(r"^[0-9a-f]{48,}$", re.IGNORECASE)
INTERNAL_ROLE = re.compile(
    r"\b(?:child_hub|child_to_hub|hub_child|hub_to_child|country_visa_hub|"
    r"country_hub_to_visa_hub|visa_hub_to_country_hub|visa_country_hub|contextual)\b"
)


def rel(path: Path) -> str:
    try:
        return str(path.relative_to(ROOT))
    except ValueError:
        return str(path)


def validate_origin(origin: str) -> list[str]:
    failures: list[str] = []
    parsed = urlparse(origin)
    if parsed.scheme != "https":
        failures.append(f"base_url must use https: {origin!r}")
    if not parsed.netloc:
        failures.append(f"base_url has no hostname: {origin!r}")
    host = (parsed.hostname or "").lower()
    if host in {"example.com", "www.example.com", "localhost", "127.0.0.1"}:
        failures.append(f"placeholder/local base_url is not launch-safe: {origin!r}")
    if parsed.path not in {"", "/"} or parsed.query or parsed.fragment:
        failures.append(f"base_url must be an origin without path/query/fragment: {origin!r}")
    return failures


def opaque_path(path: str) -> bool:
    return any(OPAQUE_SEGMENT.fullmatch(part or "") for part in path.split("/"))


# Static assets share the existing release manifest. The filename for media
# is the CMS content address (BLAKE3); the SHA-256 field is an independent
# transport byte digest, never inferred from the name.
ASTRO_ASSET = re.compile(r"_astro/[A-Za-z0-9][A-Za-z0-9._-]{0,255}\.css")
MEDIA_ASSET = re.compile(
    r"_alegria/media/[0-9a-f]{64}\.(?:png|jpg|gif|webp|avif|pdf|woff|woff2|wav|ogg|bmff)"
)
MAX_ASSET_BYTES = 32 * 1024 * 1024
MAX_RELEASE_ASSET_BYTES = 512 * 1024 * 1024


def manifest_assets(manifest: dict) -> dict[str, tuple[int, str]]:
    """Only explicit, bounded CSS and content-addressed CMS media routes."""
    assets = manifest.get("assets", [])
    if not isinstance(assets, list) or len(assets) > 4096:
        raise ValueError("invalid static asset inventory")
    result: dict[str, tuple[int, str]] = {}
    total = 0
    for asset in assets:
        if not isinstance(asset, dict) or set(asset) != {"relative_path", "byte_length", "sha256"}:
            raise ValueError("invalid static asset entry")
        name, size, digest = asset["relative_path"], asset["byte_length"], asset["sha256"]
        if (
            not isinstance(name, str)
            or not (ASTRO_ASSET.fullmatch(name) or MEDIA_ASSET.fullmatch(name))
            or name in result
            or type(size) is not int
            or not 1 <= size <= MAX_ASSET_BYTES
            or not isinstance(digest, str)
            or not re.fullmatch(r"[0-9a-f]{64}", digest)
        ):
            raise ValueError("invalid or duplicate static asset identity")
        total += size
        if total > MAX_RELEASE_ASSET_BYTES:
            raise ValueError("static asset inventory exceeds release budget")
        result[name] = (size, digest)
    return result


def public_document_paths(manifest: dict) -> list[tuple[str, str]]:
    paths = [("sitemap.xml", "/sitemap.xml"), ("robots.txt", "/robots.txt")]
    pages = manifest.get("pages")
    if not isinstance(pages, list) or not pages:
        raise ValueError("manifest contains no published pages")
    for page in pages:
        if not isinstance(page, dict) or page.get("status") != "published":
            raise ValueError("public readback requires published pages only")
        route = page.get("canonical_url_path")
        if not isinstance(route, str) or not route.startswith("/"):
            raise ValueError("invalid page route")
        if (
            "//" in route or "\\" in route or "?" in route or "#" in route
            or any(part in {".", ".."} for part in route.split("/"))
        ):
            raise ValueError("unsafe public page route")
        path = "index.html" if route == "/" else route.strip("/") + "/index.html"
        paths.append((path, route))
    if len({p for p, _ in paths}) != len(paths):
        raise ValueError("duplicate document routes in public manifest")
    return paths


def manifest_documents(manifest: dict) -> dict[str, tuple[int, str]]:
    """Astro manifests bind every HTML and discovery document to exact bytes."""
    # The old renderer still uses the existing legacy manifest until stage 8
    # cutover. Every Astro manifest must contain the complete document set.
    if "snapshot_hash" not in manifest and "documents" not in manifest:
        return {}
    expected = {name for name, _ in public_document_paths(manifest)}
    documents = manifest.get("documents")
    if not isinstance(documents, list) or len(documents) != len(expected):
        raise ValueError("Astro manifest document inventory must match all routes")
    result: dict[str, tuple[int, str]] = {}
    total = sum(size for size, _ in manifest_assets(manifest).values())
    for item in documents:
        if not isinstance(item, dict) or set(item) != {"relative_path", "byte_length", "sha256"}:
            raise ValueError("invalid Astro document entry")
        name, size, digest = item["relative_path"], item["byte_length"], item["sha256"]
        if (
            not isinstance(name, str)
            or name not in expected
            or name in result
            or type(size) is not int
            or not 1 <= size <= MAX_ASSET_BYTES
            or not isinstance(digest, str)
            or not re.fullmatch(r"[0-9a-f]{64}", digest)
        ):
            raise ValueError("invalid or duplicate Astro document identity")
        total += size
        if total > MAX_RELEASE_ASSET_BYTES:
            raise ValueError("Astro file inventory exceeds release budget")
        result[name] = (size, digest)
    return result


def manifest_route_effects(manifest: dict) -> list[dict]:
    """Check the exact native route inventory without synthesizing rules."""
    effects = manifest.get("route_effects", [])
    if not isinstance(effects, list) or len(effects) > 1024:
        raise ValueError("invalid native route effects inventory")
    if not effects:
        return effects
    if not re.fullmatch(r"[a-f0-9]{64}", str(manifest.get("snapshot_hash", ""))):
        raise ValueError("route effects require an exact Astro snapshot")
    live = {route.casefold() for _, route in public_document_paths(manifest)}
    live.update("/" + name.casefold() for name in manifest_assets(manifest))
    pages = {route for name, route in public_document_paths(manifest) if name.endswith(".html")}
    seen: set[str] = set()

    def canonical(path: object) -> str:
        if (
            not isinstance(path, str) or not path.startswith("/")
            or len(path.encode("utf-8")) > 512 or "//" in path
            or any(c in path for c in ("?", "#", "%", "\\"))
            or any(c.isspace() or ord(c) < 32 or 127 <= ord(c) <= 159 for c in path)
            or (path != "/" and path.endswith("/"))
            or any(part in {".", ".."} for part in path.split("/"))
        ):
            raise ValueError("invalid canonical route effect path")
        first = path.lstrip("/").split("/", 1)[0].casefold()
        if first.startswith(("_", ".")) or first in {
            "robots.txt", "sitemap.xml", "index.html", "alegria-static-manifest.json"
        }:
            raise ValueError("reserved route effect path")
        return path

    for effect in effects:
        if not isinstance(effect, dict):
            raise ValueError("invalid route effect")
        if effect.get("kind") == "permanent_redirect" and set(effect) == {"kind", "from_path", "to_path"}:
            source = canonical(effect["from_path"])
            if canonical(effect["to_path"]) not in pages:
                raise ValueError("route effect destination must be a live document")
        elif effect.get("kind") == "gone" and set(effect) == {"kind", "path"}:
            source = canonical(effect["path"])
        else:
            raise ValueError("invalid route effect shape")
        key = source.casefold()
        if key in live or key in seen:
            raise ValueError("route effect source collides with live or retired path")
        seen.add(key)
    return effects


def verify_manifest_assets(output_dir: Path, manifest: dict) -> set[Path]:
    """Independently verify the exact bytes before staging or HTTPS readback."""
    paths: set[Path] = set()
    manifest_route_effects(manifest)
    inventory = manifest_assets(manifest)
    documents = manifest_documents(manifest)
    if inventory.keys() & documents.keys():
        raise ValueError("duplicate static file identity")
    inventory.update(documents)
    for name, (size, digest) in inventory.items():
        relative = Path(name)
        current = output_dir
        if current.is_symlink() or not current.is_dir():
            raise ValueError("invalid static asset root")
        for part in relative.parts:
            current = current / part
            if current.is_symlink():
                raise ValueError(f"symlink in static asset path: {name}")
        if not current.is_file() or current.stat().st_size != size:
            raise ValueError(f"static asset size or identity mismatch: {name}")
        hasher = hashlib.sha256()
        observed = 0
        with current.open("rb") as source:
            for chunk in iter(lambda: source.read(1024 * 1024), b""):
                observed += len(chunk)
                if observed > size:
                    raise ValueError(f"static asset size changed: {name}")
                hasher.update(chunk)
        if observed != size or hasher.hexdigest() != digest:
            raise ValueError(f"static asset hash mismatch: {name}")
        paths.add(relative)
    return paths


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("output_dir", nargs="?", default=str(DEFAULT_OUTPUT))
    args = parser.parse_args()

    output_dir = Path(args.output_dir)
    if not output_dir.is_absolute():
        output_dir = ROOT / output_dir

    failures: list[str] = []
    manifest_path = output_dir / "alegria-static-manifest.json"
    sitemap_path = output_dir / "sitemap.xml"
    robots_path = output_dir / "robots.txt"

    for required in [manifest_path, sitemap_path, robots_path]:
        if not required.exists():
            failures.append(f"missing public artifact: {rel(required)}")

    if failures:
        print("PUBLIC_STATIC_OUTPUT: FAILED")
        for failure in failures:
            print(f"- {failure}")
        return 1

    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    origin = str(manifest.get("base_url", ""))
    failures.extend(validate_origin(origin))
    normalized_origin = origin.rstrip("/")

    pages = manifest.get("pages")
    if not isinstance(pages, list) or not pages:
        failures.append("manifest has no public pages")
        pages = []

    expected_html: dict[Path, str] = {}
    expected_urls: set[str] = set()
    if manifest.get("page_count") != len(pages):
        failures.append("manifest page_count does not match listed pages")

    for page in pages:
        if not isinstance(page, dict):
            failures.append("manifest contains malformed page entry")
            continue
        path = str(page.get("canonical_url_path", ""))
        title = str(page.get("title", ""))
        status = str(page.get("status", ""))
        if status != "published":
            failures.append(f"non-published page leaked into public manifest: {path} status={status!r}")
        segments = path.strip("/").split("/") if path != "/" else []
        if (
            not path.startswith("/")
            or "\\" in path
            or "//" in path
            or "?" in path
            or "#" in path
            or any(segment in {".", "..", ""} for segment in segments)
        ):
            failures.append(f"invalid public route: {path!r}")
        else:
            normalized_path = path.rstrip("/") or "/"
            html_rel = Path("index.html") if normalized_path == "/" else Path(normalized_path.lstrip("/")) / "index.html"
            expected_url = normalized_origin + normalized_path
            if normalized_path == "/":
                expected_url = normalized_origin + "/"
            if html_rel in expected_html:
                failures.append(f"duplicate public HTML route: {path}")
            expected_html[html_rel] = expected_url
            expected_urls.add(expected_url)
            if not (output_dir / html_rel).is_file():
                failures.append(f"manifest page has no HTML artifact: {html_rel}")
        if opaque_path(path):
            failures.append(f"opaque internal identifier leaked into public route: {path}")
        if OPAQUE_SEGMENT.fullmatch(title.strip()):
            failures.append(f"opaque internal identifier leaked into public title: {title}")

    sitemap = sitemap_path.read_text(encoding="utf-8")
    if normalized_origin and f"<loc>{normalized_origin}/" not in sitemap:
        failures.append("sitemap does not use manifest base_url")
    if "example.com" in sitemap or "localhost" in sitemap:
        failures.append("sitemap contains placeholder/local origin")
    try:
        xml_root = ET.fromstring(sitemap)
        sitemap_urls = [
            element.text or ""
            for element in xml_root.findall(".//{*}loc")
        ]
        if len(sitemap_urls) != len(expected_urls) or set(sitemap_urls) != expected_urls:
            failures.append("sitemap URLs do not match manifest page URLs")
    except ET.ParseError:
        failures.append("sitemap.xml is not valid XML")

    robots = robots_path.read_text(encoding="utf-8")
    if "User-agent:" not in robots:
        failures.append("robots.txt is malformed")

    # Explicitly listed Astro CSS and content-addressed CMS binary media
    # are public assets. Arbitrary extra JSON/TXT/JS still cannot hitchhike.
    expected_files = set(expected_html) | {
        Path("alegria-static-manifest.json"),
        Path("sitemap.xml"),
        Path("robots.txt"),
    }
    try:
        expected_files.update(verify_manifest_assets(output_dir, manifest))
    except (OSError, ValueError) as error:
        failures.append(str(error))
    if (output_dir / "_alegria-private-preview").exists():
        failures.append("private Astro preview is not a public release")
    # Added only when a candidate is promoted to an immutable release.
    private_marker = Path(".alegria_static_site")
    for artifact in output_dir.rglob("*"):
        relative = artifact.relative_to(output_dir)
        if artifact.is_symlink():
            failures.append(f"symlink in public artifact tree: {relative}")
        elif artifact.is_file() and relative not in expected_files and relative != private_marker:
            if artifact.suffix == ".html":
                failures.append(f"unlisted HTML artifact in public output: {relative}")
            else:
                failures.append(f"unlisted file in public output: {relative}")

    for html_path in output_dir.rglob("*.html"):
        text = html_path.read_text(encoding="utf-8")
        if re.search(r'<html\s+lang=["\'](?:und|)["\']', text, re.IGNORECASE):
            failures.append(f"undefined/empty html language: {rel(html_path)}")
        if "https://example.com" in text or "http://localhost" in text or "https://localhost" in text:
            failures.append(f"placeholder/local origin leaked into HTML: {rel(html_path)}")
        if INTERNAL_ROLE.search(text):
            failures.append(f"internal link-role label leaked into user-visible HTML: {rel(html_path)}")
        canonical = re.search(r'<link\s+rel=["\']canonical["\']\s+href=["\']([^"\']+)', text, re.IGNORECASE)
        if not canonical:
            failures.append(f"missing canonical link: {rel(html_path)}")
        elif canonical.group(1) != expected_html.get(html_path.relative_to(output_dir)):
            failures.append(f"canonical URL does not match manifest route: {rel(html_path)} -> {canonical.group(1)}")

    if failures:
        print("PUBLIC_STATIC_OUTPUT: FAILED")
        for failure in sorted(set(failures)):
            print(f"- {failure}")
        return 1

    print(f"PUBLIC_STATIC_OUTPUT: OK pages={len(pages)} output={rel(output_dir)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
