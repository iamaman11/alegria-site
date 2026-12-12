#!/usr/bin/env python3
from __future__ import annotations

from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]


def read_file_resolved(path: Path) -> str:
    text = path.read_text(encoding="utf-8")
    if path.name == "main.rs" and "cli_tools" in path.parts:
        sub_dir = path.parent / "cli"
        if sub_dir.is_dir():
            for sub_file in sub_dir.glob("*.rs"):
                text += "\n" + sub_file.read_text(encoding="utf-8")
    return text


def require(path: Path, needle: str, label: str) -> list[str]:
    text = read_file_resolved(path)
    if needle not in text:
        return [f"{label}: missing {needle!r} in {path.relative_to(ROOT)}"]
    return []


def forbid(path: Path, needle: str, label: str) -> list[str]:
    text = read_file_resolved(path)
    if needle in text:
        return [f"{label}: forbidden {needle!r} in {path.relative_to(ROOT)}"]
    return []


def main() -> int:
    failures: list[str] = []

    cli = ROOT / "app/rust/services/cli_tools/src/main.rs"
    adapter = ROOT / "app/rust/crates/infrastructure/src/adapters/sqlx_static_site_adapter.rs"
    builder = ROOT / "app/rust/crates/infrastructure/src/adapters/static_site_builder_adapter.rs"
    cms_adapter = ROOT / "app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter.rs"
    astro_builder = ROOT / "app/rust/crates/infrastructure/src/adapters/astro_build_adapter.rs"
    renderer_refresh = (
        ROOT
        / "app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter/renderer_refresh.rs"
    )
    publication_release = (
        ROOT
        / "app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter/publication_release.rs"
    )
    temporal_worker = ROOT / "app/rust/services/temporal/src/main.rs"
    adapter_mod = ROOT / "app/rust/crates/infrastructure/src/adapters/mod.rs"
    cargo = ROOT / "app/rust/services/cli_tools/Cargo.toml"
    compose = ROOT / "docker-compose.yml"

    for path in [cli, adapter, builder, cms_adapter, astro_builder, renderer_refresh, publication_release, temporal_worker, adapter_mod, cargo, compose]:
        if not path.exists():
            failures.append(f"missing required file: {path.relative_to(ROOT)}")

    if not failures:
        failures += require(adapter_mod, "pub mod sqlx_static_site_adapter;", "adapter registration")
        renderer_cargo = ROOT / "app/rust/crates/infrastructure/Cargo.toml"
        failures += require(
            renderer_cargo, "pulldown-cmark", "canonical markdown rendering dependency"
        )
        failures += forbid(cargo, "pulldown-cmark", "duplicate CLI markdown dependency")
        failures += forbid(cli, "BuildStaticSite", "retired standalone build command")
        cli_static = ROOT / "app/rust/services/cli_tools/src/cli/static_site.rs"
        failures += forbid(
            cli_static,
            "static_site_builder_adapter::build_static_site(",
            "standalone CLI renderer bypass",
        )
        failures += require(
            cli, "standalone_static_build_command_is_removed",
            "CLI cutover regression",
        )
        failures += forbid(cli_static, "fn build_static_artifacts(", "duplicate CLI builder")
        failures += forbid(cli_static, "fn render_page(", "duplicate CLI HTML renderer")
        for needle, label in [
            ("build_static_artifacts", "static artifact builder"),
            ("sitemap.xml", "sitemap artifact"),
            ("robots.txt", "robots artifact"),
            ("render_breadcrumbs", "breadcrumb renderer"),
            ("BreadcrumbList", "breadcrumb JSON-LD"),
            ("FAQPage", "FAQ JSON-LD"),
            ("alegria-static-manifest.json", "build manifest"),
            ("no approved or published CMS pages", "empty publish guard"),
        ]:
            failures += require(builder, needle, label)

        adapter_text = adapter.read_text(encoding="utf-8")
        public_marker = "pub async fn load_static_site_snapshot"
        candidate_marker = "pub async fn load_static_site_candidate_snapshot"
        if public_marker not in adapter_text or candidate_marker not in adapter_text:
            failures.append("static adapter must define separate public and candidate snapshot loaders")
        else:
            public_start = adapter_text.index(public_marker)
            candidate_start = adapter_text.index(candidate_marker)
            public_text = adapter_text[public_start:candidate_start]
            candidate_text = adapter_text[candidate_start:]
            if "revision_status = 'published'" not in public_text:
                failures.append("public snapshot must select only published revisions")
            if "revision_status = 'approved'" in public_text:
                failures.append("approved revision leaked into public snapshot query")
            if "r.revision_id = p.current_revision_id" not in public_text:
                failures.append(
                    "public snapshot must resolve the explicitly committed published revision"
                )
            if "r.revision_id = p.current_revision_id" not in candidate_text:
                failures.append(
                    "candidate dependencies must use explicitly committed published revisions"
                )
            if "ORDER BY published_revision.updated_at" in adapter_text:
                failures.append("public revision must never be inferred from a mutable timestamp")
            # The private native selector may read a review_required row only
            # after exact current CMS receipt validation under transaction locks.
            native_start = candidate_text.find("pub(super) async fn load_native_publishing_snapshot(")
            native_end = candidate_text.find("async fn load_candidate_snapshot(", max(native_start, 0))
            native_text = candidate_text[native_start:native_end] if 0 <= native_start < native_end else ""
            selector = "SELECT pipeline.select_cms_approved_revision_v1($1,$2,$3,$4)"
            native_state = "CandidateRevisionState::NativeReviewed"
            if (
                selector not in native_text
                or native_state not in native_text
                or native_text.index(selector) >= native_text.index(native_state)
                or "if &selected != approved" not in native_text
                or ".fetch_one(&mut **tx)" not in native_text
                or candidate_text.count(native_state) != 1
            ):
                failures.append("native candidate read must follow exact current CMS selection")
            if "CandidateRevisionState::LegacyApproved" not in candidate_text[:native_start]:
                failures.append("legacy candidate read must retain approved-only state")
            for needle in [
                "target_page_node_key",
                "target_revision_id",
                "r.revision_status = $3",
                ".bind(state.as_str())",
                'Self::LegacyApproved => "approved"',
                'Self::NativeReviewed => "review_required"',
                "published_dependencies",
            ]:
                if needle not in candidate_text:
                    failures.append(f"candidate snapshot missing `{needle}`")

        failures += require(adapter, "r.required_link_payload", "revision-owned public link source")
        failures += forbid(adapter, "site.link_recommendations", "mutable planning links in public release")
        for retired in [
            "fn build_static_site_for_scope(",
            "fn build_static_site_incremental(",
            "fn write_partial_artifacts(",
        ]:
            failures += forbid(builder, retired, "retired mutable renderer output")
        failures += require(builder, "build_static_site_candidate_incremental", "candidate builder")
        failures += require(
            builder,
            "load_static_site_candidate_snapshot",
            "candidate snapshot consumption",
        )
        failures += forbid(cms_adapter, "publish_materialize.rs", "retired CMS renderer")
        if (cms_adapter.parent / "sqlx_seo_cms_adapter/publish_materialize.rs").exists():
            failures.append("retired CMS materialization source must be absent")
        for needle, label in [
            ('root.join(format!("astro-private-{dispatch}"))', "isolated dispatch work"),
            ("private_dir(work)?", "private work directory creation"),
            (".mode(0o700)", "private staging permissions"),
            (".create_new(true)", "no overwrite of private files"),
            ('output_path: work.join("output")', "private output root"),
            ('SELECT pipeline.read_astro_snapshot_v1($1,$2,$3,$4)', "exact database snapshot"),
            ("request.matches(&snapshot, tenant)", "scope and revision binding"),
            ('.env("ALEGRIA_ASTRO_OUTPUT", &paths.output_path)', "builder output confinement"),
            ("verify_private_candidate(work, tenant, candidate)?", "exact candidate verification"),
        ]:
            failures += require(astro_builder, needle, label)
        for needle in ["build_static_site_incremental(", "static_site_builder_adapter::build_static_site("]:
            failures += forbid(astro_builder, needle, "legacy renderer fallback")

        for needle, label in [
            ("fn safe_markdown_destination(", "Markdown URL allowlist"),
            ("fn sanitize_markdown_event(", "Markdown event sanitizer"),
            (
                "Event::Html(_) | Event::InlineHtml(_) => None",
                "raw Markdown HTML removal",
            ),
            ("dest_url: safe_destination(dest_url)", "link/image destination sanitization"),
            ("fn json_for_script(", "JSON-LD script-safe serializer"),
            ('.replace(\'<\', "\\\\u003c")', "JSON-LD less-than escaping"),
            (
                "markdown_renderer_drops_raw_html_and_neutralizes_dangerous_urls",
                "renderer security regression test",
            ),
            (
                "json_ld_serialization_cannot_close_script_element",
                "JSON-LD script-breakout regression test",
            ),
        ]:
            failures += require(builder, needle, label)

        for retired in [
            "fn prepare_native_publishing_rollback_in_tx(",
            "fn rollback_native_publishing_release(",
            "fn reconcile_native_rollback_journal_in_tx(",
        ]:
            failures += forbid(publication_release, retired, "retired native rollback executor")
        failures += require(
            publication_release,
            "retired native rollback journal requires explicit reconciliation",
            "legacy rollback journal fail-closed",
        )

        for retired in ["pub async fn recover_pending_publication", "struct PublicationActivation", "fn restore_public_release(", "CloudflareDeploymentMode::Legacy", "fn promote_and_verify_public_release"]:
            failures += forbid(publication_release, retired, "retired global publication and rollback")
        if (cms_adapter.parent / "sqlx_seo_cms_adapter/finalize_publish.rs").exists():
            failures.append("retired global finalizer must be absent")
        failures += forbid(cms_adapter, "finalize_publish.rs", "retired global finalizer registration")

        failures += require(compose, "/dev/tcp/127.0.0.1/6333", "Qdrant healthcheck")

        for needle, label in [
            ("STATIC_SITE_BUILDER_VERSION", "versioned renderer"),
            ("alegria_static_site_builder@5", "updated public navigation and revision-owned links"),
        ]:
            failures += require(builder, needle, label)
        for needle, label in [
            ("pub fn require_no_pending_legacy_publication", "read-only legacy journal guard"),
            ("std::fs::symlink_metadata(&path)", "pending journal detection without mutation"),
            ("legacy_startup_refuses_both_pending_journals_without_modifying_them", "journal preservation regression"),
        ]:
            failures += require(renderer_refresh, needle, label)
        for needle, label in [
            ("deploy_cloudflare_static_release", "native Cloudflare publishing"),
            ("impl PublicReleaseDelivery for NativeCloudflareStaticDelivery", "independent Publishing upload binding"),
            ('command.arg("--upload-only").env("SEO_STATIC_BASE_URL", origin)', "native upload without implicit readback or rollback"),
            ("verify_live_release", "public HTTPS verification"),
        ]:
            failures += require(publication_release, needle, label)
        failures += require(
            temporal_worker, "require_no_pending_legacy_publication()",
            "legacy startup preserves unresolved journals",
        )
        for needle in [
            "recover_pending_publication(",
            "recover_pending_renderer_refresh(",
            "run_published_navigation_refresh_loop(",
            "refresh_published_renderer_if_stale_with_delivery(",
        ]:
            failures += forbid(temporal_worker, needle, "legacy automatic publication")
        for needle in [
            "pub async fn run_published_navigation_refresh_loop",
            "pub async fn recover_pending_renderer_refresh",
            "pub async fn refresh_published_renderer_if_stale_with_delivery",
            "fn published_renderer_files(",
            "fn keep_published_content_provenance(",
        ]:
            failures += forbid(renderer_refresh, needle, "retired renderer implementation")
        guard_text = renderer_refresh.read_text(encoding="utf-8").split("#[cfg(test)]", 1)[0]
        for needle in [
            "delivery.deploy", "remove_file(", "restore_public_release(",
            "std::fs::write(", "create_immutable_release(", "swap_public_release(",
        ]:
            if needle in guard_text:
                failures.append(f"legacy startup guard must be read-only: {needle}")


    if failures:
        print("STATIC_SITE_BUILDER_CONTRACT: FAILED")
        for failure in failures:
            print(f"- {failure}")
        return 1

    print("STATIC_SITE_BUILDER_CONTRACT: OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
