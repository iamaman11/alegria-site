#!/usr/bin/env python3
"""Offline catalog evidence from the exact images of one accepted release.

No credentials, provider connections, catalog installation or Temporal Starts.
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

ROOT = Path(__file__).resolve().parent.parent
WORKER = "alegria-seo-temporal:ci"
EXPORT = "--export-trusted-catalog-v3"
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


def capture(args: list[str]) -> bytes:
    return subprocess.check_output(args, cwd=ROOT, timeout=60)


def offline_run() -> list[str]:
    return [
        "docker", "run", "--rm", "--network", "none", "--read-only",
        "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
        "--user", "65532:65532",
    ]


def export_commands(source: str) -> list[tuple[str, list[str]]]:
    commands: list[tuple[str, list[str]]] = []
    for owner in ("acquisition", "seo-steps", "truth", "dataforseo", "web",
                  "knowledge-vector", "editorial-provider", "google"):
        tag = f"alegria-site-architect-{owner}:{source}"
        commands.append((owner, offline_run() + [
            "-e", f"WORKER_BUILD_ID={source}", tag, EXPORT,
        ]))
    semantic = f"alegria-site-architect-semantic:{source}"
    for kind in ("semantic", "seo_signals", "commercial_signals"):
        commands.append((kind, offline_run() + [
            "-e", f"WORKER_BUILD_ID={source}",
            "-e", f"ALEGRIA_SEMANTIC_PURE_WORKER_KIND={kind}", semantic, EXPORT,
        ]))
    pg = f"alegria-site-architect-pg:{source}"
    for kind in PG_EXPORTS:
        commands.append((f"pg-{kind}", offline_run() + [
            "-e", f"WORKER_BUILD_ID={source}", pg, f"--export-{kind}-catalog",
        ]))
    commands.append(("publishing", offline_run() + [
        "-e", f"WORKER_BUILD_ID={source}", WORKER, "--publishing-owner", EXPORT,
    ]))
    return commands


def assemble(source: str, destination: Path) -> None:
    if not re.fullmatch(r"[a-f0-9]{40}", source) or source == "0" * 40:
        raise ValueError("complete catalog needs an exact nonzero lowercase source SHA")
    if capture(["git", "rev-parse", "HEAD"]).decode().strip() != source:
        raise ValueError("catalog source differs from canonical checkout")
    # Same-run Worker archive has already been attested and loaded by the
    # release job. Check every export image against this exact source again.
    images = [f"alegria-site-architect-{owner}:{source}" for owner in (
        "acquisition", "seo-steps", "truth", "dataforseo", "web",
        "knowledge-vector", "editorial-provider", "google", "semantic", "pg",
    )] + [WORKER]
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
            if not data:
                raise ValueError(f"empty native export: {name}")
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
        (root / names[0]).write_bytes(catalog)
        (root / names[0]).chmod(0o644)
        audit = capture(cli + ["catalog-audit", "--catalog-file", f"/exports/{names[0]}"])
        report = json.loads(audit)
        rows = report["operations"]
        matrix = json.loads((ROOT / "app/rust/crates/seo_application/src/site_architect/"
                             "site_architect_action_matrix_v1.json").read_text(encoding="utf-8"))
        planned_product = {op for row in matrix["candidates"] for op in row["operations"]}
        declared = set(matrix["declared_rust_contracts"])
        if not declared <= planned_product:
            raise ValueError("native source declaration outside product matrix")
        product = len(declared)
        # The native assembler already requires the exact canonical set,
        # including its three internal operations; this check does not
        # substitute a count for native identity/schema validation.
        if (report["status"] != "structurally_valid_only" or len(rows) != product + 3
                or any(row["build_id"] != source or row["route_declared"] is not True
                       for row in rows)):
            raise ValueError("complete native catalog audit has incorrect build or inventory")
        # No trusted root writes. Evidence is released only after both native
        # validation passes, and the catalog is attested by this same workflow.
        (destination / names[0]).write_bytes(catalog)
        (destination / names[1]).write_bytes(audit)
        print(f"NATIVE_OWNER_CATALOG=PASS product={product} internal=3 exports={len(export_commands(source))} "
              f"planned={len(planned_product) - product} bytes={len(catalog)} "
              f"sha256={hashlib.sha256(catalog).hexdigest()} "
              f"source_sha={source} readiness=NOT_CHECKED")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-sha", required=True)
    parser.add_argument("--destination", required=True, type=Path)
    args = parser.parse_args()
    assemble(args.source_sha, args.destination)


if __name__ == "__main__":
    main()
