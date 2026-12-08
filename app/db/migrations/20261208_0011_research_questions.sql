-- Independent research notes. No task assignment or required review.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE kb.research_question_revisions_v1 (
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    question_key TEXT NOT NULL,
    revision BIGINT NOT NULL CHECK(revision>0),
    commit_doc JSONB NOT NULL CHECK(jsonb_typeof(commit_doc)='object'),
    recorded_by TEXT NOT NULL CHECK(octet_length(recorded_by) BETWEEN 1 AND 256),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(context_key,question_key,revision),
    UNIQUE(run_id,instance),
    CHECK(octet_length(commit_doc::text)<=32768)
);
ALTER TABLE kb.research_question_revisions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON kb.research_question_revisions_v1 FROM PUBLIC;
CREATE TRIGGER research_question_immutable BEFORE UPDATE OR DELETE
    ON kb.research_question_revisions_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();
CREATE TRIGGER research_question_no_truncate BEFORE TRUNCATE
    ON kb.research_question_revisions_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();

CREATE FUNCTION pipeline.research_question_record_v1(r kb.research_question_revisions_v1,v_tenant TEXT)
RETURNS JSONB LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('commit',r.commit_doc,
        'recorded_by',CASE WHEN EXISTS(
            SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
            WHERE b.run_id=r.run_id AND b.tenant_id=v_tenant AND b.context_key=r.context_key
              AND b.policy_principal_id=r.recorded_by) THEN r.recorded_by END,
        'recorded_at_utc_seconds',floor(extract(epoch FROM r.recorded_at))::bigint,
        'dispatch_key',r.dispatch_key)
$$;
REVOKE ALL ON FUNCTION pipeline.research_question_record_v1(kb.research_question_revisions_v1,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.commit_research_question_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_state TEXT;v_expected BIGINT;v_revision BIGINT;
    v_sha TEXT;v_principal TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_row kb.research_question_revisions_v1%ROWTYPE;
    v_previous kb.research_question_revisions_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Research question input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'question_key';v_state:=v_req->>'state';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_state,'') NOT IN ('open','resolved')
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['question','reason']) AS keys(key)
            WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'string'
               OR octet_length(v_req->>key) NOT BETWEEN 1 AND 4096
               OR btrim(v_req->>key)<>v_req->>key OR v_req->>key ~ '[[:cntrl:]]')
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['expected_revision','revision']) AS keys(key)
            WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
               OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Research question scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_req->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Research question revision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_req->>'revision')::bigint;
    IF v_revision<>v_expected+1 OR (v_revision=1 AND v_state<>'open')
    THEN RAISE EXCEPTION 'Research question revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.research_question.commit',
        'postgres_store','postgres.knowledge.research_question.commit','knowledge.research_question_commit');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant AND context_key=v_context;
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Research question principal missing' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('research-question|'||v_context,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_row FROM kb.research_question_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.dispatch_key IS DISTINCT FROM p_dispatch OR v_row.input_sha256 IS DISTINCT FROM v_sha
           OR v_row.commit_doc IS DISTINCT FROM v_req OR v_row.recorded_by IS DISTINCT FROM v_principal
        THEN RAISE EXCEPTION 'Research question receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT * INTO v_previous FROM kb.research_question_revisions_v1
            WHERE context_key=v_context AND question_key=v_key ORDER BY revision DESC LIMIT 1;
        IF coalesce(v_previous.revision,0)<>v_expected
           OR (v_previous.revision IS NOT NULL AND v_previous.commit_doc->>'question' IS DISTINCT FROM v_req->>'question')
        THEN RAISE EXCEPTION 'Research question revision or identity changed' USING ERRCODE='AV005'; END IF;
        IF v_state='open' THEN
            SELECT q.* INTO v_row FROM kb.research_question_revisions_v1 q
                WHERE q.context_key=v_context AND q.question_key<>v_key
                  AND q.commit_doc->>'state'='open' AND q.commit_doc->>'question'=v_req->>'question'
                  AND NOT EXISTS(SELECT 1 FROM kb.research_question_revisions_v1 newer
                      WHERE newer.context_key=q.context_key AND newer.question_key=q.question_key
                        AND newer.revision>q.revision)
                ORDER BY q.question_key COLLATE "C" LIMIT 1;
            IF FOUND THEN
                RETURN jsonb_build_object('kind','duplicate','existing',pipeline.research_question_record_v1(v_row,v_tenant));
            END IF;
        END IF;
        INSERT INTO kb.research_question_revisions_v1
            (context_key,question_key,revision,commit_doc,recorded_by,run_id,instance,dispatch_key,input_sha256)
            VALUES(v_context,v_key,v_revision,v_req,v_principal,p_run,p_instance,p_dispatch,v_sha)
            RETURNING * INTO v_row;
    END IF;
    RETURN jsonb_build_object('kind','recorded','record',pipeline.research_question_record_v1(v_row,v_tenant));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_research_question_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.query_research_questions_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_view TEXT;v_limit INT;
    v_after_key TEXT;v_after_revision BIGINT;v_result JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
    THEN RAISE EXCEPTION 'Research query input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'question_key';v_view:=v_req->>'view';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR (v_key IS NOT NULL AND v_key COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR coalesce(v_view,'') NOT IN ('history','current_open')
       OR jsonb_typeof(v_req->'limit') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'limit','') !~ '^[0-9]+$'
    THEN RAISE EXCEPTION 'Research query scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'limit')::numeric NOT BETWEEN 1 AND 16
    THEN RAISE EXCEPTION 'Research query limit denied' USING ERRCODE='AV001'; END IF;
    v_limit:=(v_req->>'limit')::int;
    IF v_req->'after' IS NOT NULL AND v_req->'after'<>'null'::jsonb THEN
        v_after_key:=v_req#>>'{after,question_key}';
        IF coalesce(v_after_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
           OR (v_key IS NOT NULL AND v_key<>v_after_key)
           OR jsonb_typeof(v_req#>'{after,revision}') IS DISTINCT FROM 'number'
           OR coalesce(v_req#>>'{after,revision}','') !~ '^[0-9]+$'
           OR (v_req#>>'{after,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Research query cursor denied' USING ERRCODE='AV001'; END IF;
        v_after_revision:=(v_req#>>'{after,revision}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.research_questions.query',
        'postgres_store','postgres.knowledge.research_questions.query','knowledge.research_question_query');
    SELECT coalesce(jsonb_agg(q.doc ORDER BY q.question_key COLLATE "C",q.revision),'[]'::jsonb)
        INTO v_result FROM (
            SELECT r.question_key,r.revision,pipeline.research_question_record_v1(r,v_tenant) AS doc
            FROM kb.research_question_revisions_v1 r
            WHERE r.context_key=v_context AND (v_key IS NULL OR r.question_key=v_key)
              AND (v_after_key IS NULL OR
                  (v_view='current_open' AND r.question_key COLLATE "C">v_after_key COLLATE "C")
                  OR (v_view='history' AND (r.question_key COLLATE "C",r.revision)>
                      (v_after_key COLLATE "C",v_after_revision)))
              AND (v_view='history' OR (r.commit_doc->>'state'='open'
                  AND NOT EXISTS(SELECT 1 FROM kb.research_question_revisions_v1 newer
                      WHERE newer.context_key=r.context_key AND newer.question_key=r.question_key
                        AND newer.revision>r.revision)))
            ORDER BY r.question_key COLLATE "C",r.revision LIMIT v_limit+1
        ) q;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.query_research_questions_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
