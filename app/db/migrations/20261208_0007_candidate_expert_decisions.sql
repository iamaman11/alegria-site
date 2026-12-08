-- Expert decisions are durable evidence of judgment, not verified facts.
-- No review task, assignee, vote or new authorization workflow.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE kb.candidate_expert_decisions_v1 (
    context_key TEXT NOT NULL,
    claim_key TEXT NOT NULL,
    candidate_revision BIGINT NOT NULL,
    decision_revision BIGINT NOT NULL CHECK(decision_revision>0),
    decision_doc JSONB NOT NULL CHECK(jsonb_typeof(decision_doc)='object'),
    recorded_by TEXT NOT NULL CHECK(octet_length(recorded_by) BETWEEN 1 AND 256),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(context_key,claim_key,candidate_revision,decision_revision),
    UNIQUE(run_id,instance),
    FOREIGN KEY(context_key,claim_key,candidate_revision)
        REFERENCES kb.knowledge_candidate_revisions_v1(context_key,claim_key,revision),
    CHECK(octet_length(decision_doc::text)<=32768)
);
ALTER TABLE kb.candidate_expert_decisions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON kb.candidate_expert_decisions_v1 FROM PUBLIC;
CREATE TRIGGER candidate_expert_decision_immutable BEFORE UPDATE OR DELETE
    ON kb.candidate_expert_decisions_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();
CREATE TRIGGER candidate_expert_decision_no_truncate BEFORE TRUNCATE
    ON kb.candidate_expert_decisions_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();

CREATE FUNCTION pipeline.record_candidate_expert_decision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim TEXT;v_candidate BIGINT;v_expected BIGINT;
    v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_principal TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_row kb.candidate_expert_decisions_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Expert decision input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim:=v_req->>'claim_key';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_req->>'conclusion','') NOT IN ('confirm','reject','clarify','needs_research')
       OR jsonb_typeof(v_req->'reason') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'reason') NOT BETWEEN 1 AND 4096
       OR btrim(v_req->>'reason')<>v_req->>'reason'
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','expected_decision_revision','decision_revision']) AS keys(key)
           WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
              OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Expert decision scope or identity denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'candidate_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_req->>'decision_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_req->>'expected_decision_revision')::numeric>=9223372036854775807
    THEN RAISE EXCEPTION 'Expert decision revision denied' USING ERRCODE='AV001'; END IF;
    v_candidate:=(v_req->>'candidate_revision')::bigint;
    v_expected:=(v_req->>'expected_decision_revision')::bigint;
    v_revision:=(v_req->>'decision_revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Expert decision revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.expert_decision.record',
        'postgres_store','postgres.knowledge.expert_decision.record','knowledge.candidate_expert_decision');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant AND context_key=v_context;
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Expert principal missing' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-candidate|'||v_context||'|'||v_claim,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_row FROM kb.candidate_expert_decisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.dispatch_key IS DISTINCT FROM p_dispatch OR v_row.input_sha256 IS DISTINCT FROM v_sha
           OR v_row.decision_doc IS DISTINCT FROM v_req OR v_row.recorded_by IS DISTINCT FROM v_principal
        THEN RAISE EXCEPTION 'Expert decision receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.knowledge_candidate_revisions_v1
            WHERE context_key=v_context AND claim_key=v_claim;
        IF v_current<>v_candidate THEN RAISE EXCEPTION 'Candidate missing or changed; reconsider' USING ERRCODE='AV005'; END IF;
        IF NOT EXISTS(SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1
            WHERE context_key=v_context AND claim_key=v_claim AND revision=v_candidate)
        THEN RAISE EXCEPTION 'Candidate receipt missing' USING ERRCODE='AV003'; END IF;
        SELECT coalesce(max(decision_revision),0) INTO v_current FROM kb.candidate_expert_decisions_v1
            WHERE context_key=v_context AND claim_key=v_claim AND candidate_revision=v_candidate;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Expert decision changed' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.candidate_expert_decisions_v1
            (context_key,claim_key,candidate_revision,decision_revision,decision_doc,recorded_by,
             run_id,instance,dispatch_key,input_sha256)
            VALUES(v_context,v_claim,v_candidate,v_revision,v_req,v_principal,p_run,p_instance,p_dispatch,v_sha)
            RETURNING * INTO v_row;
    END IF;
    RETURN jsonb_build_object('decision',v_row.decision_doc,'recorded_by',v_row.recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM v_row.recorded_at))::bigint,'dispatch_key',v_row.dispatch_key);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_candidate_expert_decision_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;
COMMIT;
