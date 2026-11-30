#!/usr/bin/env python3
"""Enforce one product release version without rewriting immutable wire schemas.

The Rust workspace and the Cloudflare MCP are two distributions of the same
siteArchitect product. Temporal Workflow types, SQL migrations and owner DTO
revisions are independent persisted protocol identities, not app versions.
"""

from __future__ import annotations

import json
import re
import tomllib
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
SEMVER = re.compile(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)")


def checked_version(root: Path = ROOT) -> tuple[str, int]:
    rust = root / "app/rust"
    mcp = root / "infra/cloudflare/site-architect-mcp"
    workspace = tomllib.loads((rust / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
    release = workspace["package"]["version"]
    if not isinstance(release, str) or not SEMVER.fullmatch(release):
        raise ValueError("workspace product release must be an exact MAJOR.MINOR.PATCH")

    members = workspace["members"]
    if not isinstance(members, list) or not members or len(members) != len(set(members)):
        raise ValueError("workspace membership is missing or duplicated")
    for member in members:
        if not isinstance(member, str) or not re.fullmatch(r"(?:crates|services)/[a-z0-9_]+", member):
            raise ValueError("noncanonical workspace member path")
        package = tomllib.loads((rust / member / "Cargo.toml").read_text(encoding="utf-8"))["package"]
        if package.get("version") != {"workspace": True}:
            raise ValueError(f"{member}: package version must inherit workspace.package.version")
    manifests = set((rust / "crates").glob("*/Cargo.toml")) | set((rust / "services").glob("*/Cargo.toml"))
    expected = {rust / member / "Cargo.toml" for member in members}
    if expected - manifests:
        missing = sorted(str(p.relative_to(rust)) for p in expected - manifests)
        raise ValueError(f"Missing declared Rust workspace members: {missing}")
    # Retired stand-alone packages outside the workspace must still match the
    # release, but must not be silently promoted to active CI build members.
    for manifest in manifests - expected:
        package = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
        if package.get("version") != release:
            raise ValueError(f"{manifest.relative_to(root)}: stand-alone package version differs")

    package = json.loads((mcp / "package.json").read_text(encoding="utf-8"))
    lock = json.loads((mcp / "package-lock.json").read_text(encoding="utf-8"))
    if not (package.get("version") == lock.get("version")
            == lock.get("packages", {}).get("", {}).get("version") == release):
        raise ValueError("Cloudflare MCP package/lock and Rust release versions differ")
    source = (mcp / "src/index.ts").read_text(encoding="utf-8")
    if 'version: packageInfo.version' not in source or 'from "../package.json"' not in source:
        raise ValueError("MCP serverInfo version must use the package release version")
    return release, len(members)


def main() -> None:
    version, members = checked_version()
    print(f"SITE_ARCHITECT_PRODUCT_VERSION PASS {version}: {members} Rust packages + Cloudflare MCP")


if __name__ == "__main__":
    main()
