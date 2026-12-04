-- Canonical queue vote transaction. Both the existing application adapter
-- and the restricted native owner use this same invoker implementation.
-- A principal_id here is audit data, NOT authorization. The native caller
-- must derive it from a separately authenticated, sealed reviewer approval.
-- This migration grants no direct DML or SECURITY DEFINER capability.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION site.record_truth_review_vote_v1(
    p_task TEXT,p_actor_role TEXT,p_principal TEXT,p_tenant TEXT,
    p_context TEXT,p_candidate TEXT,p_source_hash TEXT,p_claim_digest TEXT,
    p_decision TEXT,p_reason TEXT)
RETURNS TABLE(task_key TEXT,context_key TEXT,candidate_id TEXT,source_snapshot_hash TEXT,
    claim_digest TEXT,queue_state TEXT,recording TEXT)
LANGUAGE plpgsql SECURITY INVOKER SET search_path=pg_catalog AS $$
DECLARE t RECORD;c RECORD;
    v_context TEXT;v_candidate TEXT;v_snapshot TEXT;v_digest TEXT;v_next TEXT;
    v_previous JSONB;v_review JSONB;v_event JSONB;v_quote TEXT;v_bytes BYTEA;
    v_ws CONSTANT TEXT := U&'\0009\000A\000B\000C\000D\0020\0085\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000';
BEGIN
    IF p_task IS NULL OR btrim(p_task,v_ws)=''
       OR p_actor_role IS NULL OR btrim(p_actor_role,v_ws)=''
       OR p_actor_role<>btrim(p_actor_role,v_ws) OR p_actor_role='seo_system'
       OR p_reason IS NULL OR btrim(p_reason,v_ws)='' OR p_reason<>btrim(p_reason,v_ws)
       OR p_decision IS NULL OR p_decision NOT IN ('approve','reject','request_changes')
       OR num_nonnulls(p_context,p_candidate,p_source_hash,p_claim_digest) NOT IN (0,4)
       OR (p_claim_digest IS NOT NULL AND p_claim_digest !~ '^[0-9a-f]{64}$')
       OR (p_principal IS NULL) IS DISTINCT FROM (p_tenant IS NULL)
       OR (p_principal IS NOT NULL AND (
           p_actor_role<>'truth_reviewer' OR p_context IS NULL
           OR octet_length(p_principal) NOT BETWEEN 1 AND 128
           OR p_principal<>btrim(p_principal,v_ws) OR p_principal ~ '[[:cntrl:]]'
           OR octet_length(p_tenant) NOT BETWEEN 1 AND 128
           OR octet_length(p_reason) NOT BETWEEN 1 AND 4096
           OR replace(p_reason,E'\n','') ~ '[[:cntrl:]]'
       )) THEN
        RAISE EXCEPTION 'invalid Truth review vote' USING ERRCODE='AV001';
    END IF;
    -- The same context-before-row lock order as exact review creation.
    SELECT t1.scope_signature INTO v_context FROM site.seo_hitl_tasks t1
    WHERE t1.task_key=p_task AND t1.task_type='truth_candidate_review'
      AND (p_tenant IS NULL OR t1.tenant_id=p_tenant);
    IF NOT FOUND OR (p_context IS NOT NULL AND v_context<>p_context) THEN
        RAISE EXCEPTION 'Truth review task not found in exact context' USING ERRCODE='AV001';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('truth-context|'||v_context,0));
    SELECT t1.* INTO t FROM site.seo_hitl_tasks t1
    WHERE t1.task_key=p_task AND t1.task_type='truth_candidate_review'
      AND (p_tenant IS NULL OR t1.tenant_id=p_tenant)
    FOR UPDATE;
    IF NOT FOUND OR t.scope_signature IS DISTINCT FROM v_context
       OR t.decision_payload->>'context_key' IS DISTINCT FROM v_context THEN
        RAISE EXCEPTION 'Truth review context changed' USING ERRCODE='AV001';
    END IF;
    v_candidate:=t.decision_payload->>'candidate_id';
    v_snapshot:=t.decision_payload->>'source_snapshot_hash';
    v_digest:=encode(public.digest((t.decision_payload-'review')::text,'sha256'),'hex');
    IF v_candidate IS NULL OR v_snapshot IS NULL
       OR (p_context IS NOT NULL AND (
           v_candidate IS DISTINCT FROM p_candidate
           OR v_snapshot IS DISTINCT FROM p_source_hash
           OR v_digest IS DISTINCT FROM p_claim_digest)) THEN
        RAISE EXCEPTION 'Truth review claim changed; reload exact task' USING ERRCODE='AV001';
    END IF;
    SELECT c1.*,s.content_md,s.content_hash,s.tenant_id AS section_tenant,p.tenant_id AS page_tenant
    INTO c FROM extracted.rule_candidates c1
    JOIN raw.sections s ON s.id=c1.raw_section_id
    JOIN raw.pages p ON p.id=s.page_id
    WHERE c1.rule_candidate_id=v_candidate AND c1.context_key=v_context
    FOR SHARE OF c1,s,p;
    IF NOT FOUND OR c.epistemic_status IS DISTINCT FROM 'needs_hitl'
       OR c.source_snapshot_hash IS DISTINCT FROM v_snapshot
       OR c.content_hash IS DISTINCT FROM v_snapshot
       OR (p_tenant IS NOT NULL AND (
           c.tenant_id IS DISTINCT FROM p_tenant
           OR c.section_tenant IS DISTINCT FROM p_tenant
           OR c.page_tenant IS DISTINCT FROM p_tenant
           OR c.evidence_section_id IS DISTINCT FROM c.raw_section_id))
       OR t.decision_payload->>'source_url' IS DISTINCT FROM c.source_key
       OR t.decision_payload->>'role' IS DISTINCT FROM c.role
       OR t.decision_payload->>'concept' IS DISTINCT FROM c.concept_canonical_key
       OR t.decision_payload->'params' IS DISTINCT FROM c.params
       OR t.decision_payload->'scope' IS DISTINCT FROM c.scope
       OR t.decision_payload->'span_start' IS DISTINCT FROM to_jsonb(c.span_start)
       OR t.decision_payload->'span_end' IS DISTINCT FROM to_jsonb(c.span_end)
       OR t.decision_payload->>'evidence_quote' IS DISTINCT FROM c.evidence_quote
       OR t.decision_payload->>'llm_provider' IS DISTINCT FROM c.llm_provider
       OR t.decision_payload->>'llm_model' IS DISTINCT FROM c.llm_model
       OR t.decision_payload->>'prompt_version' IS DISTINCT FROM c.prompt_version
       OR (p_tenant IS NOT NULL AND
           t.decision_payload->'raw_section_id' IS DISTINCT FROM to_jsonb(c.raw_section_id))
       OR c.span_start IS NULL OR c.span_end IS NULL
       OR c.span_start<0 OR c.span_end<=c.span_start OR c.content_md IS NULL
       OR c.evidence_quote IS NULL OR btrim(c.evidence_quote,v_ws)='' THEN
        RAISE EXCEPTION 'reviewed candidate or original source changed' USING ERRCODE='AV001';
    END IF;
    v_bytes:=convert_to(c.content_md,'UTF8');
    IF c.span_end>octet_length(v_bytes) THEN
        RAISE EXCEPTION 'Truth review evidence span exceeds source' USING ERRCODE='AV001';
    END IF;
    BEGIN
        v_quote:=convert_from(substring(v_bytes FROM c.span_start+1 FOR c.span_end-c.span_start),'UTF8');
    EXCEPTION WHEN character_not_in_repertoire THEN
        RAISE EXCEPTION 'Truth review span bisects UTF8 scalar' USING ERRCODE='AV001';
    END;
    IF btrim(v_quote,v_ws) IS DISTINCT FROM c.evidence_quote THEN
        RAISE EXCEPTION 'Truth review evidence quote changed' USING ERRCODE='AV001';
    END IF;
    v_previous:=t.decision_payload->'review';
    -- A legacy role-only retry cannot claim an authenticated reviewer's vote.
    IF v_previous->>'actor_role'=p_actor_role
       AND (v_previous->>'principal_id') IS NOT DISTINCT FROM p_principal
       AND v_previous->>'decision'=p_decision
       AND v_previous->>'reason'=p_reason THEN
        RETURN QUERY SELECT p_task,v_context,v_candidate,v_snapshot,v_digest,
            t.queue_state,'already_recorded'::text;
        RETURN;
    END IF;
    IF t.queue_state NOT IN ('open','in_review','reopened')
       OR v_previous->>'decision' IN ('approve','reject') THEN
        RAISE EXCEPTION 'Truth review already decided; do not overwrite audit' USING ERRCODE='AV001';
    END IF;
    v_next:=CASE p_decision WHEN 'request_changes' THEN 'reopened' ELSE 'in_review' END;
    v_review:=jsonb_build_object('actor_role',p_actor_role,'decision',p_decision,
        'reason',p_reason,'recheck_required',true,'auto_verification',false);
    v_event:=jsonb_build_object('event','truth_review_decided','actor_role',p_actor_role,
        'decision',p_decision,'reason',p_reason,'recheck_required',true,'at',now());
    IF p_principal IS NOT NULL THEN
        v_review:=v_review||jsonb_build_object('principal_id',p_principal);
        v_event:=v_event||jsonb_build_object('principal_id',p_principal);
    END IF;
    UPDATE site.seo_hitl_tasks t1 SET queue_state=v_next,current_owner_role=p_actor_role,
        decision_payload=jsonb_set(t1.decision_payload,'{review}',v_review,true),
        audit_log_payload=t1.audit_log_payload||jsonb_build_array(v_event),updated_at=now()
    WHERE t1.task_key=p_task AND t1.task_type='truth_candidate_review'
      AND (p_tenant IS NULL OR t1.tenant_id=p_tenant);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Truth review write lost its task' USING ERRCODE='AV001';
    END IF;
    RETURN QUERY SELECT p_task,v_context,v_candidate,v_snapshot,v_digest,v_next,'recorded'::text;
END;
$$;

COMMIT;
