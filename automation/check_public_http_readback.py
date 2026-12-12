#!/usr/bin/env python3
"""Independently compare deployed HTTPS bytes with the certified public artifact."""
from __future__ import annotations

import argparse
import hashlib
import json
import sys
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

from check_public_static_output import (
    manifest_assets, manifest_route_effects, public_document_paths, validate_origin, verify_manifest_assets,
)


ROOT = Path(__file__).resolve().parents[1]


def public_paths(manifest: dict) -> list[tuple[str, str]]:
    paths = public_document_paths(manifest)
    paths.extend((name, "/" + name) for name in manifest_assets(manifest))
    if len({p for p, _ in paths}) != len(paths):
        raise ValueError("duplicate routes in public manifest")
    return paths


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """Observe the requested URL itself; never certify a redirected document."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def verify(output_dir: Path, *, timeout: float) -> dict:
    manifest = json.loads(
        (output_dir / "alegria-static-manifest.json").read_text(encoding="utf-8")
    )
    origin = str(manifest.get("base_url", "")).rstrip("/")
    problems = validate_origin(origin)
    if problems:
        raise ValueError("; ".join(problems))
    if (output_dir / "_alegria-private-preview").exists():
        raise ValueError("private Astro preview is not a public release")
    verify_manifest_assets(output_dir, manifest)
    if manifest_route_effects(manifest):
        raise ValueError("native route effects require the independent Rust publication verifier")
    opener = urllib.request.build_opener(NoRedirect())
    results = []
    for relative_file, route in public_paths(manifest):
        local_path = output_dir / relative_file
        if not local_path.is_file():
            raise ValueError(f"missing local artifact: {relative_file}")
        local_bytes = local_path.read_bytes()
        url = origin + route
        request = urllib.request.Request(
            url, headers={"User-Agent": "Alegria-Public-Acceptance/1", "Accept-Encoding": "identity"}
        )
        with opener.open(request, timeout=timeout) as response:
            if response.status != 200:
                raise ValueError(f"unexpected HTTP status at {route}: {response.status}")
            if response.geturl() != url:
                raise ValueError(f"response URL differs from canonical route: {route}")
            # Bound readback by the exact expected bytes, including binaries.
            remote_bytes = response.read(len(local_bytes) + 1)
            if len(remote_bytes) != len(local_bytes):
                raise ValueError(f"public content length mismatch at {route}")
            remote_hash = hashlib.sha256(remote_bytes).hexdigest()
        expected_hash = hashlib.sha256(local_bytes).hexdigest()
        if remote_hash != expected_hash:
            raise ValueError(
                f"public content mismatch at {route}: expected sha256={expected_hash}, actual={remote_hash}"
            )
        results.append(
            {"url": url, "status": 200, "sha256": expected_hash, "bytes": len(local_bytes)}
        )
    return {
        "evidence_status": "PASS",
        "checked_at": datetime.now(timezone.utc).isoformat(),
        "origin": origin,
        "published_page_count": len(manifest["pages"]),
        "verified_urls": results,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("output_dir", type=Path)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--timeout", type=float, default=20.0)
    args = parser.parse_args()
    try:
        report = verify(args.output_dir, timeout=args.timeout)
    except (OSError, ValueError, KeyError, json.JSONDecodeError, urllib.error.URLError) as exc:
        print(f"PUBLIC_HTTPS_READBACK: FAILED - {exc}")
        return 1
    if args.report is not None:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"PUBLIC_HTTPS_READBACK: OK pages={report['published_page_count']} urls={len(report['verified_urls'])}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
