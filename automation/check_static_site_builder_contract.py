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

    for path in [cli, cms_adapter, astro_builder, renderer_refresh, publication_release, temporal_worker, adapter_mod, cargo, compose]:
        if not path.exists():
            failures.append(f"missing required file: {path.relative_to(ROOT)}")

    if not failures:
        for retired in (adapter, builder):
            if retired.exists():
                failures.append(f"retired renderer source: {retired.relative_to(ROOT)}")
        for retired in ("pub mod sqlx_static_site_adapter;", "pub mod static_site_builder_adapter;"):
            failures += forbid(adapter_mod, retired, "retired renderer registration")
        failures += forbid(ROOT / "app/rust/crates/infrastructure/Cargo.toml",
                           "pulldown-cmark", "retired renderer dependency")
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

        for retired in [
            "fn prepare_native_publishing_rollback_in_tx(",
            "fn rollback_native_publishing_release(",
            "fn reconcile_native_rollback_journal_in_tx(",
        ]:
            failures += forbid(publication_release, retired, "retired native rollback executor")
        failures += require(publication_release,
            "retired_page_journal_is_not_a_site_journal", "retired journal fail-closed")
        for retired in ("fn deliver_native_publishing_release(", "fn materialize_publishing_candidate(",
                        "fn verify_and_finalize_native_publishing_release(", "fn record_native_publishing_admission_in_tx("):
            failures += forbid(publication_release, retired, "retired page publication")
        astro = ROOT / "infra/cloudflare/seo-static/astro"
        for needle in ("pageStructuredData", "BreadcrumbList", "FAQPage", "Unsafe external link", "Foreign page"):
            failures += require(astro / "src/lib/snapshot.ts", needle, "typed Astro projection")
        for needle in ("CI_ASTRO_STRUCTURED_DATA=PASS", "CI_ASTRO_ROUTE_RENDER=PASS", "CI_ASTRO_RELEASE_BYTES=PASS"):
            failures += require(astro / "test/build.mjs", needle, "Astro regression")

        for retired in ["pub async fn recover_pending_publication", "struct PublicationActivation", "fn restore_public_release(", "CloudflareDeploymentMode::Legacy", "fn promote_and_verify_public_release"]:
            failures += forbid(publication_release, retired, "retired global publication and rollback")
        if (cms_adapter.parent / "sqlx_seo_cms_adapter/finalize_publish.rs").exists():
            failures.append("retired global finalizer must be absent")
        failures += forbid(cms_adapter, "finalize_publish.rs", "retired global finalizer registration")

        failures += require(compose, "/dev/tcp/127.0.0.1/6333", "Qdrant healthcheck")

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
