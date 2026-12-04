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


def has_select_call(source: str, function_call: str, *, native: bool = False) -> bool:
    # Parse the source line's SELECT shape and call separately. This audit
    # never constructs or executes a database statement.
    for line in source.splitlines():
        line = line.strip()
        if native:
            if not line.startswith("RETURN QUERY "):
                continue
            line = line.removeprefix("RETURN QUERY ")
        else:
            line = line.removeprefix('"')
        tokens = line.split(maxsplit=3)
        if tokens[:3] == ["SELECT", "*", "FROM"] and len(tokens) == 4:
            if tokens[3].startswith(function_call):
                return True
    return False


SUPPORT_PREDICATES = (
    "AND (r.effective_from IS NULL OR r.effective_from <= CURRENT_DATE)",
    "AND (r.effective_to IS NULL OR r.effective_to >= CURRENT_DATE)",
    "AND COALESCE(r.freshness_class, 'unknown') = 'fresh'",
    "COALESCE(r.publish_admissibility, 'not_admissible') = 'admissible'",
    "COALESCE(r.evidence_quote, '') <> ''",
    "COALESCE(r.source_snapshot_hash, '') <> ''",
)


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
    if "postgres_store::verified_support::resolve_verified_fact_support(" not in legacy:
        failures.append("legacy verified support must delegate to canonical PostgreSQL reader")
    for source, call, is_native in [
        (canonical, "verified.support_candidate_rows_v1($1,$2,NULL,NULL)", False),
        (canonical, "pipeline.read_verified_support_for_run_v1(", False),
        (native, "verified.support_candidate_rows_v1(p_context,p_profile,p_tenant,v_sources);", True),
    ]:
        if not has_select_call(source, call, native=is_native):
            failures.append(f"verified support read path missing `{call}`")
    selection = "\n".join(
        line.split("--", 1)[0] for line in selection.splitlines()
    )
    for needle in SUPPORT_PREDICATES:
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
    mutations = [
        (legacy.replace("postgres_store::verified_support::resolve_verified_fact_support(", ""), canonical, migration),
        (legacy, canonical.replace("verified.support_candidate_rows_v1($1,$2,NULL,NULL)", "bypass()"), migration),
        (legacy, canonical.replace("pipeline.read_verified_support_for_run_v1(", "bypass("), migration),
        (legacy, canonical, migration.replace("verified.support_candidate_rows_v1(p_context,p_profile,p_tenant,v_sources)", "bypass()")),
    ]
    mutations.extend(
        (legacy, canonical, migration.replace(needle, ""))
        for needle in SUPPORT_PREDICATES
    )
    for broken_legacy, broken_canonical, broken_migration in mutations:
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
