#!/usr/bin/env python3
from pathlib import Path
import sys


ROOT = Path(__file__).resolve().parents[1]
SCHEMA = ROOT / "app/db/schema.sql"
RAW = ROOT / "app/rust/crates/infrastructure/src/adapters/raw_crawl_adapter.rs"
RAW_WRITE = ROOT / "app/rust/crates/postgres_store/src/raw_snapshot_write.rs"
PORTS = ROOT / "app/rust/crates/runtime_composition/src/adapters/seo_ports_sqlx_adapter.rs"
CRAWL_POLICY = ROOT / "app/rust/crates/acquisition/src/crawl_policy.rs"


def read_with_includes(path: Path) -> str:
    if not path.exists():
        return ""
    text = path.read_text(encoding="utf-8")
    import re
    parent = path.parent
    for match in re.finditer(r'include!\("([^"]+)"\);', text):
        include_path = parent / match.group(1)
        if include_path.exists():
            text += "\n" + read_with_includes(include_path)
    return text


def main() -> int:
    schema = SCHEMA.read_text(encoding="utf-8")
    raw = read_with_includes(RAW)
    raw_write = RAW_WRITE.read_text(encoding="utf-8")
    ports = read_with_includes(PORTS)
    policy = CRAWL_POLICY.read_text(encoding="utf-8")

    failures: list[str] = []

    for needle in [
        "final_url       TEXT",
        "redirect_chain  JSONB",
        "robots_trace    JSONB",
        "source_observation JSONB",
        "source_domain     TEXT NOT NULL DEFAULT ''",
        "next_attempt_at   TIMESTAMPTZ NOT NULL DEFAULT now()",
        "idx_serp_crawl_queue_domain_ready",
    ]:
        if needle not in schema:
            failures.append(f"schema missing `{needle}`")

    for needle in [
        "pub struct RobotsDecisionTrace",
        "pub struct CrawlObservationTrace",
        "pub async fn evaluate_robots_policy(",
        "pub async fn fetch_html(",
        "pub async fn mark_crawl_retry(",
        "redirect_chain: Vec<String>",
        "robots_trace: &RobotsDecisionTrace",
        # The source snapshot is append-only. Field-bind assignment checks
        # below were tied to the old UPDATE statement, which deleted evidence
        # sections. The integration test owns the immutable-FK behavior.
        "postgres_store::raw_snapshot_write::insert_raw_snapshot_in_tx(",
        "source_observation: &trace,",
        "redirect_chain,",
        "robots_trace,",
        "fetch_error: Option<String>",
        "matched_rule: Option<String>",
        "next_attempt_at = now() + make_interval(secs => $3::int)",
        "retry_after: acquisition::crawl_policy::RetryDelaySeconds",
        ".bind(retry_after.as_i32())",
    ]:
        if needle not in raw:
            failures.append(f"raw_crawl_adapter missing `{needle}`")

    # Static source tokens only, never executed as SQL.
    # The moved SQL primitive is the only insert path for save_crawled_html.
    # Require exact provenance bindings and the same caller-owned transaction.
    for needle in [
        "INSERT " + "INTO raw.pages",
        "INSERT " + "INTO raw.sections",
        "redirect_chain, robots_trace,",
        "source_observation, title,",
        ".bind(Json(input.redirect_chain))",
        ".bind(Json(input.robots_trace))",
        ".bind(Json(input.source_observation))",
        "content_hash_v1(section.content_md) != section.content_hash",
        ".fetch_one(&mut **tx)",
    ]:
        if needle not in raw_write:
            failures.append(f"raw snapshot owner missing `{needle}`")
    for forbidden in ("UPDATE raw.pages", "DELETE " + "FROM raw.sections", ".commit(", ".begin("):
        if forbidden in raw_write:
            failures.append(f"raw snapshot owner violates append-only transaction: `{forbidden}`")
    start = raw.find("pub async fn save_crawled_html(")
    end = raw.find("pub async fn record_content_hash_alias_linkage(", start)
    save = raw[start:end]
    positions = [save.find(needle) for needle in (
        "pool.begin()", "insert_raw_snapshot_in_tx(", "tx.commit()",
    )]
    if start < 0 or end < 0 or -1 in positions or positions != sorted(set(positions)):
        failures.append("raw crawler must insert page and sections in its own transaction")
    if "INSERT " + "INTO raw.pages" in save or "INSERT " + "INTO raw.sections" in save:
        failures.append("raw crawler duplicates canonical snapshot insertion")

    for needle in [
        "pub struct RobotsRules",
        "pub fn evaluate_robots_rules(",
        "pub struct RetryDelaySeconds",
        "pub fn retry_after_http_response(",
        "pub fn retry_after_recoverable_failure(",
        "MAX_CRAWL_ATTEMPTS",
    ]:
        if needle not in policy:
            failures.append(f"acquisition crawl policy missing `{needle}`")
    # No second crawl-eligibility or retry classifier may live beside SQL/HTTP.
    for forbidden in (
        "fn parse_robots_rules(",
        "fn should_retry_http_status(",
        "fn should_retry_crawl_attempt(",
        "fn next_crawl_retry_delay_sec(",
    ):
        if forbidden in raw:
            failures.append(f"adapter duplicates acquisition decision `{forbidden}`")

    for needle in [
        "evaluate_robots_policy(&item.url).await",
        "save_crawled_html(",
        "&fetched.source_url",
        "&fetched.final_url",
        "&fetched.redirect_chain",
        "&robots_trace",
        "robots disallow:",
        "acquisition::crawl_policy::retry_after_http_response(",
        "acquisition::crawl_policy::retry_after_recoverable_failure(",
        "mark_crawl_retry(",
    ]:
        if needle not in ports:
            failures.append(f"crawl ingest path missing `{needle}`")
    if "raw_crawl_adapter::should_retry_" in ports:
        failures.append("crawl ingest still relies on adapter-owned retry policy")

    if failures:
        print("CRAWLER_INVARIANTS: FAILED")
        for failure in failures:
            print(f"- {failure}")
        return 1

    print("CRAWLER_INVARIANTS: OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
