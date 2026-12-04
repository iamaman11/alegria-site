#!/usr/bin/env python3
from __future__ import annotations

from pathlib import Path
import sys


ROOT = Path(__file__).resolve().parents[1]
SEO_RUNTIME = ROOT / "app/rust/crates/seo_application/src/seo_runtime.rs"
DRAFTING = ROOT / "app/rust/crates/seo_application/src/drafting.rs"
LEGACY_SUPPORT = (
    ROOT
    / "app/rust/crates/infrastructure/src/adapters/sqlx_seo_adapter/verified_support.rs"
)
CANONICAL_SUPPORT = ROOT / "app/rust/crates/postgres_store/src/verified_support.rs"
SUPPORT_MIGRATION = ROOT / "app/db/migrations/20261204_0009_native_verified_support_reader.sql"


def support_read_failures(legacy: str, canonical: str, migration: str) -> list[str]:
    failures: list[str] = []
    # Check the effective SQL selection, not an obsolete Rust query or a
    # comment elsewhere in the migration. Both read routes must use it.
    start = "AS $support$"
    end = "$support$;"
    parts = migration.split(start)
    if len(parts) != 3 or end not in parts[1] or end not in parts[2]:
        return ["canonical and native verified support SQL bodies are missing"]
    selection = parts[1].split(end, 1)[0]
    native = parts[2].split(end, 1)[0]
    checks = [
        (legacy, "postgres_store::verified_support::resolve_verified_fact_support("),
        (canonical, "SELECT * FROM verified.support_candidate_rows_v1($1,$2,NULL,NULL)"),
        (canonical, "SELECT * FROM pipeline.read_verified_support_for_run_v1("),
        (native, "RETURN QUERY SELECT * FROM verified.support_candidate_rows_v1(p_context,p_profile,p_tenant,v_sources);"),
    ]
    for source, needle in checks:
        if needle not in source:
            failures.append(f"verified support read path missing `{needle}`")
    for needle in [
        "AND (r.effective_from IS NULL OR r.effective_from <= CURRENT_DATE)",
        "AND (r.effective_to IS NULL OR r.effective_to >= CURRENT_DATE)",
        "AND COALESCE(r.freshness_class, 'unknown') = 'fresh'",
        "COALESCE(r.publish_admissibility, 'not_admissible') = 'admissible'",
        "COALESCE(r.evidence_quote, '') <> ''",
        "COALESCE(r.source_snapshot_hash, '') <> ''",
    ]:
        if needle not in selection:
            failures.append(f"verified support selection missing `{needle}`")
    return failures


def main() -> int:
    seo_runtime = SEO_RUNTIME.read_text(encoding="utf-8")
    drafting = DRAFTING.read_text(encoding="utf-8")
    legacy = LEGACY_SUPPORT.read_text(encoding="utf-8")
    canonical = CANONICAL_SUPPORT.read_text(encoding="utf-8")
    migration = SUPPORT_MIGRATION.read_text(encoding="utf-8")
    failures: list[str] = []

    for needle in [
        "pub fn truth_admissibility_gate(",
        "truth_admissibility_gate failed",
        "support row",
    ]:
        if needle not in seo_runtime:
            failures.append(f"seo_runtime missing `{needle}`")

    if "truth_admissibility_gate(" not in drafting:
        failures.append(
            "drafting.rs does not enforce truth_admissibility_gate before draft_assemble"
        )

    failures.extend(support_read_failures(legacy, canonical, migration))

    # Negative fixture: a missing predicate or disconnected reader must fail.
    for broken_legacy, broken_canonical, broken_migration in [
        (legacy.replace("postgres_store::verified_support::resolve_verified_fact_support(", ""), canonical, migration),
        (legacy, canonical, migration.replace("AND COALESCE(r.freshness_class, 'unknown') = 'fresh'", "")),
        (legacy, canonical, migration.replace("RETURN QUERY SELECT * FROM verified.support_candidate_rows_v1(", "RETURN QUERY SELECT * FROM bypass(")),
    ]:
        if not support_read_failures(broken_legacy, broken_canonical, broken_migration):
            failures.append("verified support negative fixture was not rejected")

    if failures:
        print("TRUTH_ADMISSIBILITY_GATE: FAILED")
        for failure in failures:
            print(f"- {failure}")
        return 1

    print("TRUTH_ADMISSIBILITY_GATE: OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
