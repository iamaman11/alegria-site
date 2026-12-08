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

-- Private shared material resolution for supplementary citations.
CREATE FUNCTION pipeline.resolve_expert_evidence_v1(v_context TEXT,v_tenant TEXT,v_doc JSONB)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(pipeline.resolve_knowledge_source_section_v1(
        v_context,v_tenant,v_doc->'scope',item.doc#>'{evidence,source}') ORDER BY item.ordinality),'[]'::jsonb)
    FROM jsonb_array_elements(coalesce(v_doc->'additional_evidence','[]'::jsonb))
        WITH ORDINALITY AS item(doc,ordinality)
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_expert_evidence_v1(TEXT,TEXT,JSONB) FROM PUBLIC;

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
       OR jsonb_typeof(v_req->'additional_evidence') IS DISTINCT FROM 'array'
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','expected_decision_revision','decision_revision']) AS keys(key)
           WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
              OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Expert decision scope or identity denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(v_req->'additional_evidence')>4
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_req->'additional_evidence') AS item(doc)
          WHERE jsonb_typeof(item.doc->'evidence') IS DISTINCT FROM 'object'
             OR coalesce(item.doc->>'relation','') NOT IN ('supports','contradicts','context')
             OR jsonb_typeof(item.doc#>'{evidence,quote}') IS DISTINCT FROM 'string')
       OR (SELECT coalesce(sum(octet_length(item.doc#>>'{evidence,quote}')),0)
           FROM jsonb_array_elements(v_req->'additional_evidence') AS item(doc))>4096
    THEN RAISE EXCEPTION 'Expert evidence denied' USING ERRCODE='AV001'; END IF;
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
    RETURN jsonb_build_object('record',jsonb_build_object('decision',v_row.decision_doc,'recorded_by',v_row.recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM v_row.recorded_at))::bigint,'dispatch_key',v_row.dispatch_key),
        'materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,v_row.decision_doc));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_candidate_expert_decision_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;
-- History includes superseded candidate revisions; unresolved means only
-- the latest decision on the latest candidate, never an old open question.
CREATE FUNCTION pipeline.query_candidate_expert_decisions_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim TEXT;v_view TEXT;v_limit INT;
    v_after_claim TEXT;v_after_candidate BIGINT;v_after_decision BIGINT;v_result JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
    THEN RAISE EXCEPTION 'Expert decision query input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim:=v_req->>'claim_key';v_view:=v_req->>'view';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR (v_claim IS NOT NULL AND v_claim COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR coalesce(v_view,'') NOT IN ('history','current_unresolved')
       OR jsonb_typeof(v_req->'limit') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'limit','') !~ '^[0-9]+$'
    THEN RAISE EXCEPTION 'Expert decision query scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'limit')::numeric NOT BETWEEN 1 AND 16
    THEN RAISE EXCEPTION 'Expert decision query limit denied' USING ERRCODE='AV001'; END IF;
    v_limit:=(v_req->>'limit')::int;
    IF v_req->'after' IS NOT NULL AND v_req->'after'<>'null'::jsonb THEN
        v_after_claim:=v_req#>>'{after,claim_key}';
        IF coalesce(v_after_claim,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
           OR (v_claim IS NOT NULL AND v_after_claim<>v_claim)
           OR EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','decision_revision']) AS keys(key)
               WHERE jsonb_typeof(v_req->'after'->key) IS DISTINCT FROM 'number'
                  OR coalesce(v_req->'after'->>key,'') !~ '^[0-9]+$')
        THEN RAISE EXCEPTION 'Expert decision query cursor denied' USING ERRCODE='AV001'; END IF;
        IF (v_req#>>'{after,candidate_revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
           OR (v_req#>>'{after,decision_revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Expert decision query cursor revision denied' USING ERRCODE='AV001'; END IF;
        v_after_candidate:=(v_req#>>'{after,candidate_revision}')::bigint;
        v_after_decision:=(v_req#>>'{after,decision_revision}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.expert_decisions.query',
        'postgres_store','postgres.knowledge.expert_decisions.query','knowledge.expert_decision_query');
    SELECT coalesce(jsonb_agg(q.doc ORDER BY q.claim_key COLLATE "C",q.candidate_revision,q.decision_revision),'[]'::jsonb)
        INTO v_result
        FROM (
            SELECT d.claim_key,d.candidate_revision,d.decision_revision,
                jsonb_build_object('decision',d.decision_doc,
                    'recorded_by',CASE WHEN b.tenant_id=v_tenant AND b.context_key=v_context
                                       AND b.policy_principal_id=d.recorded_by THEN d.recorded_by END,
                    'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,
                    'dispatch_key',d.dispatch_key) AS doc
            FROM kb.candidate_expert_decisions_v1 d
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=d.run_id
            WHERE d.context_key=v_context AND (v_claim IS NULL OR d.claim_key=v_claim)
              AND (v_after_claim IS NULL OR
                  (d.claim_key COLLATE "C",d.candidate_revision,d.decision_revision)>
                  (v_after_claim COLLATE "C",v_after_candidate,v_after_decision))
              AND (v_view='history' OR (
                  d.decision_doc->>'conclusion' IN ('clarify','needs_research')
                  AND NOT EXISTS(SELECT 1 FROM kb.knowledge_candidate_revisions_v1 c
                      WHERE c.context_key=d.context_key AND c.claim_key=d.claim_key AND c.revision>d.candidate_revision)
                  AND NOT EXISTS(SELECT 1 FROM kb.candidate_expert_decisions_v1 newer
                      WHERE newer.context_key=d.context_key AND newer.claim_key=d.claim_key
                        AND newer.candidate_revision=d.candidate_revision AND newer.decision_revision>d.decision_revision)))
            ORDER BY d.claim_key COLLATE "C",d.candidate_revision,d.decision_revision
            LIMIT v_limit+1
        ) q;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.query_candidate_expert_decisions_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
