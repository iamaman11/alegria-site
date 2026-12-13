-- A content revision can participate in several independently verified site
-- releases (for example after a design change or another page's retirement).
-- Preserve each immutable publication artifact; do not overwrite the old one.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE site.publish_artifacts
    DROP CONSTRAINT publish_artifacts_revision_id_artifact_type_key;

-- Non-site artifacts retain their existing identity. The canonical Astro
-- site artifact already records the exact site context and delivery key.
CREATE UNIQUE INDEX publish_artifacts_non_site_revision_type_key
    ON site.publish_artifacts(revision_id,artifact_type)
    WHERE NOT (artifact_type='static_manifest' AND manifest_json ? 'site_context');

ALTER TABLE site.publish_artifacts
    ADD CONSTRAINT publish_artifacts_site_delivery_identity_check CHECK (
        NOT (artifact_type='static_manifest' AND manifest_json ? 'site_context')
        OR (coalesce(manifest_json->>'site_context','') COLLATE "C" ~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
            AND coalesce(manifest_json->>'native_delivery_key','') COLLATE "C" ~ '^[0-9a-f]{64}$'
            AND manifest_json->>'page_node_key' IS NOT DISTINCT FROM page_node_key
            AND manifest_json->>'revision_id' IS NOT DISTINCT FROM revision_id));

CREATE UNIQUE INDEX publish_artifacts_site_delivery_page_key
    ON site.publish_artifacts((manifest_json->>'native_delivery_key'),page_node_key)
    WHERE artifact_type='static_manifest' AND manifest_json ? 'site_context';

COMMIT;
