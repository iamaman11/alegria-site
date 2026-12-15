#!/usr/bin/env python3
"""Offline catalog evidence from the exact images of one accepted release.

No runtime credentials, provider connections, catalog installation or Temporal
Starts. GitHub release evidence is read with the existing CI token.
The native CLI owns all contract/schema and inventory validation.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

from check_site_architect_action_matrix import audit_operations

ROOT = Path(__file__).resolve().parent.parent
WORKER = "alegria-seo-temporal:ci"
EXPORT = "--export-trusted-catalog-v3"
MAX_CATALOG_BYTES = 8 * 1024 * 1024
CI_BIN = ROOT / "app/rust/target/debug"
PUBLISHING_CUTOVER_SOURCE = "f9c8cc707c7e70f85b191e9563e1a317cdf26a0e"
# Exact signed baseline #1450; normative #150 / matrix PUB-01 and PUB-03.
# This is release evidence only: no old route, runtime alias or recipe migration.
PUBLISHING_RETIREMENTS = {
    "publishing.artifact.materialize@1": (
        "0d94a02f2750e577edf23273674496ce22cc1648d680b311117a77f681c9b7ab",
        "75f80f6942211d466319f7f60a1f2df432d576aa190951101e62ef8c80efd4ab",
        ("publishing.preview.build@1", "publishing.release.prepare@1"),
        "Canonical Astro artifact produced from the exact site revision; separate preview and preparation.",
    ),
    "publishing.release.check@1": (
        "5ca7aa1a043be1d5021cefb02da83cc1acc1c364337235237cd32bf12f5db623",
        "4bae7f0e69dfd6ecdfea030a824fccb5b2ad53547594446d11bdf87cbf63deec",
        ("publishing.release.check_astro@1",),
        "Replace historical release check with the native Astro artifact admission.",
    ),
    "publishing.release.deliver@1": (
        "be6feba8e2503399c03cb4ec4d5561e72e54c6741b145aa01a7733c4965403dc",
        "665f838308cd48a7cccdb6a5f8c7be8df2eeec3a7946431729cc5e430845f731",
        ("publishing.release.deliver_astro@1",),
        "Replace the old delivery contract with exact Astro delivery.",
    ),
    "publishing.release.rollback@1": (
        "eb5d572c15639e050700d62a4573a22ce45bb26d854bcf9164680bf25e5ce946",
        "c2d6f93252e505aadf26ebf8703cad62674283242b35d57f4ff4f8d551c47c70",
        ("publishing.release.prepare@1", "publishing.release.check_astro@1", "publishing.release.deliver_astro@1", "publishing.release.verify_astro@1"),
        "No legacy rollback operation; an explicitly chosen business revision requires a new prepared, checked, delivered and independently verified publication.",
    ),
    "publishing.release.verify@1": (
        "d68b68ac9abae992ac8b49a30cf4d5413def9d1dc84b9a755d78af4b5eb661dc",
        "027c653318481be3f826638eb5e22680923e999d45165768acbbee8e8e87ed9a",
        ("publishing.release.verify_astro@1",),
        "Use the independent native Astro delivery readback.",
    ),
    "publishing.render_candidate@1": (
        "24239ded270d623396619698a4931cca5768ad82bca3f00901b06c7be2650cce",
        "6d8eecfa798fc5b9753e3cf92b1c1d774f343759ade95fc232bf0d8a235e0e1a",
        ("publishing.preview.build@1", "publishing.preview.validate@1"),
        "Replace historical renderer with the canonical Astro preview and validation.",
    ),
}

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


def compare_release_audits(previous: dict, previous_source: str,
                           candidate: dict, candidate_source: str) -> dict:
    """Compare native fingerprints, not build IDs or source-text hashes.

    Existing exact revisions are immutable. Retiring a revision is permitted
    when its operation has a higher revision in the candidate; the old recipe
    is explicitly incompatible, never silently redirected. Deleting a whole
    operation requires a separate reviewed retirement decision before release.
    """
    before = audit_index(previous, previous_source)
    after = audit_index(candidate, candidate_source)
    unchanged = []
    retired = []
    retired_operations = []
    added = sorted(set(after) - set(before))
    errors = []
    for key, old in sorted(before.items()):
        if key in after:
            new = after[key]
            changed = [field for field in ("owner", "contract_hash", "schema_hash",
                                           "inputs", "outputs", "failure")
                       if old[field] != new[field]]
            if changed:
                errors.append(f"{key}: same revision changed {', '.join(changed)}")
            else:
                unchanged.append(key)
            continue
        op = old["operation"]
        successors = sorted(
            candidate_key for candidate_key, row in after.items()
            if row["operation"]["id"] == op["id"]
            and row["operation"]["revision"] > op["revision"]
        )
        if not successors:
            decision = PUBLISHING_RETIREMENTS.get(key) if previous_source == PUBLISHING_CUTOVER_SOURCE else None
            if decision is None:
                errors.append(f"{key}: removed without higher revision; reviewed retirement required")
                continue
            contract_hash, schema_hash, replacements, reason = decision
            if (old["contract_hash"] != contract_hash or old["schema_hash"] != schema_hash
                    or any(replacement not in after for replacement in replacements)):
                errors.append(f"{key}: reviewed retirement does not match signed baseline or replacement inventory")
                continue
            retired_operations.append({"operation": key, "successors": list(replacements),
                                       "reason": reason,
                                       "saved_recipe": "incompatible_requires_reauthoring"})
        else:
            retired.append({"operation": key, "successors": successors,
                            "saved_recipe": "incompatible_requires_explicit_revision"})
    # Disallow reintroducing a lower version while moving the operation forward.
    for key in added:
        op = after[key]["operation"]
        if any(row["operation"]["id"] == op["id"]
               and row["operation"]["revision"] > op["revision"]
               for row in before.values()):
            errors.append(f"{key}: lower revision introduced after a higher released revision")
    if errors:
        raise ValueError("release contract compatibility denied:\n" + "\n".join(errors))
    return {"schema_revision": 1, "status": "structural_contracts_checked",
            "previous_source_sha": previous_source, "candidate_source_sha": candidate_source,
            "unchanged": unchanged, "added": added, "retired_revisions": retired,
            "retired_operations": retired_operations,
            "semantic_compatibility": "requires_owner_review",
            "runtime_readiness": "not_checked"}


def gh_pages(endpoint: str) -> list[dict]:
    pages = json.loads(capture(["gh", "api", "--paginate", "--slurp", endpoint]))
    if not isinstance(pages, list) or not all(isinstance(page, dict) for page in pages):
        raise ValueError("unexpected GitHub API pagination response")
    return pages


def previous_release_catalog(destination: Path, source: str) -> tuple[str, int, Path]:
    """Select the most recent prior successful package, never an older fallback."""
    repo = os.environ["GITHUB_REPOSITORY"]
    run_id = int(os.environ["GITHUB_RUN_ID"])
    current = json.loads(capture(["gh", "api", f"repos/{repo}/actions/runs/{run_id}"]))
    if current["event"] == "pull_request":
        if (os.environ.get("GITHUB_BASE_REF") != "main"
                or capture(["git", "rev-parse", "HEAD"]).decode().strip() != source
                or capture(["git", "rev-parse", "HEAD^2"]).decode().strip() != current["head_sha"]):
            raise ValueError("release comparison requires exact PR merge checkout targeting main")
    elif (current["event"] not in ("push", "workflow_dispatch")
          or current["head_sha"] != source or current["head_branch"] != "main"):
        raise ValueError("release comparison requires exact main packaging run")
    endpoint = (f"repos/{repo}/actions/workflows/{current['workflow_id']}/runs"
                "?branch=main&status=success&per_page=100")
    runs = [run for page in gh_pages(endpoint) for run in page["workflow_runs"]
            if run["id"] != run_id and run["head_branch"] == "main"
            and run["event"] in ("push", "workflow_dispatch")]
    for run in sorted(runs, key=lambda row: row["run_number"], reverse=True):
        prior_id = run["id"]
        jobs = [job for page in gh_pages(f"repos/{repo}/actions/runs/{prior_id}/jobs?per_page=100")
                for job in page["jobs"]]
        if not any(job["name"] == "package-site-architect" and job["conclusion"] == "success"
                   for job in jobs):
            continue
        previous_source = run["head_sha"]
        if not re.fullmatch(r"[a-f0-9]{40}", previous_source) or previous_source == "0" * 40:
            raise ValueError("previous release source SHA is invalid")
        capture(["git", "merge-base", "--is-ancestor", previous_source, source])
        artifacts = [artifact for page in gh_pages(
            f"repos/{repo}/actions/runs/{prior_id}/artifacts?per_page=100")
            for artifact in page["artifacts"]]
        small = f"site-architect-catalog-{previous_source}"
        full = f"site-architect-images-{previous_source}"
        # Existing releases signed the same catalog inside the image artifact.
        # Prefer the small same-run copy in newer releases, not another release.
        matches = [artifact for artifact in artifacts if artifact["name"] == small]
        if not matches:
            matches = [artifact for artifact in artifacts if artifact["name"] == full]
        if len(matches) != 1 or matches[0]["expired"] is not False:
            raise ValueError(f"previous release {prior_id} catalog unavailable; no older fallback")
        capture(["gh", "run", "download", str(prior_id), "--repo", repo,
                 "--name", matches[0]["name"], "--dir", str(destination)], timeout=600)
        path = destination / "trusted-owner-catalog.json"
        if not path.is_file() or path.stat().st_size not in range(1, MAX_CATALOG_BYTES + 1):
            raise ValueError("previous release catalog missing or outside native size budget")
        capture(["gh", "attestation", "verify", str(path), "-R", repo,
                 "--signer-workflow", f"{repo}/.github/workflows/ci.yml",
                 "--source-digest", previous_source, "--source-ref", "refs/heads/main",
                 "--deny-self-hosted-runners"])
        return previous_source, prior_id, path
    raise ValueError("no prior successful siteArchitect package; explicit reviewed bootstrap required")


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
    for group, owner, binary in (
        ("pure", "acquisition", "temporal_acquisition_pure"),
        ("pure", "seo-steps", "temporal_seo_steps_pure"),
        ("pure", "truth", "temporal_truth_pure"),
        ("effect", "dataforseo", "temporal_dataforseo"),
        ("effect", "web", "temporal_web_fetch"),
        ("effect", "knowledge-vector", "temporal_knowledge_vector"),
        ("effect", "graph", "temporal_graph_owner"),
        ("effect", "editorial-provider", "temporal_editorial_provider"),
        ("effect", "google", "gsc_sync"),
    ):
        specs.append((group, owner, owner, binary, [], [EXPORT]))
    for kind in ("semantic", "seo_signals", "commercial_signals"):
        specs.append(("pure", kind, "semantic", "temporal_semantic_pure",
                      [f"ALEGRIA_SEMANTIC_PURE_WORKER_KIND={kind}"], [EXPORT]))
    for kind in PG_EXPORTS:
        specs.append(("pg", f"pg-{kind}", "pg", "temporal_pg_effects", [],
                      [f"--export-{kind}-catalog"]))
    specs.append(("publishing", "publishing", "publishing", "temporal_worker",
                  [], ["--publishing-owner", EXPORT]))
    return specs


def export_commands(source: str) -> list[tuple[str, list[str]]]:
    commands = []
    for _, name, owner, _, extra_env, args in export_specs():
        image = WORKER if owner == "publishing" else f"alegria-site-architect-{owner}:{source}"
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


def preflight_export(source: str, destination: Path, group: str) -> None:
    assert_source(source)
    destination.mkdir(parents=True, exist_ok=False)
    for spec_group, name, _, binary, extra_env, args in export_specs():
        if spec_group != group:
            continue
        # Export-only commands use no provider credentials or service URLs.
        data = capture(["env", "-i", "PATH=/usr/bin:/bin", f"WORKER_BUILD_ID={source}",
                        *extra_env, str(CI_BIN / binary), *args])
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
    # Use the same signed baseline and native audit as the image release.
    # An incompatible contract must fail the mandatory PR gate, not packaging.
    with tempfile.TemporaryDirectory(prefix="site-architect-pr-baseline-") as directory:
        previous_source, previous_run, previous_path = previous_release_catalog(Path(directory), source)
        previous_audit = json.loads(capture(cli + [
            "catalog-audit", "--catalog-file", str(previous_path.resolve()),
        ]))
    comparison = compare_release_audits(previous_audit, previous_source, report, source)
    comparison["previous_run_id"] = previous_run
    (destination / "trusted-owner-catalog-compatibility.json").write_text(
        json.dumps(comparison, indent=2, sort_keys=True) + "\n", encoding="utf-8",
    )
    print(f"NATIVE_OWNER_CONTRACT_PREFLIGHT=PASS previous={previous_source} "
          f"previous_run={previous_run} candidate={source} "
          f"unchanged={len(comparison['unchanged'])} added={len(comparison['added'])} "
          f"retired={len(comparison['retired_revisions'])} "
          f"retired_operations={len(comparison['retired_operations'])}", flush=True)
    print(f"NATIVE_OWNER_CATALOG_PREFLIGHT=PASS product={product} internal=3 "
          f"exports={len(expected)} planned={planned - product} bytes={len(catalog)} "
          f"limit={MAX_CATALOG_BYTES} source_sha={source} readiness=NOT_CHECKED")


def validate_complete_audit(report: dict, source: str) -> tuple[int, int]:
    rows = report["operations"]
    matrix = json.loads((ROOT / "app/rust/crates/seo_application/src/site_architect/"
                         "site_architect_action_matrix_v1.json").read_text(encoding="utf-8"))
    planned_product = {op for row in matrix["candidates"] for op in row["operations"]}
    declared = set(matrix["declared_rust_contracts"])
    if not declared <= planned_product:
        raise ValueError("native source declaration outside product matrix")
    product = len(declared)
    # Native assembly checks exact operation identities including three
    # internal operations; this check does not substitute a count for it.
    if (report["status"] != "structurally_valid_only" or len(rows) != product + 3
            or any(row["build_id"] != source or row["route_declared"] is not True
                   for row in rows)):
        raise ValueError("complete native catalog audit has incorrect build or inventory")
    return product, len(planned_product)


def assemble(source: str, destination: Path) -> None:
    assert_source(source)
    # Same-run Worker archive has already been attested and loaded by the
    # release job. Check every export image against this exact source again.
    images = [f"alegria-site-architect-{owner}:{source}" for owner in (
        "acquisition", "seo-steps", "truth", "dataforseo", "web",
        "knowledge-vector", "graph", "editorial-provider", "google", "semantic", "pg",
    )] + [WORKER]
    for image in images:
        label = capture([
            "docker", "image", "inspect", "--format",
            '{{index .Config.Labels "by.alegria.source-head-sha"}}', image,
        ]).decode().strip()
        if label != source:
            raise ValueError(f"native export source mismatch: {image}")
    destination.mkdir(parents=True, exist_ok=True)
    names = ("trusted-owner-catalog.json", "trusted-owner-catalog-audit.json",
             "trusted-owner-catalog-compatibility.json")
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
        # Compare actual independently attested previous bytes. The current
        # native CLI validates the prior catalog again; no unsigned audit
        # sidecar or previous-build runtime is trusted.
        with tempfile.TemporaryDirectory(prefix="site-architect-previous-release-") as previous_dir:
            previous_source, previous_run, previous_path = previous_release_catalog(
                Path(previous_dir), source,
            )
            previous_name = "previous-trusted-owner-catalog.json"
            (root / previous_name).write_bytes(previous_path.read_bytes())
            (root / previous_name).chmod(0o644)
            previous_audit = json.loads(capture(cli + [
                "catalog-audit", "--catalog-file", f"/exports/{previous_name}",
            ]))
        comparison = compare_release_audits(previous_audit, previous_source, report, source)
        comparison["previous_run_id"] = previous_run
        print(f"NATIVE_OWNER_CONTRACT_COMPATIBILITY=PASS previous={previous_source} "
              f"candidate={source} unchanged={len(comparison['unchanged'])} "
              f"added={len(comparison['added'])} retired={len(comparison['retired_revisions'])} "
              f"retired_operations={len(comparison['retired_operations'])}")
        # No trusted root writes. Publish evidence only after both native
        # validation passes and compatibility checks.
        (destination / names[0]).write_bytes(catalog)
        (destination / names[1]).write_bytes(audit)
        (destination / names[2]).write_text(json.dumps(comparison, indent=2, sort_keys=True) + "\n",
                                           encoding="utf-8")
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
    args = parser.parse_args()
    if args.preflight_export:
        preflight_export(args.source_sha, args.destination, args.preflight_export)
    elif args.preflight_audit is not None:
        preflight_audit(args.source_sha, args.preflight_audit, args.destination)
    else:
        assemble(args.source_sha, args.destination)


if __name__ == "__main__":
    main()
