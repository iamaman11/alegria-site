-- Canonical exact review request. The transaction remains caller-owned.
-- Both the existing Rust adapter and a future restricted native capability
-- call this same invoker function; it never grants table DML to a worker.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION site.request_truth_candidate_review_exact_v1(
    p_tenant TEXT,p_run TEXT,p_context TEXT,p_candidate TEXT,p_source_hash TEXT)
RETURNS TABLE(task_key TEXT,context_key TEXT,candidate_id TEXT,source_snapshot_hash TEXT,
    claim_digest TEXT,queue_state TEXT,created BOOLEAN)
LANGUAGE plpgsql SECURITY INVOKER SET search_path=pg_catalog AS $$
DECLARE c RECORD;t RECORD;v_created BIGINT;v_key TEXT;v_bytes BYTEA;v_quote TEXT;
    -- The exact Unicode White_Space set used by Rust str::trim().
    v_ws CONSTANT TEXT := U&'\0009\000A\000B\000C\000D\0020\0085\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000';
BEGIN
    IF p_tenant IS NULL OR p_tenant='' OR p_run IS NULL
       OR octet_length(p_run) NOT BETWEEN 1 AND 128
       OR p_context IS NULL OR octet_length(p_context) NOT BETWEEN 1 AND 512
       OR p_candidate IS NULL OR octet_length(p_candidate) NOT BETWEEN 1 AND 512
       OR p_source_hash IS NULL OR octet_length(p_source_hash) NOT BETWEEN 1 AND 512
       OR p_run<>btrim(p_run,v_ws) OR p_context<>btrim(p_context,v_ws)
       OR p_candidate<>btrim(p_candidate,v_ws) OR p_source_hash<>btrim(p_source_hash,v_ws)
       OR p_run ~ '[[:cntrl:]]' OR p_context ~ '[[:cntrl:]]'
       OR p_candidate ~ '[[:cntrl:]]' OR p_source_hash ~ '[[:cntrl:]]' THEN
        RAISE EXCEPTION 'invalid exact Truth review request' USING ERRCODE='AV001';
    END IF;
    v_key:='truth_candidate_review@1:'||p_candidate||':'||p_source_hash;
    IF octet_length(v_key)>512 THEN
        RAISE EXCEPTION 'exact Truth task identity exceeds bound' USING ERRCODE='AV001';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('truth-context|'||p_context,0));
    SELECT c1.source_snapshot_hash,c1.evidence_quote,c1.span_start,c1.span_end,
        s.content_md,s.content_hash INTO c
    FROM extracted.rule_candidates c1
    JOIN raw.sections s ON s.id=c1.raw_section_id
    JOIN raw.pages p ON p.id=s.page_id
    WHERE c1.rule_candidate_id=p_candidate AND c1.context_key=p_context
      AND c1.tenant_id=p_tenant AND s.tenant_id=p_tenant AND p.tenant_id=p_tenant
      AND c1.evidence_section_id=s.id AND c1.epistemic_status='needs_hitl'
    FOR SHARE OF c1,s,p;
    IF NOT FOUND OR c.source_snapshot_hash IS DISTINCT FROM p_source_hash
       OR c.content_hash IS DISTINCT FROM p_source_hash
       OR c.span_start IS NULL OR c.span_end IS NULL
       OR c.span_start<0 OR c.span_end<=c.span_start
       OR c.evidence_quote IS NULL OR btrim(c.evidence_quote,v_ws)=''
       OR c.content_md IS NULL THEN
        RAISE EXCEPTION 'exact Truth candidate or snapshot changed' USING ERRCODE='AV001';
    END IF;
    v_bytes:=convert_to(c.content_md,'UTF8');
    IF c.span_end>octet_length(v_bytes) THEN
        RAISE EXCEPTION 'exact Truth evidence span exceeds source' USING ERRCODE='AV001';
    END IF;
    -- convert_from fails closed if either endpoint bisects a UTF-8 scalar.
    v_quote:=convert_from(substring(v_bytes FROM c.span_start+1 FOR c.span_end-c.span_start),'UTF8');
    IF btrim(v_quote,v_ws) IS DISTINCT FROM c.evidence_quote THEN
        RAISE EXCEPTION 'exact Truth evidence quote changed' USING ERRCODE='AV001';
    END IF;
    -- A definer caller must not let legacy or foreign tasks be rewritten
    -- through the shared candidate-filtered reconciliation function.
    IF EXISTS (SELECT 1 FROM site.seo_hitl_tasks t1
        WHERE t1.task_type='truth_candidate_review'
          AND t1.scope_signature=p_context AND t1.blocking_execution_key=p_candidate
          AND t1.tenant_id IS DISTINCT FROM p_tenant) THEN
        RAISE EXCEPTION 'exact Truth review task tenant differs' USING ERRCODE='AV001';
    END IF;
    v_created:=site.reconcile_truth_candidate_reviews_filtered_v1(p_context,p_run,p_candidate);
    IF v_created NOT BETWEEN 0 AND 1 THEN
        RAISE EXCEPTION 'exact Truth review created multiple tasks' USING ERRCODE='AV001';
    END IF;
    SELECT t1.task_key,t1.scope_signature,t1.queue_state,t1.decision_payload,
        encode(public.digest((t1.decision_payload-'review')::text,'sha256'),'hex') AS digest
    INTO t FROM site.seo_hitl_tasks t1
    WHERE t1.task_key=v_key AND t1.task_type='truth_candidate_review'
      AND t1.tenant_id=p_tenant AND t1.scope_signature=p_context
    FOR UPDATE;
    IF NOT FOUND OR t.decision_payload->>'context_key' IS DISTINCT FROM p_context
       OR t.decision_payload->>'candidate_id' IS DISTINCT FROM p_candidate
       OR t.decision_payload->>'source_snapshot_hash' IS DISTINCT FROM p_source_hash
       OR t.queue_state NOT IN ('open','in_review','reopened') THEN
        RAISE EXCEPTION 'exact Truth review task no longer actionable' USING ERRCODE='AV001';
    END IF;
    RETURN QUERY SELECT t.task_key,p_context,p_candidate,p_source_hash,t.digest,
        t.queue_state,v_created=1;
END;
$$;

COMMIT;
