-- Read current durable bases for K10. No write or verification promotion.
BEGIN;
SET LOCAL lock_timeout='5s';

-- Private shared reader, also used by the locked verified writer.
CREATE FUNCTION pipeline.resolve_knowledge_admissibility_v1(
    v_context TEXT,v_tenant TEXT,v_claim TEXT)
RETURNS JSONB LANGUAGE plpgsql STABLE STRICT SET search_path=pg_catalog AS $$
DECLARE v_result JSONB;
BEGIN
    -- All the current versions and material are read from one statement
    -- snapshot. A future verified commit must repeat the check under locks.
    WITH c AS (
        SELECT * FROM kb.knowledge_candidate_revisions_v1
        WHERE context_key=v_context AND claim_key=v_claim ORDER BY revision DESC LIMIT 1
    )
    SELECT jsonb_build_object(
        'candidate',c.candidate_doc,
        'candidate_receipt_valid',CASE WHEN c.revision IS NULL THEN true ELSE EXISTS(
            SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE r.context_key=v_context AND r.claim_key=v_claim AND r.revision=c.revision
              AND b.tenant_id=v_tenant AND b.context_key=v_context) END,
        'basis',pipeline.resolve_knowledge_candidate_basis_v1(v_context,v_tenant,c.candidate_doc),
        'current_schema_revision',(SELECT max(s.revision) FROM kb.knowledge_schema_revisions_v1 s
            WHERE s.context_key=v_context AND s.schema_key=c.schema_key),
        'current_dictionary_revision',(SELECT max(s.revision) FROM kb.knowledge_entity_dictionary_revisions_v1 s
            WHERE s.context_key=v_context AND s.schema_key=c.schema_key),
        'decision',CASE WHEN d.decision_revision IS NULL THEN NULL ELSE jsonb_build_object(
            'decision',d.decision_doc,
            'recorded_by',CASE WHEN b.tenant_id=v_tenant AND b.context_key=v_context
                               AND b.policy_principal_id=d.recorded_by THEN d.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,'dispatch_key',d.dispatch_key) END,
        'additional_materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,d.decision_doc),
        'policy',CASE WHEN p.revision IS NULL THEN NULL ELSE jsonb_build_object(
            'policy',p.policy_doc,'recorded_by',p.recorded_by,
            'recorded_at_utc_seconds',floor(extract(epoch FROM p.recorded_at))::bigint) END,
        'evaluated_at_utc_seconds',floor(extract(epoch FROM transaction_timestamp()))::bigint)
        INTO v_result
        FROM (SELECT 1) anchor
        LEFT JOIN c ON true
        LEFT JOIN LATERAL (
            SELECT * FROM kb.candidate_expert_decisions_v1 d
            WHERE d.context_key=v_context AND d.claim_key=v_claim AND d.candidate_revision=c.revision
            ORDER BY d.decision_revision DESC LIMIT 1
        ) d ON true
        LEFT JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=d.run_id
        LEFT JOIN LATERAL (
            SELECT * FROM kb.source_policy_revisions_v1 p
            WHERE p.context_key=v_context
              AND p.source_kind=CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                                  THEN 'authored' ELSE 'captured' END
              AND p.source_key_hash=public.digest(CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                  THEN substring(c.candidate_doc#>>'{claim,evidence,source,source_key}' FROM 10)
                  ELSE c.candidate_doc#>>'{claim,evidence,source,source_key}' END,'sha256')
              AND p.source_key=CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                  THEN substring(c.candidate_doc#>>'{claim,evidence,source,source_key}' FROM 10)
                  ELSE c.candidate_doc#>>'{claim,evidence,source,source_key}' END
            ORDER BY p.revision DESC LIMIT 1
        ) p ON true;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_knowledge_admissibility_v1(TEXT,TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.read_knowledge_admissibility_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
    THEN RAISE EXCEPTION 'Admissibility input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim:=v_req->>'claim_key';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','decision_revision']) AS keys(key)
           WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
              OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Admissibility scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'candidate_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_req->>'decision_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Admissibility revision denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.admissibility.assess',
        'postgres_store','postgres.knowledge.admissibility.assess','knowledge.admissibility_request');

    RETURN pipeline.resolve_knowledge_admissibility_v1(v_context,v_tenant,v_claim);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_knowledge_admissibility_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
