-- Complete, independently governed durable Truth input. No caller-supplied
-- source policy, candidate status or subset can mint authoritative evidence.
-- The same context/raw/source locks are held until the caller transaction ends.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.read_verified_truth_commit_snapshot_v1(
    p_tenant TEXT,p_context TEXT)
RETURNS TABLE(candidate_set_sha256 TEXT,candidates JSONB)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_count BIGINT;v_rows JSONB;v_hash TEXT;v_page BIGINT;v_section BIGINT;
    v_initial_refs JSONB;v_current_refs JSONB;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_context IS NULL OR octet_length(p_context) NOT BETWEEN 1 AND 512
       OR NOT EXISTS (SELECT 1 FROM pipeline.tenant_context_ownership o
            WHERE o.tenant_id=p_tenant AND o.context_key=p_context)
       OR has_function_privilege(session_user,
          'pipeline.confirm_truth_source_policy_v1(text,text,text,text)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.revoke_truth_source_policy_v1(text,text,uuid)','EXECUTE')
       OR EXISTS (
          SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
          WHERE (n.nspname,c.relname) IN (
            ('raw','pages'),('raw','sections'),('kb','sources'),
            ('pipeline','truth_source_policy_confirmations_v1'),
            ('pipeline','tenant_context_ownership'),('pipeline','tenant_role_ownership'),
            ('pipeline','operation_dag_business_runs_v1'),
            ('pipeline','operation_dag_run_governance_v2'))
            AND (has_any_column_privilege(session_user,c.oid,'INSERT')
              OR has_any_column_privilege(session_user,c.oid,'UPDATE')
              OR has_table_privilege(session_user,c.oid,'DELETE')
              OR has_table_privilege(session_user,c.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'Verified Truth snapshot reader identity denied'
        USING ERRCODE='AV001'; END IF;

    PERFORM pg_advisory_xact_lock(hashtextextended('truth-context|'||p_context,0));
    SELECT count(*) INTO v_count FROM extracted.rule_candidates c
        WHERE c.context_key=p_context;
    IF v_count NOT BETWEEN 1 AND 128 OR EXISTS (
        SELECT 1 FROM extracted.rule_candidates c
        WHERE c.context_key=p_context
          AND (c.tenant_id IS DISTINCT FROM p_tenant
            OR c.raw_section_id IS DISTINCT FROM c.evidence_section_id))
    THEN RAISE EXCEPTION 'Complete bounded tenant candidate set required'
        USING ERRCODE='CS001'; END IF;

    -- Lock in the same order as the canonical raw/Truth writers.
    SELECT jsonb_agg(jsonb_build_array(s.id,s.page_id) ORDER BY s.id,s.page_id)
        INTO v_initial_refs FROM (SELECT DISTINCT s.id,s.page_id
            FROM extracted.rule_candidates c JOIN raw.sections s ON s.id=c.raw_section_id
            WHERE c.context_key=p_context) s;
    FOR v_page IN SELECT DISTINCT s.page_id FROM extracted.rule_candidates c
        JOIN raw.sections s ON s.id=c.raw_section_id
        WHERE c.context_key=p_context ORDER BY s.page_id
    LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended('raw-evidence|pages|'||v_page::text,0));
    END LOOP;
    FOR v_section IN SELECT DISTINCT c.raw_section_id FROM extracted.rule_candidates c
        WHERE c.context_key=p_context ORDER BY c.raw_section_id
    LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended('raw-evidence|sections|'||v_section::text,0));
    END LOOP;
    SELECT jsonb_agg(jsonb_build_array(s.id,s.page_id) ORDER BY s.id,s.page_id)
        INTO v_current_refs FROM (SELECT DISTINCT s.id,s.page_id
            FROM extracted.rule_candidates c JOIN raw.sections s ON s.id=c.raw_section_id
            WHERE c.context_key=p_context) s;
    IF v_initial_refs IS DISTINCT FROM v_current_refs THEN
        RAISE EXCEPTION 'Raw parent changed while locking' USING ERRCODE='CS001';
    END IF;

    -- Retain actual independent source policy, confirmations and concept
    -- validity through the write. A revoke/registry change cannot interleave.
    PERFORM k.source_key FROM kb.sources k
        WHERE k.source_key IN (SELECT c.source_key FROM extracted.rule_candidates c
            WHERE c.context_key=p_context)
        ORDER BY k.source_key FOR SHARE;
    PERFORM p.confirmation_id FROM pipeline.truth_source_policy_confirmations_v1 p
        WHERE p.tenant_id=p_tenant AND p.context_key=p_context AND p.revoked_at IS NULL
          AND p.source_key IN (SELECT c.source_key FROM extracted.rule_candidates c
            WHERE c.context_key=p_context)
        ORDER BY p.source_key FOR SHARE;
    PERFORM k.concept_key FROM kb.concepts k
        WHERE k.concept_key IN (SELECT c.concept_canonical_key FROM extracted.rule_candidates c
            WHERE c.context_key=p_context)
        ORDER BY k.concept_key FOR SHARE;

    IF EXISTS (
        SELECT 1 FROM extracted.rule_candidates c
        LEFT JOIN raw.sections s ON s.id=c.raw_section_id
        LEFT JOIN raw.pages p ON p.id=s.page_id
        LEFT JOIN kb.sources k ON k.source_key=c.source_key AND k.status='active'
        LEFT JOIN pipeline.truth_source_policy_confirmations_v1 x
          ON x.tenant_id=p_tenant AND x.context_key=p_context
          AND x.source_key=k.source_key AND x.revoked_at IS NULL
          AND x.policy_hash=pipeline.truth_source_policy_hash_v1(k)
          AND x.confirmed_by<>session_user
        LEFT JOIN kb.concepts concept ON concept.concept_key=c.concept_canonical_key
            AND concept.status='active'
        WHERE c.context_key=p_context AND (
          s.id IS NULL OR p.id IS NULL OR k.source_key IS NULL OR x.confirmation_id IS NULL
          OR concept.concept_key IS NULL
          OR s.tenant_id IS DISTINCT FROM p_tenant OR p.tenant_id IS DISTINCT FROM p_tenant
          OR p.url IS DISTINCT FROM c.source_key OR p.final_url IS DISTINCT FROM p.url
          OR s.content_hash IS DISTINCT FROM c.source_snapshot_hash
          OR p.raw_html IS NULL OR p.content_hash IS NULL OR s.content_hash IS NULL
          OR p.raw_html_bytes IS DISTINCT FROM octet_length(p.raw_html)
          OR octet_length(p.raw_html) NOT BETWEEN 1 AND 2097152
          OR octet_length(s.content_md) NOT BETWEEN 1 AND 2097152
          OR p.status_code IS NULL OR p.status_code NOT BETWEEN 200 AND 299
          OR lower(btrim(split_part(coalesce(p.content_type,''),';',1))) NOT IN ('text/html','html','application/xhtml+xml')
          OR k.freshness_ttl_days IS NULL OR k.freshness_ttl_days<=0
          OR btrim(k.independence_group_key)='' OR k.trust_level NOT BETWEEN 1 AND 5
          OR s.section_order IS NULL OR s.section_order<0
          OR s.heading_level IS NULL OR s.heading_level NOT BETWEEN 0 AND 4
          OR s.heading_path IS NULL OR s.section_type IS NULL))
    THEN RAISE EXCEPTION 'Current complete independently confirmed evidence required'
        USING ERRCODE='CS001'; END IF;

    -- Bound the aggregate before constructing its JSONB transport representation.
    IF (SELECT sum(octet_length(p.raw_html)+octet_length(s.content_md)+octet_length(to_jsonb(c)::text))
        FROM extracted.rule_candidates c JOIN raw.sections s ON s.id=c.raw_section_id
        JOIN raw.pages p ON p.id=s.page_id WHERE c.context_key=p_context)>8388608
    THEN RAISE EXCEPTION 'Verified Truth snapshot exceeds byte budget' USING ERRCODE='54000'; END IF;

    SELECT jsonb_agg(jsonb_build_object(
        'candidate_id',c.rule_candidate_id,'role',c.role,'concept',c.concept_canonical_key,
        'raw_mention',c.raw_mention,'params',c.params,'scope',c.scope,
        'unresolved_applicability',(c.applies_to_profiles<>'[]'::jsonb OR
            btrim(c.conditions_raw)<>'' OR btrim(c.exceptions_raw)<>'' OR c.alternatives<>'[]'::jsonb),
        'severity',c.severity,'derivation_type',c.derivation_type,'confidence',c.confidence,
        'is_numeric',c.is_numeric,'is_range',c.is_range,'is_incomplete',c.is_incomplete,
        'uncertainty_flags',c.uncertainty_flags,'stored_status',c.epistemic_status,
        'quote',c.evidence_quote,'span_start',c.span_start,'span_end',c.span_end,
        'provider',c.llm_provider,'model',c.llm_model,'prompt',c.prompt_version,
        'section_id',s.id,'page_id',p.id,'source_url',p.url,'source_domain',p.domain,
        'source_dtype',coalesce(p.dtype,''),'heading_path',s.heading_path,
        'heading_level',s.heading_level,'section_order',s.section_order,
        'section_type',s.section_type,'section_text',s.content_md,'section_hash',s.content_hash,
        'raw_html',p.raw_html,'page_hash',p.content_hash,
        'source_type',k.source_type,'authority_class',k.authority_class,
        'trust_level',k.trust_level,'independence_group',k.independence_group_key,
        'ttl_days',k.freshness_ttl_days,'override_eligible',k.override_eligible,
        'confirmation_id',x.confirmation_id,'policy_hash',x.policy_hash,
        'freshness',CASE WHEN p.snapshot_at IS NULL OR p.snapshot_at>statement_timestamp() THEN 'unknown'
            WHEN p.snapshot_at+make_interval(days=>k.freshness_ttl_days)<=statement_timestamp() THEN 'stale'
            ELSE 'fresh' END,
        'human_rejected',EXISTS (SELECT 1 FROM site.seo_hitl_tasks t
            WHERE t.scope_signature=c.context_key AND t.blocking_execution_key=c.rule_candidate_id
              AND t.task_type='truth_candidate_review'
              AND t.decision_payload->'review'->>'decision'='reject'
              AND t.decision_payload->>'source_snapshot_hash'=c.source_snapshot_hash
              AND t.decision_payload->>'context_key'=c.context_key
              AND t.decision_payload->>'candidate_id'=c.rule_candidate_id
              AND t.decision_payload->>'source_url'=c.source_key
              AND t.decision_payload->>'role'=c.role
              AND t.decision_payload->>'concept'=c.concept_canonical_key
              AND t.decision_payload->'params'=c.params AND t.decision_payload->'scope'=c.scope
              AND t.decision_payload->>'evidence_quote'=c.evidence_quote
              AND t.decision_payload->>'span_start'=c.span_start::text
              AND t.decision_payload->>'span_end'=c.span_end::text
              AND t.decision_payload->>'llm_provider'=c.llm_provider
              AND t.decision_payload->>'llm_model'=c.llm_model
              AND t.decision_payload->>'prompt_version'=c.prompt_version)
        ) ORDER BY c.rule_candidate_id) INTO v_rows
    FROM extracted.rule_candidates c JOIN raw.sections s ON s.id=c.raw_section_id
    JOIN raw.pages p ON p.id=s.page_id JOIN kb.sources k ON k.source_key=c.source_key
    JOIN pipeline.truth_source_policy_confirmations_v1 x
      ON x.tenant_id=p_tenant AND x.context_key=p_context AND x.source_key=k.source_key
      AND x.revoked_at IS NULL AND x.policy_hash=pipeline.truth_source_policy_hash_v1(k)
    WHERE c.context_key=p_context;
    IF jsonb_array_length(v_rows) IS DISTINCT FROM v_count THEN
        RAISE EXCEPTION 'Verified Truth snapshot cardinality changed' USING ERRCODE='CS001';
    END IF;
    SELECT pipeline.pg_truth_candidate_set_hash_v1(p_context) INTO v_hash;
    RETURN QUERY SELECT v_hash,v_rows;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_verified_truth_commit_snapshot_v1(TEXT,TEXT) FROM PUBLIC;
COMMIT;
