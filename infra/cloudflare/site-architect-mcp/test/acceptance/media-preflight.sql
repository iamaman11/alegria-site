-- Only for the disposable media.mjs fixture. A missing approval or a broken
-- snapshot must fail the test, not masquerade as a rights denial.
BEGIN READ ONLY;
SELECT set_config('fixture.site', :'site', true);
DO $$
DECLARE
    fixture text:=current_setting('fixture.site');
    selected jsonb; snapshot jsonb;
BEGIN
    SELECT jsonb_agg(jsonb_build_object('page_key',r.page_node_key,'revision_id',r.revision_id))
      INTO selected FROM site.cms_page_revisions r JOIN site.page_nodes n USING(page_node_key)
      JOIN site.site_scopes s USING(scope_signature) WHERE s.site_key=fixture;
    IF jsonb_array_length(selected) IS DISTINCT FROM 2 THEN RAISE EXCEPTION 'Missing fixture pages'; END IF;
    snapshot:=pipeline.read_astro_snapshot_v1('mcp-fixture',fixture,1,selected);
    IF snapshot#>>'{media,0,asset,revision}' IS DISTINCT FROM '2'
    THEN RAISE EXCEPTION 'Expected the original pinned revision'; END IF;
    BEGIN
        PERFORM pipeline.read_astro_release_preflight_v1('mcp-fixture',fixture,1,selected,snapshot);
        RAISE EXCEPTION 'Revoked media passed release preflight';
    EXCEPTION WHEN SQLSTATE 'AV007' THEN
        IF SQLERRM <> 'Astro release media revision or current rights denied' THEN RAISE; END IF;
        RAISE NOTICE 'REVOKED_RELEASE_DENIED=PASS';
    END;
END;
$$;
ROLLBACK;
