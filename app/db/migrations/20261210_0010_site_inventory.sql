-- Site-wide inventory on the existing function-only reader.
-- Each page is an independent current observation, not a frozen export.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.read_site_inventory_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_site TEXT;v_topic TEXT;v_market TEXT;v_locale TEXT;
    v_limit INTEGER;v_after TEXT;v_result JSONB;v_invalid BOOLEAN;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'site inventory identity denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_site:='site|'||(v_input->>'site_key');
    v_topic:=v_input->>'topic_key';v_market:=v_input->>'market';v_locale:=v_input->>'locale';
    v_after:=v_input#>>'{page,after}';
    IF v_input->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR (v_topic IS NOT NULL AND v_topic COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR (v_market IS NOT NULL AND v_market COLLATE "C" !~ '^[a-z0-9_-]{1,64}$')
       OR (v_locale IS NOT NULL AND v_locale COLLATE "C" !~ '^[a-z0-9_-]{1,64}$')
       OR coalesce(v_input#>>'{page,limit}','') !~ '^[0-9]{1,2}$'
       OR (v_input#>>'{page,limit}')::integer NOT BETWEEN 1 AND 50
       OR (v_after IS NOT NULL AND (octet_length(v_after) NOT BETWEEN 1 AND 512 OR btrim(v_after)<>v_after))
    THEN RAISE EXCEPTION 'site inventory selector denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'planning.site_inventory.read','postgres_store','postgres.site_inventory.read','planning.site_inventory.read_request');
    IF NOT EXISTS(SELECT 1 FROM site.site_project_revisions_v1 s
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.site_context
        WHERE s.site_context=v_site AND o.tenant_id=v_tenant)
       OR (v_topic IS NOT NULL AND NOT EXISTS(
           SELECT 1 FROM site.site_topic_revisions_v1 t
           JOIN pipeline.tenant_context_ownership o ON o.context_key=t.topic_context
           WHERE t.site_context=v_site AND o.tenant_id=v_tenant AND t.topic->>'topic_key'=v_topic))
    THEN RAISE EXCEPTION 'site inventory subject unavailable' USING ERRCODE='AV001'; END IF;
    v_limit:=(v_input#>>'{page,limit}')::integer;
    WITH selected AS (
        SELECT p.page_node_key AS id,p.canonical_url_path,p.parent_page_node_key,
            p.hierarchy_depth,p.lifecycle_state,p.menu_group,s.scope_signature,
            s.market,s.locale,s.site_key,s.topic_key
        FROM site.site_scopes s
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key AND o.tenant_id=v_tenant
        JOIN site.page_nodes p ON p.scope_signature=s.scope_signature
        WHERE s.subject_kind='topic' AND s.site_key=v_input->>'site_key'
          AND s.context_key='topic|'||s.site_key||'|'||s.topic_key
          AND EXISTS(SELECT 1 FROM site.site_topic_revisions_v1 t
              WHERE t.topic_context=s.context_key AND t.site_context=v_site)
          AND (v_topic IS NULL OR s.topic_key=v_topic)
          AND (v_market IS NULL OR s.market=v_market)
          AND (v_locale IS NULL OR s.locale=v_locale)
          AND (v_after IS NULL OR p.page_node_key COLLATE "C">v_after COLLATE "C")
        ORDER BY p.page_node_key COLLATE "C" LIMIT v_limit+1
    ), visible AS (
        SELECT * FROM selected ORDER BY id COLLATE "C" LIMIT v_limit
    ), observed AS (
        SELECT p.id,jsonb_build_object(
            'scope',jsonb_build_object('site_key',p.site_key,'topic_key',p.topic_key,
                'market',p.market,'locale',p.locale),
            'page_key',p.id,'url_path',p.canonical_url_path,
            'parent_page_key',p.parent_page_node_key,'hierarchy_depth',p.hierarchy_depth,
            'menu_group',p.menu_group,'lifecycle',p.lifecycle_state,
            'cms_status',c.current_status,
            'published_at',to_char(c.published_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')) AS row_data,
            ((p.parent_page_node_key IS NOT NULL AND parent.scope_signature IS DISTINCT FROM p.scope_signature)
                OR (c.page_node_key IS NOT NULL AND c.scope_signature IS DISTINCT FROM p.scope_signature)) AS invalid
        FROM visible p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.id
        LEFT JOIN site.page_nodes parent ON parent.page_node_key=p.parent_page_node_key
    )
    SELECT jsonb_build_object('site_key',v_input->>'site_key',
        'observed_at',to_char(statement_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'pages',coalesce((SELECT jsonb_agg(row_data ORDER BY id COLLATE "C") FROM observed),'[]'::jsonb),
        'next_after',CASE WHEN (SELECT count(*) FROM selected)>v_limit
            THEN (SELECT max(id COLLATE "C") FROM visible) ELSE NULL END),
        EXISTS(SELECT 1 FROM observed WHERE invalid)
    INTO v_result,v_invalid;
    IF v_invalid THEN RAISE EXCEPTION 'site inventory page lineage denied' USING ERRCODE='AV003'; END IF;
    IF octet_length(v_result::text)>524288
    THEN RAISE EXCEPTION 'site inventory exceeds result budget' USING ERRCODE='AV004'; END IF;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_site_inventory_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
