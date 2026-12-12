#!/usr/bin/env python3
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CMS = ROOT / "app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter.rs"
ASTRO = CMS.parent / "astro_build_adapter.rs"
MATERIALIZE = CMS.parent / "sqlx_seo_cms_adapter/publish_materialize.rs"
STATIC = ROOT / "app/rust/crates/infrastructure/src/adapters/static_site_builder_adapter.rs"
SNAPSHOT = ROOT / "app/rust/crates/infrastructure/src/adapters/sqlx_static_site_adapter.rs"
SCHEMA = ROOT / "app/db/schema.sql"


def read_file_resolved(path: Path) -> str:
    text = path.read_text(encoding="utf-8")
    if path.name == "sqlx_seo_cms_adapter.rs":
        sub_dir = path.parent / "sqlx_seo_cms_adapter"
        if sub_dir.is_dir():
            for sub_file in sub_dir.glob("*.rs"):
                text += "\n" + sub_file.read_text(encoding="utf-8")
    return text


def main() -> int:
    failures: list[str] = []
    cms = read_file_resolved(CMS)
    astro = ASTRO.read_text(encoding="utf-8")
    static = STATIC.read_text(encoding="utf-8")
    snapshot = SNAPSHOT.read_text(encoding="utf-8")
    schema = SCHEMA.read_text(encoding="utf-8")

    # The installed Astro owner materializes a complete exact snapshot into
    # a private dispatch directory, never directly into the public tree.
    if MATERIALIZE.exists() or "persist_publish_materialize_output(" in cms:
        failures.append("retired CMS materialization still exists")
    for needle in [
        "prepare_private_build(work, media_root, tenant, snapshot)?",
        'output_path: work.join("output")',
        "observe_output(&paths.output_path, tenant, snapshot, origin)?",
        "verify_private_candidate(work, tenant, candidate)?",
        "current_approval_hash(pool, tenant, &candidate.selection, &snapshot).await?",
    ]:
        if needle not in astro:
            failures.append(f"Astro exact materialization missing `{needle}`")
    if "static_site_builder_adapter::" in astro:
        failures.append("Astro candidate must not fall back to the retired renderer")
    # Keep the older low-level snapshot regression until the remaining
    # legacy publication fixtures have been replaced with Astro evidence.
    for needle in [
        "pub async fn build_static_site_candidate_incremental",
        "load_static_site_candidate_snapshot(",
        "pub async fn build_static_site_incremental",
        "write_partial_artifacts",
    ]:
        if needle not in static:
            failures.append(f"static builder missing `{needle}`")
    # A new isolated release directory cannot contain only the changed page:
    # its manifest and sitemap include previously published dependencies.
    candidate_body = static.split("pub async fn build_static_site_candidate_incremental(", 1)
    if len(candidate_body) != 2:
        failures.append("candidate release builder is absent")
    else:
        candidate_body = candidate_body[1].split("#[cfg(test)]", 1)[0]
        if "write_static_artifacts(output_dir, &artifacts)?" not in candidate_body:
            failures.append("candidate release does not materialize a complete site tree")
        if "build_incremental_from_snapshot(" in candidate_body:
            failures.append("isolated candidate release cannot use partial-only output")
        if "build_static_artifacts(&snapshot.pages, &snapshot.links, base_url)?" not in candidate_body:
            failures.append("candidate release must include published dependencies")
    if "AND p.scope_signature = (" not in snapshot or "WHERE target.page_node_key = $1" not in snapshot:
        failures.append("candidate release includes published pages from foreign scopes")
    # Replaying an older published revision can change its updated_at. The
    # public snapshot and candidate dependencies must follow the committed
    # CMS pointer, never choose the most recently touched revision.
    if snapshot.count("r.revision_id = p.current_revision_id") != 2:
        failures.append("public snapshot and candidate dependencies must use committed revision pointers")
    if "ORDER BY published_revision.updated_at" in snapshot:
        failures.append("public revision must not be selected by mutable updated_at")
    if "r.revision_status = 'published'" not in snapshot:
        failures.append("public snapshots must exclude non-published revisions")
    finalizer = (ROOT / "app/rust/crates/postgres_store/src/cms_publication.rs").read_text(encoding="utf-8")
    if "finalize_astro_site_in_tx(" not in finalizer or "outbox_emit_many_in_tx(tx, &outbox)" not in finalizer:
        failures.append("canonical Astro publishing must commit revision pointer and Outbox in one transaction")
    for needle in [
        "CREATE TABLE IF NOT EXISTS site.publish_artifact_entries",
    ]:
        if needle not in schema:
            failures.append(f"schema missing `{needle}`")

    if failures:
        print("INCREMENTAL_PUBLISH_PATH: FAILED")
        for failure in failures:
            print(f"- {failure}")
        return 1
    print("INCREMENTAL_PUBLISH_PATH: OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
