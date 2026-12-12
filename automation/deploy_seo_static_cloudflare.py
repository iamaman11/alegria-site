#!/usr/bin/env python3
"""Explicit Cloudflare Workers Static Assets upload of a certified Alegria release.

This command is a deployment *adapter*, not a second site builder. An actual
approved, immutable release must already exist. It does not set CMS published
status; the canonical finalizer still requires independent HTTPS evidence.
"""
from __future__ import annotations

import argparse
import json
import os
import re
from pathlib import Path
import subprocess
import sys
import tempfile
import shutil
import time

from check_public_http_readback import public_paths, verify
from check_public_static_output import validate_origin, verify_manifest_assets

ROOT = Path(__file__).resolve().parents[1]
CLOUD_CONFIG = ROOT / "infra" / "cloudflare" / "seo-static"
EXPECTED_ACCOUNT = "78e5fcb3762c1473113d51838556da74"
EXPECTED_ORIGIN = "https://alegria-seo-staging.alegria-site.workers.dev"
# Static sites have their own Worker namespace, separate from the MCP
# resource Worker and every other account. An installed origin, not caller
# HTML or a deployment argument, determines the exact native destination.
STATIC_WORKER = re.compile(r"alegria-seo-[a-z0-9](?:[a-z0-9-]{0,49}[a-z0-9])?")


def static_worker_name(origin: str) -> str:
    prefix = "https://"
    suffix = ".alegria-site.workers.dev"
    if not origin.startswith(prefix) or not origin.endswith(suffix):
        raise ValueError("origin must belong to the dedicated static Worker namespace")
    name = origin[len(prefix):-len(suffix)]
    if not STATIC_WORKER.fullmatch(name) or len(name) > 63:
        raise ValueError("origin must identify one valid dedicated static Worker")
    return name


def validate_release(directory: Path, *, root: Path, expected_origin: str) -> Path:
    release = directory.resolve(strict=True)
    release_root = root.resolve(strict=True)
    if release.parent != release_root or not release.is_dir():
        raise ValueError("release must be an immediate immutable child of SEO_STATIC_RELEASE_ROOT")
    if not release.name.endswith("-published"):
        raise ValueError("only immutable -published releases may be deployed")
    if (release / "_alegria-private-preview").exists():
        raise ValueError("private Astro preview is not a public release")
    marker = release / ".alegria_static_site"
    if not marker.is_file() or marker.is_symlink() or marker.read_bytes() != b"alegria_immutable_release@1\n":
        raise ValueError("release is missing the canonical immutable marker")
    manifest_file = release / "alegria-static-manifest.json"
    if not manifest_file.is_file() or manifest_file.is_symlink():
        raise ValueError("release is missing a regular manifest file")
    manifest = json.loads(manifest_file.read_text(encoding="utf-8"))
    origin = str(manifest.get("base_url", "")).rstrip("/")
    static_worker_name(expected_origin)
    if validate_origin(origin) or origin != expected_origin:
        raise ValueError("release origin must match the installed static Worker destination")
    pages = manifest.get("pages")
    if not isinstance(pages, list) or not pages or manifest.get("page_count") != len(pages):
        raise ValueError("release manifest must contain non-empty, matching page_count")
    if any(not isinstance(p, dict) or p.get("status") != "published" for p in pages):
        raise ValueError("only pages with actual published status are permitted")
    if any(p.is_symlink() for p in release.rglob("*")):
        raise ValueError("release tree must not contain symlinks")
    verify_manifest_assets(release, manifest)
    return release


def preflight(release: Path) -> None:
    result = subprocess.run(
        [sys.executable, str(ROOT / "automation" / "check_public_static_output.py"), str(release)],
        cwd=ROOT, check=False,
    )
    if result.returncode != 0:
        raise ValueError("canonical public static output validation failed")


def prepare_public_assets(release: Path, destination: Path) -> Path:
    """Copy only website assets: release ledger/marker are never public."""
    if (release / "_alegria-private-preview").exists():
        raise ValueError("private Astro preview is not a public release")
    manifest = json.loads((release / "alegria-static-manifest.json").read_text(encoding="utf-8"))
    verify_manifest_assets(release, manifest)
    destination.mkdir(parents=True, exist_ok=False)
    for item in release.rglob("*"):
        relative = item.relative_to(release)
        if relative.name == "alegria-static-manifest.json" or any(
            part.startswith(".") for part in relative.parts
        ):
            continue
        target = destination / relative
        if item.is_dir():
            target.mkdir(parents=True, exist_ok=True)
        elif item.is_file() and not item.is_symlink():
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(item, target)
        else:
            raise ValueError(f"unsupported asset in immutable release: {relative}")
    # The release manifest owns the public route set. Incremental publication
    # may start at a nested route; never add an unapproved synthetic homepage.
    expected = {Path(relative) for relative, _ in public_paths(manifest)}
    actual = {item.relative_to(destination) for item in destination.rglob("*") if item.is_file()}
    if actual != expected:
        raise ValueError("public assets must exactly match the published manifest routes")
    verify_manifest_assets(destination, manifest)
    return destination


def prepare_cf_project(project: Path) -> Path:
    """One native build workspace; reuse only installed, pinned dependencies.

    The packaged source and its node_modules can be read-only. Vite caches
    and .cloudflare build output belong to this fresh workspace, never to
    another site or a previously built deployment.
    """
    project.mkdir(parents=True, exist_ok=False)
    for name in ("package.json", "cloudflare.config.ts", "vite.config.ts", "build-entry.js", "route-worker.ts"):
        source = CLOUD_CONFIG / name
        if not source.is_file() or source.is_symlink():
            raise ValueError(f"installed Cloudflare build input missing: {name}")
        shutil.copyfile(source, project / name)
    installed = CLOUD_CONFIG / "node_modules"
    if not installed.is_dir():
        raise ValueError("pinned Cloudflare dependencies missing")
    modules = project / "node_modules"
    modules.mkdir()
    # Do not symlink the node_modules directory itself: Vite's .vite-temp
    # and caches must be writable and unique to this invocation.
    for entry in installed.iterdir():
        if entry.name.startswith(".") and entry.name != ".bin":
            continue
        target = entry.resolve(strict=True)
        (modules / entry.name).symlink_to(target, target_is_directory=target.is_dir())
    return project


def run_cf_deploy(
    cf_binary: Path, release: Path, *, origin: str, dry_run: bool = False,
) -> bool:
    """Native cf build + prebuilt deploy to exactly the installed origin.

    Offline acceptance exercises the exact prebuilt CLI command with its
    supported --dry-run switch; it never performs a provider effect.
    """
    name = static_worker_name(origin)
    manifest = json.loads((release / "alegria-static-manifest.json").read_text(encoding="utf-8"))
    if manifest.get("base_url") != origin:
        raise ValueError("deployment origin differs from immutable release")
    with tempfile.TemporaryDirectory(prefix="alegria-cloudflare-assets-") as directory:
        workspace = Path(directory)
        print("SEO_CLOUDFLARE_STAGE=prepare_assets", flush=True)
        public = prepare_public_assets(release, workspace / "public")
        project = prepare_cf_project(workspace / "project")
        home = workspace / "home"
        home.mkdir()
        env = os.environ.copy()
        env["CI"] = "1"
        env["HOME"] = str(home)
        env["XDG_CACHE_HOME"] = str(home / "cache")
        env["npm_config_cache"] = str(home / "npm")
        env["npm_config_offline"] = "true"
        env["ALEGRIA_CF_PUBLIC_DIR"] = str(public)
        env["ALEGRIA_CF_WORKER_NAME"] = name
        # Derive only from the same immutable manifest, never ambient env.
        # The native Rust publication owner independently verifies the
        # resulting HTTP statuses before any CMS state is changed.
        env["ALEGRIA_CF_ROUTE_EFFECTS_JSON"] = json.dumps(manifest.get("route_effects", []))
        print("SEO_CLOUDFLARE_STAGE=build", flush=True)
        built = subprocess.run(
            [str(cf_binary), "build"], cwd=project, env=env, check=False
        )
        if built.returncode != 0:
            return False
        print("SEO_CLOUDFLARE_STAGE=asset_gate", flush=True)
        # cf --prebuilt must use a real validated Build Output, not stale artifacts.
        if not (project / ".cloudflare/output/v0/config.json").is_file():
            return False
        output_assets = project / ".cloudflare/output/v0/workers/default/assets"
        if not output_assets.is_dir():
            return False
        # Only the exact approved asset set may be published. A stale build
        # output can contain extra routes even when every expected file matches.
        # Reject symlinks as well as missing, altered or unexpected assets.
        source_files = {
            source.relative_to(public)
            for source in public.rglob("*")
            if source.is_file()
        }
        # Vite emits an unreferenced empty JS entry for build-entry.js.
        # Remove only this provably empty synthetic chunk; never deploy it
        # or exempt arbitrary additional files from the approved asset set.
        for entry in output_assets.glob("assets/build-entry-*.js"):
            if not entry.is_file() or entry.is_symlink() or entry.read_bytes().strip():
                return False
            entry.unlink()
        built_entries = list(output_assets.rglob("*"))
        if any(entry.is_symlink() for entry in built_entries):
            return False
        built_files = {
            entry.relative_to(output_assets)
            for entry in built_entries
            if entry.is_file()
        }
        if source_files != built_files:
            return False
        for relative in source_files:
            if (output_assets / relative).read_bytes() != (public / relative).read_bytes():
                return False
        if (output_assets / "alegria-static-manifest.json").exists() or (
            output_assets / ".alegria_static_site"
        ).exists():
            return False
        command = [str(cf_binary), "deploy", "--prebuilt", "--mode", "production"]
        if dry_run:
            command.append("--dry-run")
        else:
            print("SEO_CLOUDFLARE_STAGE=upload", flush=True)
        uploaded = subprocess.run(command, cwd=project, env=env, check=False)
        return uploaded.returncode == 0


def verify_with_retry(release: Path) -> dict:
    """Bounded propagation wait, never another deployment on readback failure."""
    print("SEO_CLOUDFLARE_STAGE=https_readback", flush=True)
    for delay in (1, 3, None):
        try:
            return verify(release, timeout=20.0)
        except (OSError, ValueError, KeyError):
            if delay is None:
                raise
            time.sleep(delay)
    raise AssertionError("unreachable readback retry state")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("--release-root", type=Path, required=True)
    parser.add_argument("--previous-release", type=Path)
    parser.add_argument("--deploy", action="store_true", help="explicitly allow Cloudflare deployment")
    parser.add_argument("--upload-only", action="store_true",
                        help="independent Publishing delivery; no readback or implicit rollback")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args(argv)
    if args.upload_only and (not args.deploy or args.previous_release is not None or args.report is not None):
        parser.error("--upload-only requires --deploy and excludes --previous-release and --report")

    try:
        print("SEO_CLOUDFLARE_STAGE=preflight", flush=True)
        # The native upload path has no staging fallback. The installed
        # owner is bound to this exact public origin before reservation.
        origin = os.environ.get("SEO_STATIC_BASE_URL", "") if args.upload_only else EXPECTED_ORIGIN
        static_worker_name(origin)
        release = validate_release(args.release, root=args.release_root, expected_origin=origin)
        preflight(release)
        manifest = json.loads((release / "alegria-static-manifest.json").read_text(encoding="utf-8"))
        if manifest.get("route_effects") and args.deploy and not args.upload_only:
            raise ValueError("native route effects require --upload-only and independent Rust verification")
        previous = None
        if args.previous_release is not None:
            previous = validate_release(
                args.previous_release, root=args.release_root, expected_origin=origin
            )
            preflight(previous)

        if not args.deploy:
            # Exercise the exact same public-only asset extraction and route
            # set check as the real upload. Never start cf or need credentials.
            with tempfile.TemporaryDirectory(prefix="alegria-cloudflare-preflight-") as directory:
                prepare_public_assets(release, Path(directory) / "public")
                if previous is not None:
                    prepare_public_assets(previous, Path(directory) / "previous")
            print("SEO_CLOUDFLARE_DEPLOY: PREFLIGHT_ONLY; no public change made")
            return 0

        if os.environ.get("CLOUDFLARE_ACCOUNT_ID") != EXPECTED_ACCOUNT:
            raise ValueError("CLOUDFLARE_ACCOUNT_ID must match the dedicated Alegria account")
        if not os.environ.get("CLOUDFLARE_API_TOKEN"):
            raise ValueError("CLOUDFLARE_API_TOKEN is required; never put it in the repository")
        cf = CLOUD_CONFIG / "node_modules" / ".bin" / "cf"
        if not cf.is_file():
            raise ValueError("pinned cf CLI missing; install infra/cloudflare/seo-static dependencies")

        # Native Publishing separates a single provider upload from the
        # independent verification and explicitly authorized rollback effects.
        # Neither an ambiguous upload nor a readback failure can cause a
        # second deployment here. The owner retains its durable reservation.
        if args.upload_only:
            if not run_cf_deploy(cf, release, origin=origin):
                raise RuntimeError("Cloudflare CLI deployment returned non-zero")
            print("SEO_CLOUDFLARE_DEPLOY: UPLOAD_ACKNOWLEDGED")
            return 0

        try:
            if not run_cf_deploy(cf, release, origin=origin):
                raise RuntimeError("Cloudflare CLI deployment returned non-zero")
            report = verify_with_retry(release)
        except Exception:
            if previous is not None:
                print("SEO_CLOUDFLARE_STAGE=rollback", flush=True)
                if not run_cf_deploy(cf, previous, origin=origin):
                    raise RuntimeError("Cloudflare rollback failed; manual recovery required")
                verify_with_retry(previous)
            else:
                print(
                    "WARNING: first deployment has no prior release; inspect the live Worker "
                    "before any CMS publication", file=sys.stderr
                )
            raise

        if args.report is not None:
            args.report.parent.mkdir(parents=True, exist_ok=True)
            args.report.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"SEO_CLOUDFLARE_DEPLOY: HTTPS_VERIFIED pages={report['published_page_count']}")
        return 0
    except Exception as exc:  # Fail closed on unexpected provider/validation errors.
        print(f"SEO_CLOUDFLARE_DEPLOY: FAILED - {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
