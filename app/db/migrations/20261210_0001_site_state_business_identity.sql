-- Replace the pre-release state reader with a business-identity selector.
-- Preserve the existing restricted function, exact Temporal admission and grants.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.read_site_state_for_run_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_context TEXT,p_parent_run TEXT,
    p_plan_hash TEXT,p_parent BYTEA,p_input BYTEA
) RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $observation$
DECLARE v_input JSONB;v_selector JSONB;v_context TEXT;v_scope TEXT;
    v_limit INTEGER;v_after TEXT;v_result JSONB;v_invalid BOOLEAN;
    v_matches BIGINT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR current_setting('transaction_read_only')<>'off'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_tenant IS NULL OR p_run IS NULL OR p_instance IS NULL
       OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'site state reader identity denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_selector:=v_input->'scope';
    IF v_input->>'tenant_id' IS DISTINCT FROM p_tenant
       OR jsonb_typeof(v_selector) IS DISTINCT FROM 'object'
       OR convert_from(p_parent,'UTF8')::jsonb#>>'{plan,hash}' IS DISTINCT FROM p_plan_hash
       OR COALESCE(jsonb_typeof(v_input #> '{page,limit}'),'null')<>'number'
       OR (v_input #>> '{page,limit}') !~ '^[0-9]+
    WITH selected AS (
        SELECT p.page_node_key AS id,p.canonical_url_path,p.parent_page_node_key,
               p.hierarchy_depth,p.lifecycle_state
        FROM site.page_nodes p
        WHERE p.scope_signature=v_scope AND (v_after IS NULL OR p.page_node_key COLLATE "C">v_after COLLATE "C")
        ORDER BY p.page_node_key COLLATE "C" LIMIT v_limit+1
    ), visible AS (
        SELECT * FROM selected ORDER BY id COLLATE "C" LIMIT v_limit
    ), observations AS (
        SELECT p.id,jsonb_build_object(
            'page_key',p.id,'canonical_url_path',p.canonical_url_path,
            'parent_page_key',p.parent_page_node_key,'hierarchy_depth',p.hierarchy_depth,
            'lifecycle',p.lifecycle_state,'cms_status',c.current_status,
            'current_revision_id',c.current_revision_id,'current_revision_status',r.revision_status,
            'published_at',to_char(c.published_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
            'last_publication_event',CASE WHEN e.event_key IS NULL THEN NULL ELSE jsonb_build_object(
                'event_key',e.event_key,'kind',e.event_type,'revision_id',e.revision_id,
                'occurred_at',to_char(e.occurred_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')) END
        ) AS row_data
        FROM visible p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.id AND c.scope_signature=v_scope
        LEFT JOIN site.cms_page_revisions r ON r.revision_id=c.current_revision_id AND r.page_node_key=p.id
        LEFT JOIN LATERAL (
            SELECT event_key,event_type,revision_id,occurred_at
            FROM site.cms_publish_events e
            WHERE e.page_node_key=p.id AND e.scope_signature=v_scope
              AND e.event_type IN ('seo_page_published','seo_page_rolled_back','seo_page_deprecated')
            ORDER BY e.occurred_at DESC,e.event_key COLLATE "C" DESC LIMIT 1
        ) e ON TRUE
    )
    SELECT jsonb_build_object('request',v_input,'scope_signature',v_scope,
        'observed_at',to_char(transaction_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'market',s.market,'locale',s.locale,'status',s.status,
        'pages',COALESCE((SELECT jsonb_agg(row_data ORDER BY id COLLATE "C") FROM observations),'[]'::jsonb),
        'next_after',CASE WHEN (SELECT count(*) FROM selected)>v_limit
            THEN (SELECT max(id COLLATE "C") FROM visible) ELSE NULL END)
    ,EXISTS(
        SELECT 1 FROM site.page_nodes p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.page_node_key
        LEFT JOIN site.page_nodes parent ON parent.page_node_key=p.parent_page_node_key
        LEFT JOIN site.site_scopes ps ON ps.scope_signature=parent.scope_signature
        LEFT JOIN pipeline.tenant_context_ownership own ON own.context_key=ps.context_key
        WHERE p.scope_signature=v_scope
          AND ((c.page_node_key IS NOT NULL AND c.scope_signature IS DISTINCT FROM v_scope)
               OR (p.parent_page_node_key IS NOT NULL AND own.tenant_id IS DISTINCT FROM p_tenant))
    )
    INTO v_result,v_invalid FROM site.site_scopes s
    WHERE s.scope_signature=v_scope AND s.context_key=v_context;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'site scope unavailable' USING ERRCODE='AV002';
    END IF;
    IF v_invalid THEN RAISE EXCEPTION 'site observation lineage denied' USING ERRCODE='AV003'; END IF;
    IF octet_length(v_result::text)>524288 THEN
        RAISE EXCEPTION 'site observation exceeds result budget' USING ERRCODE='AV004';
    END IF;
    RETURN v_result;
END;
$observation$;
REVOKE ALL ON FUNCTION pipeline.read_site_state_for_run_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA
) FROM PUBLIC;
       OR (v_input #>> '{page,limit}')::integer NOT BETWEEN 1 AND 50
       OR COALESCE(jsonb_typeof(v_input #> '{page,after}'),'null') NOT IN ('null','string')
       OR octet_length(v_input #>> '{page,after}')>512
    THEN RAISE EXCEPTION 'site state request denied' USING ERRCODE='AV001'; END IF;

    -- The natural selector is resolved in the existing authoritative
    -- site_scopes table. No additional registry or caller hash is needed.
    -- Generic topics have an exact canonical context. Existing visa data
    -- retains its complete original business selector until generic cutover.
    IF v_selector ? 'site_key' THEN
        v_context:='topic|'||(v_selector->>'site_key')||'|'||(v_selector->>'topic_key');
        IF coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}
    WITH selected AS (
        SELECT p.page_node_key AS id,p.canonical_url_path,p.parent_page_node_key,
               p.hierarchy_depth,p.lifecycle_state
        FROM site.page_nodes p
        WHERE p.scope_signature=v_scope AND (v_after IS NULL OR p.page_node_key COLLATE "C">v_after COLLATE "C")
        ORDER BY p.page_node_key COLLATE "C" LIMIT v_limit+1
    ), visible AS (
        SELECT * FROM selected ORDER BY id COLLATE "C" LIMIT v_limit
    ), observations AS (
        SELECT p.id,jsonb_build_object(
            'page_key',p.id,'canonical_url_path',p.canonical_url_path,
            'parent_page_key',p.parent_page_node_key,'hierarchy_depth',p.hierarchy_depth,
            'lifecycle',p.lifecycle_state,'cms_status',c.current_status,
            'current_revision_id',c.current_revision_id,'current_revision_status',r.revision_status,
            'published_at',to_char(c.published_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
            'last_publication_event',CASE WHEN e.event_key IS NULL THEN NULL ELSE jsonb_build_object(
                'event_key',e.event_key,'kind',e.event_type,'revision_id',e.revision_id,
                'occurred_at',to_char(e.occurred_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')) END
        ) AS row_data
        FROM visible p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.id AND c.scope_signature=v_scope
        LEFT JOIN site.cms_page_revisions r ON r.revision_id=c.current_revision_id AND r.page_node_key=p.id
        LEFT JOIN LATERAL (
            SELECT event_key,event_type,revision_id,occurred_at
            FROM site.cms_publish_events e
            WHERE e.page_node_key=p.id AND e.scope_signature=v_scope
              AND e.event_type IN ('seo_page_published','seo_page_rolled_back','seo_page_deprecated')
            ORDER BY e.occurred_at DESC,e.event_key COLLATE "C" DESC LIMIT 1
        ) e ON TRUE
    )
    SELECT jsonb_build_object('request',v_input,
        'observed_at',to_char(transaction_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'market',s.market,'locale',s.locale,'status',s.status,
        'pages',COALESCE((SELECT jsonb_agg(row_data ORDER BY id COLLATE "C") FROM observations),'[]'::jsonb),
        'next_after',CASE WHEN (SELECT count(*) FROM selected)>v_limit
            THEN (SELECT max(id COLLATE "C") FROM visible) ELSE NULL END)
    ,EXISTS(
        SELECT 1 FROM site.page_nodes p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.page_node_key
        LEFT JOIN site.page_nodes parent ON parent.page_node_key=p.parent_page_node_key
        LEFT JOIN site.site_scopes ps ON ps.scope_signature=parent.scope_signature
        LEFT JOIN pipeline.tenant_context_ownership own ON own.context_key=ps.context_key
        WHERE p.scope_signature=v_scope
          AND ((c.page_node_key IS NOT NULL AND c.scope_signature IS DISTINCT FROM v_scope)
               OR (p.parent_page_node_key IS NOT NULL AND own.tenant_id IS DISTINCT FROM p_tenant))
    )
    INTO v_result,v_invalid FROM site.site_scopes s
    WHERE s.scope_signature=v_scope AND s.context_key=p_context;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'site scope unavailable' USING ERRCODE='AV002';
    END IF;
    IF v_invalid THEN RAISE EXCEPTION 'site observation lineage denied' USING ERRCODE='AV003'; END IF;
    IF octet_length(v_result::text)>524288 THEN
        RAISE EXCEPTION 'site observation exceeds result budget' USING ERRCODE='AV004';
    END IF;
    RETURN v_result;
END;
$observation$;
REVOKE ALL ON FUNCTION pipeline.read_site_state_for_run_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA
) FROM PUBLIC;
           OR p_context IS DISTINCT FROM v_context
        THEN RAISE EXCEPTION 'site topic identity denied' USING ERRCODE='AV001'; END IF;
        -- Admit exact context before observing its business rows.
        PERFORM pipeline.require_site_architect_single_external_v1(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
            'site.state.read','postgres_store','postgres.site_state.read','site.state.read_request');
        SELECT count(*),min(s.scope_signature) INTO v_matches,v_scope
          FROM site.site_scopes s JOIN pipeline.tenant_context_ownership o USING(context_key)
          WHERE s.context_key=v_context AND o.tenant_id=p_tenant
            AND s.subject_kind='topic'
            AND s.site_key=v_selector->>'site_key' AND s.topic_key=v_selector->>'topic_key'
            AND lower(btrim(s.market))=lower(btrim(v_selector->>'market'))
            AND lower(btrim(s.locale))=lower(btrim(v_selector->>'locale'));
    ELSE
        IF p_context IS NOT NULL THEN
            RAISE EXCEPTION 'legacy site selector must resolve its context' USING ERRCODE='AV001';
        END IF;
        SELECT count(*),min(s.scope_signature),min(s.context_key)
          INTO v_matches,v_scope,v_context
          FROM site.site_scopes s JOIN pipeline.tenant_context_ownership o USING(context_key)
          WHERE o.tenant_id=p_tenant AND s.subject_kind='visa'
            AND lower(regexp_replace(btrim(s.market),'[[:space:]]+',' ','g'))=
                lower(regexp_replace(btrim(v_selector->>'market'),'[[:space:]]+',' ','g'))
            AND lower(regexp_replace(btrim(s.locale),'[[:space:]]+',' ','g'))=
                lower(regexp_replace(btrim(v_selector->>'locale'),'[[:space:]]+',' ','g'))
            AND lower(regexp_replace(btrim(s.country_code),'[[:space:]]+',' ','g'))=
                lower(regexp_replace(btrim(v_selector->>'country_code'),'[[:space:]]+',' ','g'))
            AND lower(regexp_replace(btrim(s.visa_type),'[[:space:]]+',' ','g'))=
                lower(regexp_replace(btrim(v_selector->>'visa_type'),'[[:space:]]+',' ','g'))
            AND lower(btrim(s.applicant_profile))=lower(btrim(v_selector->>'applicant_profile'));
        IF v_matches<>1 THEN
            RAISE EXCEPTION 'site selector unavailable or ambiguous' USING ERRCODE='AV001';
        END IF;
        PERFORM pipeline.require_site_architect_single_external_v1(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
            'site.state.read','postgres_store','postgres.site_state.read','site.state.read_request');
    END IF;
    IF v_matches=0 THEN RAISE EXCEPTION 'site scope unavailable' USING ERRCODE='AV002'; END IF;
    IF v_matches<>1 OR v_scope IS NULL OR v_scope !~ '^[a-f0-9]{64}
    WITH selected AS (
        SELECT p.page_node_key AS id,p.canonical_url_path,p.parent_page_node_key,
               p.hierarchy_depth,p.lifecycle_state
        FROM site.page_nodes p
        WHERE p.scope_signature=v_scope AND (v_after IS NULL OR p.page_node_key COLLATE "C">v_after COLLATE "C")
        ORDER BY p.page_node_key COLLATE "C" LIMIT v_limit+1
    ), visible AS (
        SELECT * FROM selected ORDER BY id COLLATE "C" LIMIT v_limit
    ), observations AS (
        SELECT p.id,jsonb_build_object(
            'page_key',p.id,'canonical_url_path',p.canonical_url_path,
            'parent_page_key',p.parent_page_node_key,'hierarchy_depth',p.hierarchy_depth,
            'lifecycle',p.lifecycle_state,'cms_status',c.current_status,
            'current_revision_id',c.current_revision_id,'current_revision_status',r.revision_status,
            'published_at',to_char(c.published_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
            'last_publication_event',CASE WHEN e.event_key IS NULL THEN NULL ELSE jsonb_build_object(
                'event_key',e.event_key,'kind',e.event_type,'revision_id',e.revision_id,
                'occurred_at',to_char(e.occurred_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')) END
        ) AS row_data
        FROM visible p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.id AND c.scope_signature=v_scope
        LEFT JOIN site.cms_page_revisions r ON r.revision_id=c.current_revision_id AND r.page_node_key=p.id
        LEFT JOIN LATERAL (
            SELECT event_key,event_type,revision_id,occurred_at
            FROM site.cms_publish_events e
            WHERE e.page_node_key=p.id AND e.scope_signature=v_scope
              AND e.event_type IN ('seo_page_published','seo_page_rolled_back','seo_page_deprecated')
            ORDER BY e.occurred_at DESC,e.event_key COLLATE "C" DESC LIMIT 1
        ) e ON TRUE
    )
    SELECT jsonb_build_object('request',v_input,
        'observed_at',to_char(transaction_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'market',s.market,'locale',s.locale,'status',s.status,
        'pages',COALESCE((SELECT jsonb_agg(row_data ORDER BY id COLLATE "C") FROM observations),'[]'::jsonb),
        'next_after',CASE WHEN (SELECT count(*) FROM selected)>v_limit
            THEN (SELECT max(id COLLATE "C") FROM visible) ELSE NULL END)
    ,EXISTS(
        SELECT 1 FROM site.page_nodes p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.page_node_key
        LEFT JOIN site.page_nodes parent ON parent.page_node_key=p.parent_page_node_key
        LEFT JOIN site.site_scopes ps ON ps.scope_signature=parent.scope_signature
        LEFT JOIN pipeline.tenant_context_ownership own ON own.context_key=ps.context_key
        WHERE p.scope_signature=v_scope
          AND ((c.page_node_key IS NOT NULL AND c.scope_signature IS DISTINCT FROM v_scope)
               OR (p.parent_page_node_key IS NOT NULL AND own.tenant_id IS DISTINCT FROM p_tenant))
    )
    INTO v_result,v_invalid FROM site.site_scopes s
    WHERE s.scope_signature=v_scope AND s.context_key=p_context;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'site scope unavailable' USING ERRCODE='AV002';
    END IF;
    IF v_invalid THEN RAISE EXCEPTION 'site observation lineage denied' USING ERRCODE='AV003'; END IF;
    IF octet_length(v_result::text)>524288 THEN
        RAISE EXCEPTION 'site observation exceeds result budget' USING ERRCODE='AV004';
    END IF;
    RETURN v_result;
END;
$observation$;
REVOKE ALL ON FUNCTION pipeline.read_site_state_for_run_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA
) FROM PUBLIC;
    THEN RAISE EXCEPTION 'site selector ambiguous or invalid' USING ERRCODE='AV003'; END IF;
    v_limit:=(v_input #>> '{page,limit}')::integer;
    v_after:=v_input #>> '{page,after}';
    WITH selected AS (
        SELECT p.page_node_key AS id,p.canonical_url_path,p.parent_page_node_key,
               p.hierarchy_depth,p.lifecycle_state
        FROM site.page_nodes p
        WHERE p.scope_signature=v_scope AND (v_after IS NULL OR p.page_node_key COLLATE "C">v_after COLLATE "C")
        ORDER BY p.page_node_key COLLATE "C" LIMIT v_limit+1
    ), visible AS (
        SELECT * FROM selected ORDER BY id COLLATE "C" LIMIT v_limit
    ), observations AS (
        SELECT p.id,jsonb_build_object(
            'page_key',p.id,'canonical_url_path',p.canonical_url_path,
            'parent_page_key',p.parent_page_node_key,'hierarchy_depth',p.hierarchy_depth,
            'lifecycle',p.lifecycle_state,'cms_status',c.current_status,
            'current_revision_id',c.current_revision_id,'current_revision_status',r.revision_status,
            'published_at',to_char(c.published_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
            'last_publication_event',CASE WHEN e.event_key IS NULL THEN NULL ELSE jsonb_build_object(
                'event_key',e.event_key,'kind',e.event_type,'revision_id',e.revision_id,
                'occurred_at',to_char(e.occurred_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')) END
        ) AS row_data
        FROM visible p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.id AND c.scope_signature=v_scope
        LEFT JOIN site.cms_page_revisions r ON r.revision_id=c.current_revision_id AND r.page_node_key=p.id
        LEFT JOIN LATERAL (
            SELECT event_key,event_type,revision_id,occurred_at
            FROM site.cms_publish_events e
            WHERE e.page_node_key=p.id AND e.scope_signature=v_scope
              AND e.event_type IN ('seo_page_published','seo_page_rolled_back','seo_page_deprecated')
            ORDER BY e.occurred_at DESC,e.event_key COLLATE "C" DESC LIMIT 1
        ) e ON TRUE
    )
    SELECT jsonb_build_object('request',v_input,
        'observed_at',to_char(transaction_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'market',s.market,'locale',s.locale,'status',s.status,
        'pages',COALESCE((SELECT jsonb_agg(row_data ORDER BY id COLLATE "C") FROM observations),'[]'::jsonb),
        'next_after',CASE WHEN (SELECT count(*) FROM selected)>v_limit
            THEN (SELECT max(id COLLATE "C") FROM visible) ELSE NULL END)
    ,EXISTS(
        SELECT 1 FROM site.page_nodes p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.page_node_key
        LEFT JOIN site.page_nodes parent ON parent.page_node_key=p.parent_page_node_key
        LEFT JOIN site.site_scopes ps ON ps.scope_signature=parent.scope_signature
        LEFT JOIN pipeline.tenant_context_ownership own ON own.context_key=ps.context_key
        WHERE p.scope_signature=v_scope
          AND ((c.page_node_key IS NOT NULL AND c.scope_signature IS DISTINCT FROM v_scope)
               OR (p.parent_page_node_key IS NOT NULL AND own.tenant_id IS DISTINCT FROM p_tenant))
    )
    INTO v_result,v_invalid FROM site.site_scopes s
    WHERE s.scope_signature=v_scope AND s.context_key=p_context;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'site scope unavailable' USING ERRCODE='AV002';
    END IF;
    IF v_invalid THEN RAISE EXCEPTION 'site observation lineage denied' USING ERRCODE='AV003'; END IF;
    IF octet_length(v_result::text)>524288 THEN
        RAISE EXCEPTION 'site observation exceeds result budget' USING ERRCODE='AV004';
    END IF;
    RETURN v_result;
END;
$observation$;
REVOKE ALL ON FUNCTION pipeline.read_site_state_for_run_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA
) FROM PUBLIC;
COMMIT;
