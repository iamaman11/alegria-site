-- Independent native read-only observation of site state and knowledge.
-- Existing tenant ownership, business root and exact server History seal.
-- No tables, writes, PUBLIC grants or alternative execution paths.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.require_scoped_observation_run_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_context TEXT,p_parent_run TEXT,
    p_plan_hash TEXT,p_parent BYTEA,p_input BYTEA,p_operation TEXT,
    p_owner TEXT,p_effect TEXT,p_schema TEXT
) RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $observation$
DECLARE v_parent JSONB;v_node JSONB;v_artifact TEXT;v_input JSONB;
BEGIN
    IF current_setting('transaction_isolation')<>'repeatable read'
       OR current_setting('transaction_read_only')<>'on'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'observation reader identity denied' USING ERRCODE='AV001'; END IF;
    IF NOT EXISTS(
        SELECT 1 FROM pipeline.operation_dag_run_governance_v2 g
        WHERE g.canonical_run_id=p_run AND g.parent_workflow_run_id=p_parent_run
    ) THEN RAISE EXCEPTION 'observation governance pending' USING ERRCODE='P0002'; END IF;
    IF NOT EXISTS(
        SELECT 1 FROM pipeline.operation_dag_run_governance_v2 g
        JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=g.canonical_run_id
        JOIN pipeline.tenant_context_ownership o ON o.context_key=g.context_key
        WHERE g.canonical_run_id=p_run AND g.parent_workflow_run_id=p_parent_run
          AND g.parent_workflow_id='alegria-operation-dag-v2-'||p_run::text
          AND g.parent_workflow_type='AlegriaOperationDagV2Workflow'
          AND g.parent_task_queue='alegria-operation-dag-v2'
          AND g.tenant_id=p_tenant AND b.tenant_id=p_tenant AND o.tenant_id=p_tenant
          AND g.context_key=p_context AND b.context_key=p_context
          AND g.plan_hash=p_plan_hash AND b.plan_hash=p_plan_hash
          AND b.parent_workflow_id=g.parent_workflow_id
          AND g.parent_start_sha256=encode(public.digest(p_parent,'sha256'),'hex')
          AND g.issued_by<>session_user AND b.issued_by<>session_user
          AND g.issued_by<>b.issued_by
          AND g.revoked_at IS NULL AND b.revoked_at IS NULL
          AND g.expires_at>clock_timestamp() AND b.expires_at>clock_timestamp()
    ) THEN RAISE EXCEPTION 'observation business scope denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM p_plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR ((v_parent #> '{plan,allowed_effects}') @> jsonb_build_array(p_effect)) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
       OR v_input #>> '{scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_input #>> '{scope,context_key}' IS DISTINCT FROM p_context
       OR COALESCE(jsonb_typeof(v_input #> '{page,limit}'),'null')<>'number'
       OR (v_input #>> '{page,limit}') !~ '^[0-9]+$'
       OR (v_input #>> '{page,limit}')::integer NOT BETWEEN 1 AND 50
       OR COALESCE(jsonb_typeof(v_input #> '{page,after}'),'null') NOT IN ('null','string')
       OR octet_length(v_input #>> '{page,after}')>512
    THEN RAISE EXCEPTION 'observation exact scope denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node #>> '{inputs,input,artifact}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',1)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(p_effect)
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('input',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM p_owner
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',p_schema,'revision',1)
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_input,i) FROM generate_series(0,octet_length(p_input)-1) i))
    THEN RAISE EXCEPTION 'observation exact artifact denied' USING ERRCODE='AV001'; END IF;
    RETURN v_input;
END;
$observation$;
REVOKE ALL ON FUNCTION pipeline.require_scoped_observation_run_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA,TEXT,TEXT,TEXT,TEXT
) FROM PUBLIC;

CREATE FUNCTION pipeline.read_site_state_for_run_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_context TEXT,p_parent_run TEXT,
    p_plan_hash TEXT,p_parent BYTEA,p_input BYTEA
) RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $observation$
DECLARE v_input JSONB;v_scope TEXT;v_limit INTEGER;v_after TEXT;v_result JSONB;
BEGIN
    v_input:=pipeline.require_scoped_observation_run_v1(
        p_run,p_instance,p_tenant,p_context,p_parent_run,p_plan_hash,p_parent,p_input,
        'site.state.read','postgres_store','postgres.site_state.read','site.state.read_request');
    v_scope:=v_input->>'scope_signature';
    v_limit:=(v_input #>> '{page,limit}')::integer;
    v_after:=v_input #>> '{page,after}';
    IF v_scope IS NULL OR v_scope !~ '^[a-f0-9]{64}$' THEN
        RAISE EXCEPTION 'invalid site scope identity' USING ERRCODE='AV001';
    END IF;
    -- The scope must belong to this exact context, not merely this market.
    IF NOT EXISTS(SELECT 1 FROM site.site_scopes s
        WHERE s.scope_signature=v_scope AND s.context_key=p_context) THEN
        RAISE EXCEPTION 'site scope unavailable' USING ERRCODE='AV002';
    END IF;
    IF EXISTS(
        SELECT 1 FROM site.page_nodes p
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.page_node_key
        LEFT JOIN site.page_nodes parent ON parent.page_node_key=p.parent_page_node_key
        LEFT JOIN site.site_scopes ps ON ps.scope_signature=parent.scope_signature
        LEFT JOIN pipeline.tenant_context_ownership own ON own.context_key=ps.context_key
        WHERE p.scope_signature=v_scope
          AND ((c.page_node_key IS NOT NULL AND c.scope_signature IS DISTINCT FROM v_scope)
               OR (p.parent_page_node_key IS NOT NULL AND own.tenant_id IS DISTINCT FROM p_tenant))
    ) THEN RAISE EXCEPTION 'site observation lineage denied' USING ERRCODE='AV003'; END IF;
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
    INTO v_result FROM site.site_scopes s WHERE s.scope_signature=v_scope AND s.context_key=p_context;
    IF octet_length(v_result::text)>524288 THEN
        RAISE EXCEPTION 'site observation exceeds result budget' USING ERRCODE='AV004';
    END IF;
    RETURN v_result;
END;
$observation$;
REVOKE ALL ON FUNCTION pipeline.read_site_state_for_run_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA
) FROM PUBLIC;

CREATE FUNCTION pipeline.read_knowledge_evidence_for_run_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_context TEXT,p_parent_run TEXT,
    p_plan_hash TEXT,p_parent BYTEA,p_input BYTEA
) RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $observation$
DECLARE v_input JSONB;v_kind TEXT;v_limit INTEGER;v_after TEXT;v_result JSONB;
BEGIN
    v_input:=pipeline.require_scoped_observation_run_v1(
        p_run,p_instance,p_tenant,p_context,p_parent_run,p_plan_hash,p_parent,p_input,
        'knowledge.evidence.query','postgres_truth','postgres.knowledge_evidence.read','knowledge.evidence.query_request');
    v_kind:=v_input->>'kind';
    v_limit:=(v_input #>> '{page,limit}')::integer;
    v_after:=v_input #>> '{page,after}';
    IF v_kind IS NULL OR v_kind NOT IN ('candidate','rule') THEN
        RAISE EXCEPTION 'unknown knowledge record kind' USING ERRCODE='AV001';
    END IF;
    -- Do not silently drop tenant-inconsistent evidence or return its quote.
    IF v_kind='candidate' AND EXISTS(
        SELECT 1 FROM extracted.rule_candidates c
        LEFT JOIN raw.sections s ON s.id=c.evidence_section_id AND s.tenant_id=p_tenant
        LEFT JOIN raw.pages p ON p.id=s.page_id AND p.tenant_id=p_tenant
        WHERE c.context_key=p_context AND (c.tenant_id IS DISTINCT FROM p_tenant OR p.id IS NULL)
    ) THEN RAISE EXCEPTION 'candidate evidence lineage denied' USING ERRCODE='AV003'; END IF;
    IF v_kind='rule' AND EXISTS(
        SELECT 1 FROM verified.rule_instances r
        LEFT JOIN raw.sections s ON s.id=r.evidence_section_id AND s.tenant_id=p_tenant
        LEFT JOIN raw.pages p ON p.id=s.page_id AND p.tenant_id=p_tenant
        WHERE r.context_key=p_context AND r.evidence_section_id IS NOT NULL AND p.id IS NULL
    ) THEN RAISE EXCEPTION 'rule evidence lineage denied' USING ERRCODE='AV003'; END IF;

    WITH records AS (
        SELECT c.rule_candidate_id AS id,c.concept_canonical_key AS concept_key,c.role,
            c.source_key,c.evidence_section_id,c.evidence_quote,c.source_snapshot_hash,
            c.span_start,c.span_end,jsonb_build_object('kind','candidate','status',c.epistemic_status) AS state
        FROM extracted.rule_candidates c
        WHERE v_kind='candidate' AND c.context_key=p_context AND c.tenant_id=p_tenant
        UNION ALL
        SELECT r.rule_instance_id,r.concept_key,r.role_type,r.source_key,
            r.evidence_section_id,r.evidence_quote,r.source_snapshot_hash,r.span_start,r.span_end,
            jsonb_build_object('kind','rule','status',r.status,
                'publish_admissibility',r.publish_admissibility,'freshness',r.freshness_class)
        FROM verified.rule_instances r
        WHERE v_kind='rule' AND r.context_key=p_context
    ), selected AS (
        SELECT * FROM records WHERE v_after IS NULL OR id COLLATE "C">v_after COLLATE "C"
        ORDER BY id COLLATE "C" LIMIT v_limit+1
    ), visible AS (
        SELECT * FROM selected ORDER BY id COLLATE "C" LIMIT v_limit
    ), observations AS (
        SELECT r.id,jsonb_build_object(
            'record_id',r.id,'concept_key',r.concept_key,'role',r.role,'state',r.state,
            'source_key',r.source_key,'source_policy_confirmed',EXISTS(
                SELECT 1 FROM pipeline.truth_source_policy_confirmations_v1 c
                JOIN kb.sources ks USING(source_key)
                WHERE c.tenant_id=p_tenant AND c.context_key=p_context AND c.source_key=r.source_key
                  AND c.revoked_at IS NULL AND ks.status='active'
                  AND c.policy_hash=pipeline.truth_source_policy_hash_v1(ks)),
            'evidence',CASE WHEN p.id IS NULL THEN NULL ELSE jsonb_build_object(
                'section_id',s.id,'page_id',p.id,'url',p.url,'quote',r.evidence_quote,
                'recorded_snapshot_hash',NULLIF(r.source_snapshot_hash,''),
                'observed_at',to_char(p.snapshot_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
                'span_start',r.span_start,'span_end',r.span_end) END
        ) AS row_data
        FROM visible r
        LEFT JOIN raw.sections s ON s.id=r.evidence_section_id AND s.tenant_id=p_tenant
        LEFT JOIN raw.pages p ON p.id=s.page_id AND p.tenant_id=p_tenant
    )
    SELECT jsonb_build_object('request',v_input,
        'observed_at',to_char(transaction_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
        'rows',COALESCE((SELECT jsonb_agg(row_data ORDER BY id COLLATE "C") FROM observations),'[]'::jsonb),
        'next_after',CASE WHEN (SELECT count(*) FROM selected)>v_limit
            THEN (SELECT max(id COLLATE "C") FROM visible) ELSE NULL END)
    INTO v_result;
    IF octet_length(v_result::text)>524288 THEN
        RAISE EXCEPTION 'knowledge observation exceeds result budget' USING ERRCODE='AV004';
    END IF;
    RETURN v_result;
END;
$observation$;
REVOKE ALL ON FUNCTION pipeline.read_knowledge_evidence_for_run_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA
) FROM PUBLIC;
COMMIT;
