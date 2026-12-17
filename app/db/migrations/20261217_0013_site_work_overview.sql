-- Record a small discovery projection with the existing pre-Start reservation.
-- A label never grants access or establishes the outcome of an attempt.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.operation_dag_business_runs_v1
    ADD COLUMN discovery_context TEXT,
    ADD COLUMN discovery_object TEXT,
    ADD COLUMN discovery_operations JSONB;
CREATE INDEX site_attempts_by_topic_v2 ON pipeline.operation_dag_business_runs_v1
    (tenant_id,context_key,issued_by,policy_principal_id,discovery_context,issued_at DESC,run_id DESC)
    WHERE discovery_context IS NOT NULL;

CREATE OR REPLACE FUNCTION pipeline.authorize_site_architect_local_run_v1(
    p_run UUID,p_context TEXT,p_principal TEXT,p_start BYTEA)
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    p pipeline.site_architect_execution_policies_v1%ROWTYPE;
    v_start JSONB;v_plan JSONB;v_effects TEXT[];v_nodes INTEGER;v_count BIGINT;
    label JSONB:=nullif(current_setting('site_architect.work',true),'')::jsonb;
    topic TEXT;
    v_bytes BIGINT;v_now TIMESTAMPTZ:=clock_timestamp();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_run='00000000-0000-0000-0000-000000000000'::uuid
       OR p_start IS NULL OR octet_length(p_start) NOT BETWEEN 1 AND 8388608
       OR EXISTS(SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
           AND t.relkind IN ('r','p','v','m','f')
           AND (has_any_column_privilege(session_user,t.oid,'INSERT')
             OR has_any_column_privilege(session_user,t.oid,'UPDATE')
             OR has_table_privilege(session_user,t.oid,'DELETE')
             OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'Installed policy Start identity denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO p FROM pipeline.site_architect_execution_policies_v1
      WHERE start_role=session_user AND context_key=p_context AND tenant_id=v_tenant
        AND principal_id=p_principal AND enabled FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Installed policy scope denied' USING ERRCODE='AV001'; END IF;
    v_start:=convert_from(p_start,'UTF8')::jsonb;v_plan:=v_start->'plan';
    IF v_start->>'schema_revision' IS DISTINCT FROM '6'
       OR v_plan#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_plan#>>'{scope,run_id}' IS DISTINCT FROM p_run::text
       OR coalesce(v_plan->>'hash','') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_plan->'nodes') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_plan->'allowed_effects') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_start->'admitted') IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Installed policy plan identity denied' USING ERRCODE='AV001'; END IF;
    v_nodes:=jsonb_array_length(v_plan->'nodes');
    IF v_nodes NOT BETWEEN 1 AND 64 OR EXISTS(
        SELECT 1 FROM jsonb_array_elements(v_plan->'nodes') n
        WHERE jsonb_typeof(n->'permitted_effects') IS DISTINCT FROM 'array')
    THEN RAISE EXCEPTION 'Installed policy plan shape denied' USING ERRCODE='AV001'; END IF;
    SELECT array_agg(DISTINCT e ORDER BY e),count(*) INTO v_effects,v_count
      FROM jsonb_array_elements(v_plan->'nodes') n
      CROSS JOIN LATERAL jsonb_array_elements_text(n->'permitted_effects') e;
    IF v_count NOT BETWEEN 1 AND p.max_effect_dispatches
       OR NOT (v_effects <@ p.allowed_effects)
       OR v_effects IS DISTINCT FROM ARRAY(SELECT e FROM
         jsonb_array_elements_text(v_plan->'allowed_effects') e ORDER BY e)
       OR EXISTS(SELECT 1 FROM jsonb_each(v_start->'admitted') a
         WHERE jsonb_typeof(a.value->'payload') IS DISTINCT FROM 'array')
    THEN RAISE EXCEPTION 'Installed policy effect budget denied' USING ERRCODE='AV001'; END IF;
    SELECT coalesce(sum(jsonb_array_length(a.value->'payload')),0) INTO v_bytes
        FROM jsonb_each(v_start->'admitted') a;
    IF v_bytes>p.max_source_bytes THEN
       RAISE EXCEPTION 'Installed policy source budget denied' USING ERRCODE='AV001';
    END IF;
    IF label IS NOT NULL THEN
        topic:='topic|'||(label->>'site_key')||'|'||(label->>'topic_key');
        IF coalesce(topic,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
           OR coalesce(octet_length(label->>'object'),0) NOT BETWEEN 1 AND 128
           OR NOT pipeline.site_architect_policy_context_matches_v1(p_context,topic,v_tenant)
        THEN RAISE EXCEPTION 'Attempt topic outside installed scope' USING ERRCODE='AV001'; END IF;
    ELSIF p_context LIKE 'topic|%' THEN
        topic:=p_context;
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    INSERT INTO pipeline.operation_dag_business_runs_v1(
        run_id,tenant_id,context_key,plan_hash,parent_workflow_id,issued_at,expires_at,
        policy_principal_id,policy_revision,policy_start_sha256,discovery_context,discovery_object,discovery_operations)
    VALUES(p_run,v_tenant,p_context,v_plan->>'hash','alegria-operation-dag-v2-'||p_run::text,
        v_now,v_now+make_interval(secs=>p.max_run_seconds),p.principal_id,p.revision,
        encode(public.digest(p_start,'sha256'),'hex'),topic,label->>'object',
        (SELECT jsonb_agg(n->'operation' ORDER BY ord) FROM jsonb_array_elements(v_plan->'nodes') WITH ORDINALITY t(n,ord)))
    ON CONFLICT(run_id) DO NOTHING;
    IF FOUND THEN RETURN TRUE; END IF;
    -- A reused correlation ID is not a new authorization. Only an exact
    -- repetition of the same installed-policy request may be reconciled.
    IF NOT EXISTS(SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
       WHERE b.run_id=p_run AND b.tenant_id=v_tenant AND b.context_key=p_context
         AND b.issued_by=session_user AND b.policy_principal_id=p.principal_id
         AND b.discovery_context IS NOT DISTINCT FROM topic
         AND b.discovery_object IS NOT DISTINCT FROM (label->>'object')
         AND b.policy_revision=p.revision AND b.plan_hash=v_plan->>'hash'
         AND b.policy_start_sha256=encode(public.digest(p_start,'sha256'),'hex'))
    THEN RAISE EXCEPTION 'Installed policy request identity conflict' USING ERRCODE='AV001'; END IF;
    RETURN FALSE;
END;
$$;
CREATE OR REPLACE FUNCTION pipeline.read_site_state_for_run_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_context TEXT,p_parent_run TEXT,
    p_plan_hash TEXT,p_parent BYTEA,p_input BYTEA
) RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $observation$
DECLARE v_input JSONB;v_selector JSONB;v_context TEXT;v_scope TEXT;
    v_limit INTEGER;v_after TEXT;v_result JSONB;v_invalid BOOLEAN;
    v_matches BIGINT; v_rights TEXT[];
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
    -- Keep the exact existing LOGIN and its restricted function grants.
    -- The v2 operation and input schema must both be pinned in the Start.
    IF v_input ? 'topic_key' THEN
        v_context:='topic|'||(v_input->>'site_key')||'|'||(v_input->>'topic_key');
        v_limit:=(v_input#>>'{page,limit}')::integer;
        v_after:=v_input#>>'{page,after}';
        IF v_input->>'tenant_id' IS DISTINCT FROM p_tenant
           OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
           OR v_context IS DISTINCT FROM p_context OR coalesce(v_limit,0) NOT BETWEEN 1 AND 50
           OR convert_from(p_parent,'UTF8')::jsonb#>>'{plan,hash}' IS DISTINCT FROM p_plan_hash
        THEN RAISE EXCEPTION 'Invalid overview scope' USING ERRCODE='AV001'; END IF;
        PERFORM pipeline.require_site_architect_single_external_v2(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
            'site.state.read','postgres_store','postgres.site_state.read','site.state.read.request',2,2);
        -- Site discovery does not confer source/knowledge read access.
        SELECT p.allowed_effects INTO v_rights
        FROM pipeline.operation_dag_business_runs_v1 b
        JOIN pipeline.site_architect_execution_policies_v1 p
          ON p.tenant_id=b.tenant_id AND p.context_key=b.context_key AND p.start_role=b.issued_by
          AND p.principal_id=b.policy_principal_id AND p.revision=b.policy_revision AND p.enabled
        WHERE b.run_id=p_run;
        IF NOT FOUND THEN RAISE EXCEPTION 'Overview authorization revoked' USING ERRCODE='AV001'; END IF;
        WITH actor AS (
            SELECT * FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run
        ), candidates AS NOT MATERIALIZED (
            SELECT b.* FROM pipeline.operation_dag_business_runs_v1 b JOIN actor a
              ON a.tenant_id=b.tenant_id AND a.context_key=b.context_key AND a.issued_by=b.issued_by
             AND a.policy_principal_id=b.policy_principal_id
            WHERE b.discovery_context=v_context AND b.run_id<>p_run
              AND b.issued_at<=a.issued_at
              AND (v_input->>'operation' IS NULL OR b.discovery_operations @>
                  jsonb_build_array(jsonb_build_object('id',v_input->>'operation')))
              AND (v_input->>'object' IS NULL OR b.discovery_object=v_input->>'object')
              AND (v_input->>'since' IS NULL OR b.issued_at>=to_timestamp((v_input->>'since')::bigint))
              AND (v_input->>'before' IS NULL OR b.issued_at<to_timestamp((v_input->>'before')::bigint))
        ), anchor AS (
            SELECT issued_at,run_id FROM candidates WHERE run_id=v_after::uuid
        ), selected AS MATERIALIZED (
            SELECT b.* FROM candidates b WHERE v_after IS NULL
              OR (b.issued_at,b.run_id)<(SELECT issued_at,run_id FROM anchor)
            ORDER BY b.issued_at DESC,b.run_id DESC LIMIT v_limit+1
        ), visible AS (
            SELECT * FROM selected ORDER BY issued_at DESC,run_id DESC LIMIT v_limit
        ), questions AS (
            SELECT DISTINCT ON (question_key) commit_doc FROM kb.research_question_revisions_v1
            WHERE context_key=v_context ORDER BY question_key,revision DESC
        ), facts AS (
            SELECT DISTINCT ON (claim_key,edition_key) commit_doc,edition_key FROM kb.verified_knowledge_revisions_v1
            WHERE context_key=v_context ORDER BY claim_key,edition_key,revision DESC
        )
        SELECT jsonb_build_object('request',v_input,'observed_at',transaction_timestamp(),
            'project_revision',(SELECT max(revision) FROM site.site_project_revisions_v1
                WHERE site_context='site|'||(v_input->>'site_key') AND workspace_context=(SELECT context_key FROM actor)),
            'topic_revision',(SELECT max(revision) FROM site.site_topic_revisions_v1 WHERE topic_context=v_context),
            'authored_snapshots',CASE WHEN 'postgres.evidence.sources.read'=ANY(v_rights) THEN
                (SELECT count(*) FROM kb.authored_source_snapshots_v1 WHERE context_key=v_context) END,
            'captured_pages',CASE WHEN 'postgres.evidence.sources.read'=ANY(v_rights) THEN
                (SELECT count(DISTINCT page_id) FROM pipeline.raw_source_registration_receipts_v1
                    WHERE context_key=v_context AND tenant_id=p_tenant) END,
            'fact_editions',CASE WHEN 'postgres.knowledge.verified.search'=ANY(v_rights) THEN
                (SELECT coalesce(jsonb_agg(edition_key ORDER BY edition_key),'[]'::jsonb) FROM
                   (SELECT DISTINCT edition_key FROM facts WHERE edition_key<>'{}'::jsonb) e) END,
            'open_questions',CASE WHEN 'postgres.knowledge.research_questions.query'=ANY(v_rights)
                THEN (SELECT count(*) FROM questions WHERE commit_doc->>'state'='open') END,
            'confirmed_claims',CASE WHEN 'postgres.knowledge.verified.search'=ANY(v_rights)
                THEN (SELECT count(*) FROM facts WHERE commit_doc#>>'{change,kind}'='confirm') END,
            'attempts',coalesce((SELECT jsonb_agg(jsonb_build_object('request_id',run_id,'issued_at',issued_at,
                'operations',discovery_operations,'object',discovery_object,'revoked',revoked_at IS NOT NULL,
                'expired',expires_at<=transaction_timestamp()) ORDER BY issued_at DESC,run_id DESC) FROM visible),'[]'::jsonb),
            'next_after',CASE WHEN (SELECT count(*) FROM selected)>v_limit
                THEN (SELECT run_id FROM visible ORDER BY issued_at,run_id LIMIT 1) END,
            'history_required',true,'historical_coverage_complete',false),
            v_after IS NOT NULL AND NOT EXISTS(SELECT FROM anchor) INTO v_result,v_invalid;
        IF v_invalid THEN RAISE EXCEPTION 'Unknown attempt boundary' USING ERRCODE='AV001'; END IF;
        IF octet_length(v_result::text)>524288 THEN RAISE EXCEPTION 'Overview too large' USING ERRCODE='AV004'; END IF;
        RETURN v_result;
    END IF;
    v_selector:=v_input->'scope';
    IF v_input->>'tenant_id' IS DISTINCT FROM p_tenant
       OR jsonb_typeof(v_selector) IS DISTINCT FROM 'object'
       OR convert_from(p_parent,'UTF8')::jsonb#>>'{plan,hash}' IS DISTINCT FROM p_plan_hash
       OR COALESCE(jsonb_typeof(v_input #> '{page,limit}'),'null')<>'number'
       OR (v_input #>> '{page,limit}') !~ '^[0-9]+$'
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
        IF coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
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
    IF v_matches<>1 OR v_scope IS NULL OR v_scope !~ '^[a-f0-9]{64}$'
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
COMMIT;
