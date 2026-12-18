#!/usr/bin/env python3
"""Offline catalog evidence from the exact images of one accepted release.

No runtime credentials, provider connections, catalog installation or Temporal
Starts. Only the current accepted source is authoritative for the release.
The native CLI owns all contract/schema and inventory validation.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile

from check_site_architect_action_matrix import audit_operations
from site_architect_images import BY_OWNER

ROOT = Path(__file__).resolve().parent.parent
WORKER = "alegria-seo-temporal:ci"
EXPORT = "--export-trusted-catalog-v3"
MAX_CATALOG_BYTES = 8 * 1024 * 1024
CI_BIN = ROOT / "app/rust/target/debug"
# Commands (not reconstructed contracts) of the actual native exporters.
PG_EXPORTS = (
    "manual-editorial",
    "truth-review-request",
    "truth-review-submit",
    "verified-truth-commit",
    "verified-support",
    "serp-snapshot",
    "cms-review",
    "site-plan-commit",
    "site-knowledge-reads",
    "knowledge-schema",
    "monitoring",
    "raw-source-registration",
    "truth-source",
)


def capture(args: list[str], *, timeout: int = 60) -> bytes:
    return subprocess.check_output(args, cwd=ROOT, timeout=timeout)


def audit_index(report: dict, source: str) -> dict[str, dict]:
    """Accept only native structural audit rows from the exact complete build."""
    audit_operations(report)
    indexed = {}
    for row in report["operations"]:
        reference = row["operation"]
        key = f'{reference["id"]}@{reference["revision"]}'
        if row["build_id"] != source or row["route_declared"] is not True:
            raise ValueError(f"{key}: release audit lacks exact source or pinned route")
        if any(not re.fullmatch(r"[a-f0-9]{64}", row[field])
               for field in ("contract_hash", "schema_hash")):
            raise ValueError(f"{key}: invalid native contract or schema fingerprint")
        indexed[key] = row
    return indexed


def offline_run() -> list[str]:
    return [
        "docker", "run", "--rm", "--network", "none", "--read-only",
        "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
        "--user", "65532:65532",
    ]


# One inventory for release images and preflight executables. No contract
# schema is recreated in Python; every row comes from the actual Rust owner.
def export_specs() -> list[tuple[str, str, str, str, list[str], list[str]]]:
    specs = []
    for group, owners in (
        ("pure", ("acquisition", "seo-steps", "truth")),
        ("effect", ("dataforseo", "web", "knowledge-vector", "graph", "editorial-provider", "google")),
    ):
        for owner in owners:
            specs.append((group, owner, owner, BY_OWNER[owner].binary, [], [EXPORT]))
    # C07 has its own admission policy and export on the same provider binary.
    specs.append(("effect", "editorial-suggestion", "editorial-provider",
                  BY_OWNER["editorial-provider"].binary, [], ["--export-suggestion-catalog-v3"]))
    for kind in ("semantic", "seo_signals", "commercial_signals"):
        specs.append(("pure", kind, "semantic", BY_OWNER["semantic"].binary,
                      [f"ALEGRIA_SEMANTIC_PURE_WORKER_KIND={kind}"], [EXPORT]))
    for kind in PG_EXPORTS:
        specs.append(("pg", f"pg-{kind}", "pg", BY_OWNER["pg"].binary, [],
                      [f"--export-{kind}-catalog"]))
    specs.append(("publishing", "publishing", "publishing", "temporal_worker",
                  [], ["--publishing-owner", EXPORT]))
    return specs


def export_commands(source: str) -> list[tuple[str, list[str]]]:
    commands = []
    for _, name, owner, _, extra_env, args in export_specs():
        image = WORKER if owner == "publishing" else BY_OWNER[owner].tag(source)
        env_args = [item for value in [f"WORKER_BUILD_ID={source}", *extra_env]
                    for item in ("-e", value)]
        commands.append((name, offline_run() + env_args + [image, *args]))
    return commands


def assert_source(source: str) -> None:
    if not re.fullmatch(r"[a-f0-9]{40}", source) or source == "0" * 40:
        raise ValueError("complete catalog needs an exact nonzero lowercase source SHA")
    if capture(["git", "rev-parse", "HEAD"]).decode().strip() != source:
        raise ValueError("catalog source differs from canonical checkout")


def check_catalog_bytes(data: bytes, label: str) -> None:
    if not 1 <= len(data) <= MAX_CATALOG_BYTES:
        raise ValueError(f"{label}: {len(data)} bytes outside catalog budget {MAX_CATALOG_BYTES}")


def preflight_export(source: str, destination: Path, group: str, *, build_profile: str = "dev") -> None:
    assert_source(source)
    if build_profile not in {"dev", "release"}:
        raise ValueError("invalid native preflight build profile")
    binaries = CI_BIN if build_profile == "dev" else CI_BIN.with_name("release")
    destination.mkdir(parents=True, exist_ok=False)
    for spec_group, name, _, binary, extra_env, args in export_specs():
        if spec_group != group:
            continue
        # Export-only commands use no provider credentials or service URLs.
        data = capture(["env", "-i", "PATH=/usr/bin:/bin", f"WORKER_BUILD_ID={source}",
                        *extra_env, str(binaries / binary), *args])
        check_catalog_bytes(data, name)
        (destination / f"{name}.json").write_bytes(data)
        print(f"NATIVE_OWNER_PREFLIGHT_EXPORT=PASS owner={name} bytes={len(data)}", flush=True)


def preflight_audit(source: str, exports: Path, destination: Path) -> None:
    assert_source(source)
    expected = {f"{name}.json" for _, name, _, _, _, _ in export_specs()}
    if not exports.is_dir() or {p.name for p in exports.iterdir()} != expected:
        raise ValueError("preflight must contain every native export exactly once")
    arguments = []
    for name in sorted(expected):
        path = exports / name
        if not path.is_file() or path.is_symlink() or not 1 <= path.stat().st_size <= MAX_CATALOG_BYTES:
            raise ValueError(f"invalid preflight export: {name}")
        arguments += ["--export-file", str(path.resolve())]
    cli = ["env", "-i", "PATH=/usr/bin:/bin", str(CI_BIN / "cli_tools"), "site-architect"]
    catalog = capture(cli + ["catalog-assemble", "--source-sha", source, *arguments])
    check_catalog_bytes(catalog, "complete catalog")
    destination.mkdir(parents=True, exist_ok=False)
    path = destination / "trusted-owner-catalog.json"
    path.write_bytes(catalog)
    audit = capture(cli + ["catalog-audit", "--catalog-file", str(path.resolve())])
    report = json.loads(audit)
    product, planned = validate_complete_audit(report, source)
    (destination / "trusted-owner-catalog-audit.json").write_bytes(audit)
    print(f"NATIVE_OWNER_CATALOG_PREFLIGHT=PASS product={product} internal=3 "
          f"exports={len(expected)} planned={planned - product} bytes={len(catalog)} "
          f"limit={MAX_CATALOG_BYTES} source_sha={source} readiness=NOT_CHECKED")


def validate_complete_audit(report: dict, source: str) -> tuple[int, int]:
    indexed = audit_index(report, source)
    matrix = json.loads((ROOT / "app/rust/crates/seo_application/src/site_architect/"
                         "site_architect_action_matrix_v1.json").read_text(encoding="utf-8"))
    planned_product = {op for row in matrix["candidates"] for op in row["operations"]}
    declared = set(matrix["declared_rust_contracts"])
    if not declared <= planned_product:
        raise ValueError("native source declaration outside product matrix")
    product = len(declared)
    # The native assembler also verifies exact operation identities and
    # full descriptor bytes; the Python report cannot confer readiness.
    # Do not allow an unexpected public operation to replace a declared one.
    if not declared <= indexed.keys() or len(indexed) != product + 3:
        raise ValueError("complete native catalog audit has incorrect build or inventory")
    return product, len(planned_product)


def assemble(source: str, destination: Path) -> None:
    assert_source(source)
    # The unified release job has already verified the same-run Publishing
    # image and attested its archive. Check every export image again.
    owners = dict.fromkeys(row[2] for row in export_specs() if row[2] != "publishing")
    images = [BY_OWNER[owner].tag(source) for owner in owners] + [WORKER]
    for image in images:
        label = capture([
            "docker", "image", "inspect", "--format",
            '{{index .Config.Labels "by.alegria.source-head-sha"}}', image,
        ]).decode().strip()
        if label != source:
            raise ValueError(f"native export source mismatch: {image}")
    destination.mkdir(parents=True, exist_ok=True)
    names = ("trusted-owner-catalog.json", "trusted-owner-catalog-audit.json")
    if any((destination / name).exists() for name in names):
        raise ValueError("refuse to overwrite existing catalog release evidence")
    with tempfile.TemporaryDirectory(prefix="site-architect-owner-exports-") as directory:
        root = Path(directory)
        root.chmod(0o755)
        arguments: list[str] = []
        for name, command in export_commands(source):
            data = capture(command)
            check_catalog_bytes(data, name)
            path = root / f"{name}.json"
            path.write_bytes(data)
            path.chmod(0o644)
            arguments += ["--export-file", f"/exports/{path.name}"]
            print(f"NATIVE_OWNER_EXPORT=PASS owner={name} bytes={len(data)}", flush=True)
        cli = offline_run() + [
            "--mount", f"type=bind,src={root},dst=/exports,readonly",
            "--entrypoint", "/usr/local/bin/cli_tools", WORKER, "site-architect",
        ]
        catalog = capture(cli + ["catalog-assemble", "--source-sha", source, *arguments])
        check_catalog_bytes(catalog, "complete catalog")
        (root / names[0]).write_bytes(catalog)
        (root / names[0]).chmod(0o644)
        audit = capture(cli + ["catalog-audit", "--catalog-file", f"/exports/{names[0]}"])
        report = json.loads(audit)
        product, planned_product_count = validate_complete_audit(report, source)
        (destination / names[0]).write_bytes(catalog)
        (destination / names[1]).write_bytes(audit)
        print(f"NATIVE_OWNER_CATALOG=PASS product={product} internal=3 exports={len(export_commands(source))} "
              f"planned={planned_product_count - product} bytes={len(catalog)} "
              f"sha256={hashlib.sha256(catalog).hexdigest()} "
              f"source_sha={source} readiness=NOT_CHECKED")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-sha", required=True)
    parser.add_argument("--destination", required=True, type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--preflight-export", choices=("pure", "effect", "pg", "publishing"))
    mode.add_argument("--preflight-audit", type=Path, metavar="EXPORTS_DIR")
    parser.add_argument("--build-profile", choices=("dev", "release"))
    args = parser.parse_args()
    if args.build_profile and not args.preflight_export:
        parser.error("--build-profile requires --preflight-export")
    if args.preflight_export:
        preflight_export(args.source_sha, args.destination, args.preflight_export,
                         build_profile=args.build_profile or "dev")
    elif args.preflight_audit is not None:
        preflight_audit(args.source_sha, args.preflight_audit, args.destination)
    else:
        assemble(args.source_sha, args.destination)


if __name__ == "__main__":
    main()
