#!/usr/bin/env python3
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CLI = ROOT / "app/rust/services/cli_tools/src/main.rs"
CMS = ROOT / "app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter.rs"
SCHEMA = ROOT / "app/db/schema.sql"
STATIC = ROOT / "app/rust/crates/infrastructure/src/adapters/static_site_builder_adapter.rs"
CLI_STATIC = ROOT / "app/rust/services/cli_tools/src/cli/static_site.rs"
CMS_REVIEW_DECISION = ROOT / "app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter/human_review_decision.rs"
CMS_REVIEW_INSPECT = ROOT / "app/rust/services/cli_tools/src/cli/cms_inspect.rs"
PUBLISHING_POLICY = ROOT / "app/rust/crates/seo_domain/src/publishing.rs"
PUBLISH_FINALIZE = ROOT / "app/rust/crates/postgres_store/src/cms_publication.rs"


def read_file_resolved(path: Path) -> str:
    text = path.read_text(encoding="utf-8")
    if path.name == "main.rs" and "cli_tools" in path.parts:
        sub_dir = path.parent / "cli"
        if sub_dir.is_dir():
            for sub_file in sub_dir.glob("*.rs"):
                text += "\n" + sub_file.read_text(encoding="utf-8")
    elif path.name == "sqlx_seo_cms_adapter.rs":
        sub_dir = path.parent / "sqlx_seo_cms_adapter"
        if sub_dir.is_dir():
            for sub_file in sub_dir.glob("*.rs"):
                text += "\n" + sub_file.read_text(encoding="utf-8")
    return text


def main() -> int:
    failures: list[str] = []
    cli = read_file_resolved(CLI)
    cms = read_file_resolved(CMS)
    schema = SCHEMA.read_text(encoding="utf-8")
    static = STATIC.read_text(encoding="utf-8")
    cli_static = CLI_STATIC.read_text(encoding="utf-8")
    review_decision = CMS_REVIEW_DECISION.read_text(encoding="utf-8")
    review_inspect = CMS_REVIEW_INSPECT.read_text(encoding="utf-8")
    publishing_policy = PUBLISHING_POLICY.read_text(encoding="utf-8")
    publish_finalize = PUBLISH_FINALIZE.read_text(encoding="utf-8")
    if "static_site_builder_adapter::build_static_site(" in cli_static or "BuildStaticSite" in cli:
        failures.append("retired standalone headless renderer is still exposed")
    if "fn render_page(" in cli_static or "fn build_static_artifacts(" in cli_static:
        failures.append("duplicate headless CLI renderer must not exist")
    if "CmsApprovePublish" in cli or "legacy_approval_with_publication_command_is_removed" not in cli:
        failures.append("legacy approval-and-publication CLI must be removed")
    for needle in [
        "CmsReviewList",
        "CmsReviewShow",
        "CmsBlock",
        "CmsReopen",
        "cms_review_decision",
    ]:
        if needle not in cli:
            failures.append(f"cli_tools missing `{needle}`")
    for needle in [
        "CREATE TABLE IF NOT EXISTS site.cms_approval_decisions",
        "CREATE TABLE IF NOT EXISTS site.publish_artifacts",
        "CREATE TABLE IF NOT EXISTS site.expertise_signals",
    ]:
        if needle not in schema:
            failures.append(f"schema missing `{needle}`")
    for needle in [
        "missing_persisted_human_approval",
        "published_at",
        "PublishArtifact",
        "site.publish_artifacts",
        "resolve_required_internal_links",
        "required_internal_target_not_published",
        "Json(required_link_payload)",
    ]:
        if needle not in cms:
            failures.append(f"CMS adapter missing `{needle}`")
    if 'Self::Published => "seo_page_published"' not in publishing_policy:
        failures.append("Publishing policy must own the published event type")
    for needle in ["pub async fn finalize_astro_site_in_tx(", '"seo_page_published"', "outbox_emit_many_in_tx(tx, &outbox)"]:
        if needle not in publish_finalize:
            failures.append(f"canonical Astro CMS finalizer missing `{needle}`")
    if '"section_role": "internal_links"' in cms:
        failures.append("CMS must not duplicate the static builder's related-links section")
    for needle in [
        "r.revision_id = $2",
        "r.revision_status = 'review_required'",
        "exact review_required revision not found",
    ]:
        if needle not in review_decision:
            failures.append(f"revision-bound human HITL missing `{needle}`")
    for needle in [
        "site.cms_publish_events",
        "pipeline.execution_runs",
        "r.revision_id = COALESCE($2, p.current_revision_id)",
    ]:
        if needle not in review_inspect:
            failures.append(f"live-pointer-safe review inspection missing `{needle}`")
    for needle in [
        "render_content_blocks",
        "content-block--",
        "content_blocks",
        'section_role == "internal_links"',
        "render_related_links",
    ]:
        if needle not in static:
            failures.append(f"static/headless renderer missing `{needle}`")

    if failures:
        print("HEADLESS_CMS_PUBLISH_FLOW_SMOKE: FAILED")
        for failure in failures:
            print(f"- {failure}")
        return 1
    print("HEADLESS_CMS_PUBLISH_FLOW_SMOKE: OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
