-- Reverse lookup from immutable existing revision bindings; no second registry.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE INDEX cms_authored_media_bindings_v1
    ON site.cms_page_revisions USING gin(media_bindings jsonb_path_ops)
    WHERE authored_schema_revision=1;
CREATE INDEX site_design_media_bindings_v1
    ON site.site_design_revisions_v1 USING gin(media_bindings jsonb_path_ops);

CREATE FUNCTION pipeline.read_media_usage_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();v_input JSONB;
    v_key TEXT;v_revision BIGINT;v_limit INTEGER;v_filter JSONB;
    v_after_kind TEXT;v_after_key TEXT;v_after_revision BIGINT;v_entries JSONB;v_next JSONB;
BEGIN
    v_site:=pipeline.require_media_library_scope_v1(p_run,p_parent_run,p_parent,p_input,p_instance,
        'media.library.usage','postgres.media.library.usage','media.library.usage_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;v_key:=v_input->>'asset_key';
    IF coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_input->>'limit','') !~ '^[0-9]{1,2}$'
       OR (v_input->>'limit')::integer NOT BETWEEN 1 AND 50
       OR (v_input->>'asset_revision' IS NOT NULL AND (
           v_input->>'asset_revision' !~ '^[1-9][0-9]{0,18}$'
           OR (v_input->>'asset_revision')::numeric>9223372036854775807))
    THEN RAISE EXCEPTION 'Media usage selector denied' USING ERRCODE='AV001'; END IF;
    v_revision:=(v_input->>'asset_revision')::bigint;v_limit:=(v_input->>'limit')::integer;
    v_filter:=jsonb_build_object('asset_key',v_key);
    IF v_revision IS NOT NULL THEN v_filter:=v_filter||jsonb_build_object('revision',v_revision); END IF;
    IF v_input->'after' IS NOT NULL AND v_input->'after'<>'null'::jsonb THEN
        v_after_kind:=v_input#>>'{after,kind}';v_after_key:=v_input#>>'{after,object_key}';
        IF coalesce(v_after_kind,'') NOT IN ('cms','design')
           OR coalesce(octet_length(v_after_key),0) NOT BETWEEN 1 AND 128
           OR coalesce(v_input#>>'{after,revision}','') !~ '^[1-9][0-9]{0,18}$'
           OR (v_input#>>'{after,revision}')::numeric>9223372036854775807
        THEN RAISE EXCEPTION 'Media usage cursor denied' USING ERRCODE='AV001'; END IF;
        v_after_revision:=(v_input#>>'{after,revision}')::bigint;
    END IF;
    WITH candidates AS (
        SELECT 'cms'::text AS kind,r.page_node_key AS object_key,r.authored_number AS revision,
            r.revision_id AS cms_revision_id,
            NOT EXISTS(SELECT 1 FROM site.cms_page_revisions newer
                WHERE newer.page_node_key=r.page_node_key AND newer.authored_schema_revision=1
                  AND newer.authored_number>r.authored_number) AS current_authored,
            coalesce(p.published_at IS NOT NULL AND p.current_revision_id=r.revision_id,FALSE) AS cms_publication_pointer,
            r.media_bindings
        FROM site.cms_page_revisions r
        JOIN site.page_nodes n ON n.page_node_key=r.page_node_key
        JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key AND o.tenant_id=v_tenant
        LEFT JOIN site.cms_pages p ON p.page_node_key=r.page_node_key
        WHERE r.authored_schema_revision=1 AND s.subject_kind='topic'
          AND s.site_key=v_input#>>'{site,site_key}'
          AND r.media_bindings @> jsonb_build_array(v_filter)
        UNION ALL
        SELECT 'design'::text,v_input#>>'{site,site_key}',r.revision,NULL::text,
            NOT EXISTS(SELECT 1 FROM site.site_design_revisions_v1 newer
                WHERE newer.site_context=v_site AND newer.revision>r.revision),
            FALSE,r.media_bindings
        FROM site.site_design_revisions_v1 r
        WHERE r.site_context=v_site AND r.media_bindings @> jsonb_build_array(v_filter)
    ), selected AS (
        SELECT * FROM candidates
        WHERE v_after_kind IS NULL OR
            (kind COLLATE "C",object_key COLLATE "C",revision)>
            (v_after_kind COLLATE "C",v_after_key COLLATE "C",v_after_revision)
        ORDER BY kind COLLATE "C",object_key COLLATE "C",revision LIMIT v_limit+1
    ), visible AS (
        SELECT * FROM selected ORDER BY kind COLLATE "C",object_key COLLATE "C",revision LIMIT v_limit
    ), entries AS (
        SELECT kind,object_key,revision,
            jsonb_build_object('identity',jsonb_build_object('kind',kind,'object_key',object_key,'revision',revision),
                'cms_revision_id',cms_revision_id,'current_authored',current_authored,
                'cms_publication_pointer',cms_publication_pointer,
                'bindings',(SELECT jsonb_agg(b ORDER BY b) FROM
                    (SELECT DISTINCT value AS b FROM jsonb_array_elements(media_bindings)
                     WHERE value @> v_filter) matched)) AS entry
        FROM visible
    )
    SELECT coalesce((SELECT jsonb_agg(entry ORDER BY kind COLLATE "C",object_key COLLATE "C",revision) FROM entries),'[]'::jsonb),
        CASE WHEN (SELECT count(*) FROM selected)>v_limit THEN
            (SELECT entry->'identity' FROM entries ORDER BY kind COLLATE "C" DESC,object_key COLLATE "C" DESC,revision DESC LIMIT 1)
        END
    INTO v_entries,v_next;
    IF octet_length(v_entries::text)>262144 THEN RAISE EXCEPTION 'Media usage page too large' USING ERRCODE='AV004'; END IF;
    RETURN jsonb_build_object('site',v_input->'site','asset_key',v_key,'asset_revision',v_revision,
        'entries',v_entries,'next',v_next);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_media_usage_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;
COMMIT;
