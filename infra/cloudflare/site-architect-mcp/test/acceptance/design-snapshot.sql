-- Only for the disposable design.mjs fixture. A duplicate CMS revision
-- deliberately fails the snapshot's one-revision-per-page check.
SELECT pipeline.read_astro_snapshot_v1('mcp-fixture',:'site',:revision,
    jsonb_agg(jsonb_build_object('page_key',r.page_node_key,'revision_id',r.revision_id)))
FROM site.cms_page_revisions r JOIN site.page_nodes n USING(page_node_key)
JOIN site.site_scopes s USING(scope_signature)
WHERE s.site_key=:'site';
