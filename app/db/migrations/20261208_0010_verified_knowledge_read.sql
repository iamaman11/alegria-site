-- Read an immutable knowledge revision and its original evidence, optionally
-- assessing the current basis. This read never mutates the knowledge ledger.
BEGIN;
SET LOCAL lock_timeout='5s';

-- Shared durable read, called only inside admitted owner functions.
CREATE FUNCTION pipeline.resolve_verified_knowledge_read_v1(
    v_context TEXT,v_tenant TEXT,v_claim TEXT,v_kind TEXT,v_value BIGINT)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_result JSONB;
BEGIN
    WITH selected AS (
        SELECT * FROM kb.verified_knowledge_revisions_v1 k
        WHERE k.context_key=v_context AND k.claim_key=v_claim
          AND (v_kind='current' OR (v_kind='exact' AND k.revision=v_value)
              OR (v_kind='as_of' AND floor(extract(epoch FROM k.recorded_at))<=v_value))
        ORDER BY k.revision DESC LIMIT 1
    )
    SELECT jsonb_build_object(
        'receipt',jsonb_build_object('commit',k.commit_doc,'basis',k.basis_doc,
            'recorded_by',CASE WHEN kb_run.tenant_id=v_tenant AND kb_run.context_key=v_context
                               AND kb_run.policy_principal_id=k.recorded_by THEN k.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM k.recorded_at))::bigint,
            'dispatch_key',k.dispatch_key),
        'latest_revision',(SELECT max(n.revision) FROM kb.verified_knowledge_revisions_v1 n
            WHERE n.context_key=v_context AND n.claim_key=v_claim),
        'superseded_by_revision',(SELECT min(n.revision) FROM kb.verified_knowledge_revisions_v1 n
            WHERE n.context_key=v_context AND n.claim_key=v_claim AND n.revision>k.revision),
        'candidate',c.candidate_doc,
        'candidate_receipt_valid',CASE WHEN k.candidate_revision IS NULL THEN true ELSE EXISTS(
            SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE r.context_key=v_context AND r.claim_key=v_claim AND r.revision=k.candidate_revision
              AND b.tenant_id=v_tenant AND b.context_key=v_context) END,
        'basis',pipeline.resolve_knowledge_candidate_basis_v1(v_context,v_tenant,c.candidate_doc),
        'decision',CASE WHEN d.decision_revision IS NULL THEN NULL ELSE jsonb_build_object(
            'decision',d.decision_doc,
            'recorded_by',CASE WHEN db_run.tenant_id=v_tenant AND db_run.context_key=v_context
                               AND db_run.policy_principal_id=d.recorded_by THEN d.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,
            'dispatch_key',d.dispatch_key) END,
        'additional_materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,d.decision_doc),
        'policy',CASE WHEN p.revision IS NULL THEN NULL ELSE jsonb_build_object(
            'policy',p.policy_doc,'recorded_by',CASE WHEN EXISTS(
                SELECT 1 FROM pipeline.source_policy_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE r.context_key=p.context_key AND r.source_kind=p.source_kind
                  AND r.source_key=p.source_key AND r.revision=p.revision
                  AND b.tenant_id=v_tenant AND b.context_key=v_context
                  AND b.policy_principal_id=p.recorded_by) THEN p.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM p.recorded_at))::bigint) END,
        'current_admission',CASE WHEN v_kind='current' AND k.candidate_revision IS NOT NULL
            THEN pipeline.resolve_knowledge_admissibility_v1(v_context,v_tenant,v_claim) END,
        'evaluated_date_utc',jsonb_build_object(
            'year',extract(year FROM transaction_timestamp() AT TIME ZONE 'UTC')::int,
            'month',extract(month FROM transaction_timestamp() AT TIME ZONE 'UTC')::int,
            'day',extract(day FROM transaction_timestamp() AT TIME ZONE 'UTC')::int))
        INTO v_result
        FROM selected k
        JOIN pipeline.operation_dag_business_runs_v1 kb_run ON kb_run.run_id=k.run_id
        LEFT JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=k.context_key
            AND c.claim_key=k.claim_key AND c.revision=k.candidate_revision
        LEFT JOIN kb.candidate_expert_decisions_v1 d ON d.context_key=k.context_key
            AND d.claim_key=k.claim_key AND d.candidate_revision=k.candidate_revision
            AND d.decision_revision=k.decision_revision
        LEFT JOIN pipeline.operation_dag_business_runs_v1 db_run ON db_run.run_id=d.run_id
        LEFT JOIN kb.source_policy_revisions_v1 p ON p.context_key=k.context_key
            AND p.source_kind=k.source_kind AND p.source_key_hash=k.source_key_hash
            AND p.source_key=k.source_key AND p.revision=k.source_policy_revision;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_verified_knowledge_read_v1(TEXT,TEXT,TEXT,TEXT,BIGINT) FROM PUBLIC;

CREATE FUNCTION pipeline.read_verified_knowledge_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim TEXT;v_kind TEXT;v_value BIGINT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
    THEN RAISE EXCEPTION 'Verified read input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim:=v_req->>'claim_key';v_kind:=v_req#>>'{selection,kind}';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_kind,'') NOT IN ('current','exact','as_of')
    THEN RAISE EXCEPTION 'Verified read scope denied' USING ERRCODE='AV001'; END IF;
    IF v_kind='exact' THEN
        IF jsonb_typeof(v_req#>'{selection,revision}') IS DISTINCT FROM 'number'
           OR coalesce(v_req#>>'{selection,revision}','') !~ '^[0-9]+$'
           OR (v_req#>>'{selection,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Verified read revision denied' USING ERRCODE='AV001'; END IF;
        v_value:=(v_req#>>'{selection,revision}')::bigint;
    ELSIF v_kind='as_of' THEN
        IF jsonb_typeof(v_req#>'{selection,utc_seconds}') IS DISTINCT FROM 'number'
           OR coalesce(v_req#>>'{selection,utc_seconds}','') !~ '^[0-9]+$'
           OR (v_req#>>'{selection,utc_seconds}')::numeric NOT BETWEEN 1 AND
              least(253402300799,floor(extract(epoch FROM transaction_timestamp())))
        THEN RAISE EXCEPTION 'Verified read historical time denied' USING ERRCODE='AV001'; END IF;
        v_value:=(v_req#>>'{selection,utc_seconds}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.verified.read',
        'postgres_store','postgres.knowledge.verified.read','knowledge.verified_read');

    RETURN pipeline.resolve_verified_knowledge_read_v1(v_context,v_tenant,v_claim,v_kind,v_value);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_verified_knowledge_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
-- Search the selected revision, not old candidates that were replaced or
-- revoked. Scope and typed filters are applied before bounded keyset paging.
CREATE FUNCTION pipeline.search_verified_knowledge_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_kind TEXT;v_value BIGINT;v_limit INT;
    v_schema TEXT;v_subject_key TEXT;v_subject_type TEXT;v_predicate TEXT;v_after TEXT;
    v_result JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
    THEN RAISE EXCEPTION 'Verified search input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_kind:=v_req#>>'{selection,kind}';v_schema:=v_req->>'schema_key';
    v_subject_key:=v_req#>>'{subject,entity_key}';v_subject_type:=v_req#>>'{subject,entity_type}';
    v_predicate:=v_req->>'predicate_key';v_after:=v_req->>'after_claim_key';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_kind,'') NOT IN ('current','as_of')
       OR ((v_subject_key IS NULL) IS DISTINCT FROM (v_subject_type IS NULL))
       OR EXISTS(SELECT 1 FROM unnest(ARRAY[v_schema,v_subject_key,v_subject_type,v_predicate,v_after]) AS keys(key)
            WHERE key IS NOT NULL AND key COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR jsonb_typeof(v_req->'limit') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'limit','') !~ '^[0-9]+$'
    THEN RAISE EXCEPTION 'Verified search scope or filter denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'limit')::numeric NOT BETWEEN 1 AND 4
    THEN RAISE EXCEPTION 'Verified search limit denied' USING ERRCODE='AV001'; END IF;
    v_limit:=(v_req->>'limit')::int;
    IF v_kind='as_of' THEN
        IF jsonb_typeof(v_req#>'{selection,utc_seconds}') IS DISTINCT FROM 'number'
           OR coalesce(v_req#>>'{selection,utc_seconds}','') !~ '^[0-9]+$'
           OR (v_req#>>'{selection,utc_seconds}')::numeric NOT BETWEEN 1 AND
              least(253402300799,floor(extract(epoch FROM transaction_timestamp())))
        THEN RAISE EXCEPTION 'Verified search time denied' USING ERRCODE='AV001'; END IF;
        v_value:=(v_req#>>'{selection,utc_seconds}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.verified.search',
        'postgres_store','postgres.knowledge.verified.search','knowledge.verified_search');

    WITH selected AS (
        SELECT DISTINCT ON (k.claim_key) k.claim_key,k.candidate_revision
        FROM kb.verified_knowledge_revisions_v1 k
        WHERE k.context_key=v_context AND (v_after IS NULL OR k.claim_key COLLATE "C">v_after COLLATE "C")
          AND (v_kind='current' OR floor(extract(epoch FROM k.recorded_at))<=v_value)
        ORDER BY k.claim_key,k.revision DESC
    ), hits AS (
        SELECT k.claim_key FROM selected k
        JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=v_context
            AND c.claim_key=k.claim_key AND c.revision=k.candidate_revision
        WHERE (v_schema IS NULL OR c.schema_key=v_schema)
          AND (v_subject_key IS NULL OR (c.candidate_doc#>>'{claim,subject,entity_key}'=v_subject_key
               AND c.candidate_doc#>>'{claim,subject,entity_type}'=v_subject_type))
          AND (v_predicate IS NULL OR c.candidate_doc#>>'{claim,predicate_key}'=v_predicate)
        ORDER BY k.claim_key COLLATE "C" LIMIT v_limit+1
    )
    SELECT coalesce(jsonb_agg(pipeline.resolve_verified_knowledge_read_v1(
        v_context,v_tenant,h.claim_key,v_kind,v_value) ORDER BY h.claim_key COLLATE "C"),'[]'::jsonb)
        INTO v_result FROM hits h;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.search_verified_knowledge_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
