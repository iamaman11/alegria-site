-- A revision number belongs to one (topic, claim, edition) history.
-- Preserve original receipts and pin existing links before allowing collisions.
BEGIN;
SET LOCAL lock_timeout='5s';
LOCK TABLE kb.knowledge_candidate_revisions_v1, pipeline.knowledge_candidate_receipts_v1,
    kb.candidate_expert_decisions_v1, kb.verified_knowledge_revisions_v1,
    pipeline.knowledge_editions_v2 IN ACCESS EXCLUSIVE MODE;

ALTER TABLE pipeline.knowledge_candidate_receipts_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE pipeline.knowledge_candidate_receipts_v1 DISABLE TRIGGER knowledge_candidate_receipt_immutable;
UPDATE pipeline.knowledge_candidate_receipts_v1 p SET edition_key=r.edition
FROM pipeline.knowledge_editions_v2 r
WHERE p.run_id=r.run_id AND p.instance=r.instance AND p.context_key=r.context_key AND r.edition<>'{}';
ALTER TABLE pipeline.knowledge_candidate_receipts_v1 ENABLE TRIGGER knowledge_candidate_receipt_immutable;

ALTER TABLE kb.knowledge_candidate_revisions_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE kb.knowledge_candidate_revisions_v1 DISABLE TRIGGER knowledge_candidate_immutable;
UPDATE kb.knowledge_candidate_revisions_v1 p SET edition_key=r.edition_key
FROM pipeline.knowledge_candidate_receipts_v1 r
WHERE p.context_key=r.context_key AND p.claim_key=r.claim_key AND p.revision=r.revision AND r.edition_key<>'{}';
ALTER TABLE kb.knowledge_candidate_revisions_v1 ENABLE TRIGGER knowledge_candidate_immutable;

ALTER TABLE kb.candidate_expert_decisions_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE kb.candidate_expert_decisions_v1 DISABLE TRIGGER candidate_expert_decision_immutable;
UPDATE kb.candidate_expert_decisions_v1 p SET edition_key=r.edition_key
FROM kb.knowledge_candidate_revisions_v1 r
WHERE p.context_key=r.context_key AND p.claim_key=r.claim_key AND p.candidate_revision=r.revision AND r.edition_key<>'{}';
ALTER TABLE kb.candidate_expert_decisions_v1 ENABLE TRIGGER candidate_expert_decision_immutable;

ALTER TABLE kb.verified_knowledge_revisions_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE kb.verified_knowledge_revisions_v1 DISABLE TRIGGER verified_knowledge_immutable;
UPDATE kb.verified_knowledge_revisions_v1 p SET edition_key=r.edition
FROM pipeline.knowledge_editions_v2 r
WHERE p.run_id=r.run_id AND p.instance=r.instance AND p.context_key=r.context_key AND r.edition<>'{}';
-- Before lineage checks were introduced an old fact could point to a
-- candidate in a different edition. Never silently retarget that link.
ALTER TABLE kb.verified_knowledge_revisions_v1 ADD COLUMN candidate_edition_key JSONB NOT NULL DEFAULT '{}';
UPDATE kb.verified_knowledge_revisions_v1 p SET candidate_edition_key=r.edition_key
FROM kb.candidate_expert_decisions_v1 r
WHERE p.context_key=r.context_key AND p.claim_key=r.claim_key AND p.candidate_revision=r.candidate_revision
  AND p.decision_revision=r.decision_revision AND r.edition_key<>'{}';
ALTER TABLE kb.verified_knowledge_revisions_v1 ADD CONSTRAINT verified_candidate_edition_matches
    CHECK (candidate_revision IS NULL OR candidate_edition_key=edition_key) NOT VALID;
ALTER TABLE kb.verified_knowledge_revisions_v1 ENABLE TRIGGER verified_knowledge_immutable;

ALTER TABLE pipeline.knowledge_editions_v2 ADD COLUMN subject_edition_key JSONB;
ALTER TABLE pipeline.knowledge_editions_v2 DISABLE TRIGGER immutable_edition;
UPDATE pipeline.knowledge_editions_v2 e SET subject_edition_key=c.edition_key
FROM kb.knowledge_candidate_revisions_v1 c
WHERE e.subject->>'kind'='candidate' AND c.context_key=e.context_key
  AND c.claim_key=e.subject->>'claim_key' AND c.revision=(e.subject->>'revision')::bigint;
ALTER TABLE pipeline.knowledge_editions_v2 ENABLE TRIGGER immutable_edition;

ALTER TABLE kb.verified_knowledge_revisions_v1 DROP CONSTRAINT verified_knowledge_revisions__context_key_claim_key_candid_fkey;
ALTER TABLE kb.candidate_expert_decisions_v1 DROP CONSTRAINT candidate_expert_decisions_v1_context_key_claim_key_candid_fkey;
ALTER TABLE pipeline.knowledge_candidate_receipts_v1 DROP CONSTRAINT knowledge_candidate_receipts__context_key_claim_key_revisi_fkey,
    DROP CONSTRAINT knowledge_candidate_receipts__context_key_claim_key_revisio_key;
ALTER TABLE kb.knowledge_candidate_revisions_v1 DROP CONSTRAINT knowledge_candidate_revisions_v1_pkey,
    ADD PRIMARY KEY(context_key,claim_key,edition_key,revision);
ALTER TABLE pipeline.knowledge_candidate_receipts_v1
    ADD UNIQUE(context_key,claim_key,edition_key,revision),
    ADD FOREIGN KEY(context_key,claim_key,edition_key,revision) REFERENCES kb.knowledge_candidate_revisions_v1;
ALTER TABLE kb.candidate_expert_decisions_v1 DROP CONSTRAINT candidate_expert_decisions_v1_pkey,
    ADD PRIMARY KEY(context_key,claim_key,edition_key,candidate_revision,decision_revision),
    ADD FOREIGN KEY(context_key,claim_key,edition_key,candidate_revision) REFERENCES kb.knowledge_candidate_revisions_v1;
ALTER TABLE kb.verified_knowledge_revisions_v1 DROP CONSTRAINT verified_knowledge_revisions_v1_pkey,
    ADD PRIMARY KEY(context_key,claim_key,edition_key,revision),
    ADD FOREIGN KEY(context_key,claim_key,candidate_edition_key,candidate_revision,decision_revision)
        REFERENCES kb.candidate_expert_decisions_v1;

CREATE OR REPLACE FUNCTION pipeline.check_knowledge_lineage_v2(ctx TEXT,tenant TEXT,op TEXT,req JSONB,ed JSONB)
RETURNS VOID LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE
    prev BIGINT;
    obj JSONB; src JSONB; k TEXT; rev BIGINT; dict_rev BIGINT; candidate_rev BIGINT;
BEGIN
    IF op='evidence.source_policy.commit' AND req#>>'{policy,source,kind}'='authored'
       AND EXISTS(SELECT FROM kb.authored_source_snapshots_v1 a
           WHERE a.context_key=ctx AND a.source_key=req#>>'{policy,source,key}')
       AND NOT EXISTS(
           SELECT FROM pipeline.authored_source_receipts_v1 a
           LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
           WHERE a.context_key=ctx AND a.source_key=req#>>'{policy,source,key}'
             AND e.edition IS NOT DISTINCT FROM ed)
    THEN RAISE EXCEPTION 'Source policy edition mismatch' USING ERRCODE='AV005'; END IF;
    IF op NOT IN ('knowledge.schema.commit','knowledge.entities.commit',
                  'knowledge.candidate.commit','knowledge.verified.commit') THEN RETURN; END IF;
    prev:=(req->>'expected_revision')::bigint;
    IF op='knowledge.schema.commit' THEN
        k:=req#>>'{schema,schema_key}';rev:=prev;
    ELSIF op IN ('knowledge.entities.commit','knowledge.candidate.commit') THEN
        obj:=CASE WHEN op='knowledge.entities.commit' THEN req->'dictionary' ELSE req->'claim' END;
        k:=obj->>'schema_key';rev:=(obj->>'schema_revision')::bigint;
        dict_rev:=CASE WHEN op='knowledge.entities.commit' THEN prev ELSE (req->>'dictionary_revision')::bigint END;
        IF dict_rev>0 AND NOT EXISTS(
                SELECT FROM pipeline.knowledge_entity_dictionary_receipts_v1 r
                WHERE r.context_key=ctx AND r.schema_key=k AND r.revision=dict_rev
                  AND r.edition_key=coalesce(ed,'{}'::jsonb))
              AND (ed IS NOT NULL OR EXISTS(
                SELECT FROM pipeline.knowledge_entity_dictionary_receipts_v1 r
                WHERE r.context_key=ctx AND r.schema_key=k AND r.revision=dict_rev))
            THEN RAISE EXCEPTION 'Dictionary edition mismatch' USING ERRCODE='AV005'; END IF;
        IF op='knowledge.candidate.commit' THEN src:=obj#>'{evidence,source}'; END IF;
    ELSIF op='knowledge.verified.commit' THEN
        IF prev>0 AND NOT EXISTS(
            SELECT FROM kb.verified_knowledge_revisions_v1 v
            WHERE v.context_key=ctx AND v.claim_key=req->>'claim_key'
              AND v.revision=prev AND v.edition_key=coalesce(ed,'{}'::jsonb))
        THEN RAISE EXCEPTION 'Verified edition mismatch' USING ERRCODE='AV005'; END IF;
    END IF;
    IF k IS NOT NULL AND rev>0 AND NOT EXISTS(
            SELECT FROM pipeline.knowledge_schema_commit_receipts_v1 r
            WHERE r.context_key=ctx AND r.schema_key=k AND r.revision=rev
              AND r.edition_key=coalesce(ed,'{}'::jsonb))
          AND (ed IS NOT NULL OR EXISTS(
            SELECT FROM pipeline.knowledge_schema_commit_receipts_v1 r
            WHERE r.context_key=ctx AND r.schema_key=k AND r.revision=rev))
        THEN RAISE EXCEPTION 'Schema edition mismatch' USING ERRCODE='AV005'; END IF;
    candidate_rev:=CASE WHEN op='knowledge.candidate.commit' THEN prev
                        WHEN op='knowledge.verified.commit' THEN (req#>>'{change,candidate_revision}')::bigint END;
    IF candidate_rev>0 AND NOT EXISTS(
            SELECT FROM pipeline.knowledge_candidate_receipts_v1 r
        WHERE r.context_key=ctx AND r.claim_key=coalesce(req#>>'{claim,claim_key}',req->>'claim_key')
          AND r.revision=candidate_rev AND r.edition_key=coalesce(ed,'{}'::jsonb))
    THEN RAISE EXCEPTION 'Candidate edition mismatch' USING ERRCODE='AV005'; END IF;
    IF src->>'source_key' LIKE 'authored:%' AND EXISTS(
        SELECT FROM kb.authored_source_snapshots_v1 a WHERE a.context_key=ctx
          AND a.source_key=substring(src->>'source_key' FROM 10) AND a.snapshot_key=src->>'snapshot_ref')
       AND NOT EXISTS(
        SELECT FROM pipeline.authored_observations_v2(ctx,tenant,
            substring(src->>'source_key' FROM 10),src->>'snapshot_ref') a
        WHERE a.edition IS NOT DISTINCT FROM ed)
    THEN RAISE EXCEPTION 'Authored evidence edition mismatch' USING ERRCODE='AV005'; END IF;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.require_knowledge_edition_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_context TEXT,p_operation TEXT,p_owner TEXT,p_effect TEXT,p_schema TEXT)
RETURNS VOID LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE d JSONB:=convert_from(p_input,'UTF8')::jsonb;
    e JSONB:=pipeline.knowledge_edition_v2(p_input);s JSONB:=d->'subject'; op TEXT:=p_operation;
    subject_key JSONB;v_material JSONB;v_origin TEXT; v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF NOT (d ? 'request') THEN
        PERFORM pipeline.require_site_architect_single_external_v1(
            p_run,p_parent_run,p_parent,p_input,p_instance,p_context,p_operation,p_owner,p_effect,p_schema);
        PERFORM pipeline.check_knowledge_lineage_v2(p_context,v_tenant,p_operation,d,NULL);
        RETURN;
    END IF;
    IF p_operation IN ('evidence.supplied_pdf.import','evidence.supplied_office.import','evidence.authored_source.import') THEN
        v_origin:=CASE p_operation WHEN 'evidence.supplied_pdf.import' THEN 'pdf'
            WHEN 'evidence.supplied_office.import' THEN 'office' ELSE 'text' END;
        IF d#>>'{request,kind}' IS DISTINCT FROM v_origin
           OR jsonb_typeof(d#>'{request,material}') IS DISTINCT FROM 'object'
        THEN RAISE EXCEPTION 'Source mode mismatch' USING ERRCODE='AV001'; END IF;
        op:='evidence.authored_source.import';
    END IF;
    IF op NOT IN ('evidence.authored_source.import','evidence.source_policy.commit','knowledge.schema.commit',
        'knowledge.entities.commit','knowledge.candidate.commit','knowledge.expert_decision.record',
        'knowledge.research_question.commit','knowledge.verified.commit')
       OR (op='knowledge.expert_decision.record' AND e IS NULL)
       OR p_effect IS DISTINCT FROM 'postgres.'||op OR p_owner IS DISTINCT FROM 'postgres_store'
       OR (e IS NOT NULL AND (
           jsonb_typeof(e) IS DISTINCT FROM 'object' OR e='{}'::jsonb
           OR e-'market'-'language'<>'{}'::jsonb
           OR (e ? 'market' AND (jsonb_typeof(e->'market') IS DISTINCT FROM 'string'
               OR e->>'market' COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'))
           OR (e ? 'language' AND (jsonb_typeof(e->'language') IS DISTINCT FROM 'string'
               OR e->>'language' COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'))))
    THEN RAISE EXCEPTION 'Knowledge edition denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,p_context,op,p_owner,p_effect,op||'.request',2,2);
    PERFORM pipeline.check_knowledge_lineage_v2(p_context,v_tenant,op,pipeline.knowledge_request_body_v2(p_input),e);
    IF op='knowledge.research_question.commit' THEN
        IF s->>'kind'='candidate' THEN
            -- Replays retain the original binding even if an edition-local
            -- candidate has since acquired the same key as a legacy one.
            SELECT m.subject_edition_key INTO subject_key FROM pipeline.knowledge_editions_v2 m
            WHERE m.run_id=p_run AND m.instance=p_instance;
            IF NOT FOUND AND (d#>>'{request,expected_revision}')::bigint>0 THEN
                SELECT m.subject_edition_key INTO subject_key
                FROM kb.research_question_revisions_v1 q
                JOIN pipeline.knowledge_editions_v2 m USING(run_id,instance)
                WHERE q.context_key=p_context AND q.question_key=d#>>'{request,question_key}'
                  AND q.revision=(d#>>'{request,expected_revision}')::bigint
                  AND m.subject=s AND m.edition IS NOT DISTINCT FROM e;
            ELSIF NOT FOUND THEN
                SELECT r.edition_key INTO subject_key FROM pipeline.knowledge_candidate_receipts_v1 r
                LEFT JOIN pipeline.knowledge_editions_v2 m USING(run_id,instance)
                WHERE r.context_key=p_context AND r.claim_key=s->>'claim_key'
                  AND r.revision=(s->>'revision')::bigint
                  AND (r.edition_key=coalesce(e,'{}'::jsonb) OR m.run_id IS NULL)
                ORDER BY (r.edition_key=coalesce(e,'{}'::jsonb)) DESC LIMIT 1;
            END IF;
            IF subject_key IS NULL
            THEN RAISE EXCEPTION 'Review candidate edition mismatch' USING ERRCODE='AV005'; END IF;
        ELSIF s->>'kind'='fragment' THEN
            IF s#>>'{source,source_key}' LIKE 'authored:%' AND NOT EXISTS(
                SELECT FROM pipeline.authored_observations_v2(p_context,v_tenant,
                    substring(s#>>'{source,source_key}' FROM 10),s#>>'{source,snapshot_ref}') a
                WHERE a.edition IS NOT DISTINCT FROM e)
            THEN RAISE EXCEPTION 'Fragment edition mismatch' USING ERRCODE='AV005'; END IF;
            v_material:=pipeline.resolve_knowledge_source_section_v1(p_context,v_tenant,d#>'{request,scope}',s->'source');
            IF NOT (coalesce(jsonb_typeof(v_material->'captured')='object',false)
                OR (jsonb_typeof(v_material->'authored')='object' AND s#>>'{source,section_id}' ~ '^(0|[1-9][0-9]{0,5})$'
                    AND EXISTS(SELECT FROM kb.authored_source_snapshots_v1 a WHERE a.context_key=p_context
                        AND 'authored:'||a.source_key=s#>>'{source,source_key}' AND a.snapshot_key=s#>>'{source,snapshot_ref}'
                        AND (a.summary->>'section_count')::int>(s#>>'{source,section_id}')::int))) IS TRUE
            THEN RAISE EXCEPTION 'Unknown source fragment' USING ERRCODE='AV005'; END IF;
        ELSIF s->>'kind' IS DISTINCT FROM 'question_only' THEN
            RAISE EXCEPTION 'Review subject required' USING ERRCODE='AV001';
        END IF;
    END IF;
    INSERT INTO pipeline.knowledge_editions_v2 VALUES(p_run,p_instance,p_context,e,s,subject_key) ON CONFLICT DO NOTHING;
    IF NOT EXISTS(SELECT FROM pipeline.knowledge_editions_v2 m WHERE m.run_id=p_run AND m.instance=p_instance
        AND m.context_key=p_context AND m.edition IS NOT DISTINCT FROM e AND m.subject IS NOT DISTINCT FROM s)
    THEN RAISE EXCEPTION 'Edition replay conflict' USING ERRCODE='AV005'; END IF;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.commit_research_question_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_state TEXT;v_expected BIGINT;v_revision BIGINT;
    v_sha TEXT;v_principal TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    subject_key JSONB;
    v_row kb.research_question_revisions_v1%ROWTYPE;
    v_previous kb.research_question_revisions_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Research question input denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);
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
    PERFORM pipeline.require_knowledge_edition_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.research_question.commit',
        'postgres_store','postgres.knowledge.research_question.commit','knowledge.research_question_commit');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND pipeline.site_architect_policy_context_matches_v1(context_key,v_context,v_tenant);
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
        SELECT e.subject_edition_key INTO subject_key FROM pipeline.knowledge_editions_v2 e
        WHERE e.run_id=p_run AND e.instance=p_instance;
        -- A legacy candidate may also exist in the requested edition now.
        -- Closing or reopening the question must retain its original target.
        IF v_previous.revision IS NOT NULL AND subject_key IS NOT NULL THEN
            SELECT e.subject_edition_key INTO subject_key FROM pipeline.knowledge_editions_v2 e
            WHERE e.run_id=v_previous.run_id AND e.instance=v_previous.instance;
            IF subject_key IS NULL OR NOT EXISTS(
                SELECT FROM pipeline.knowledge_editions_v2 e WHERE e.run_id=p_run AND e.instance=p_instance
                  AND e.subject_edition_key=subject_key)
            THEN RAISE EXCEPTION 'Review subject edition changed' USING ERRCODE='AV005'; END IF;
        END IF;
        IF v_previous.revision IS NOT NULL AND EXISTS(
            SELECT FROM pipeline.knowledge_editions_v2 e
            WHERE e.run_id=v_previous.run_id AND e.instance=v_previous.instance
            AND (e.subject IS DISTINCT FROM convert_from(p_input,'UTF8')::jsonb->'subject'
                 OR e.edition IS DISTINCT FROM pipeline.knowledge_edition_v2(p_input)))
        THEN RAISE EXCEPTION 'Review subject changed' USING ERRCODE='AV005'; END IF;
        IF v_state='open' THEN
            SELECT q.* INTO v_row FROM kb.research_question_revisions_v1 q
                WHERE q.context_key=v_context AND q.question_key<>v_key
                  AND (SELECT e.subject FROM pipeline.knowledge_editions_v2 e
                       WHERE e.run_id=q.run_id AND e.instance=q.instance)
                      IS NOT DISTINCT FROM convert_from(p_input,'UTF8')::jsonb->'subject'
                  AND (SELECT e.edition FROM pipeline.knowledge_editions_v2 e
                       WHERE e.run_id=q.run_id AND e.instance=q.instance)
                      IS NOT DISTINCT FROM pipeline.knowledge_edition_v2(p_input)
                  AND (SELECT e.subject_edition_key FROM pipeline.knowledge_editions_v2 e
                       WHERE e.run_id=q.run_id AND e.instance=q.instance) IS NOT DISTINCT FROM subject_key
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

CREATE OR REPLACE FUNCTION pipeline.write_knowledge_candidate_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,p_write BOOLEAN)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_claim JSONB;v_context TEXT;v_claim_key TEXT;v_schema_key TEXT;
    v_expected BIGINT;v_revision BIGINT;v_schema_revision BIGINT;v_dict_revision BIGINT;v_current BIGINT;
    v_source TEXT;v_snapshot TEXT;v_section TEXT;v_sha TEXT;v_source_identity JSONB;
    v_basis JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_old pipeline.knowledge_candidate_receipts_v1%ROWTYPE;
    v_ed JSONB;
BEGIN
    v_ed:=coalesce(pipeline.knowledge_edition_v2(p_input),'{}'::jsonb);
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$' OR p_write IS NULL
    THEN RAISE EXCEPTION 'Candidate input denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);v_claim:=v_req->'claim';
    v_context:='topic|'||(v_claim#>>'{scope,site_key}')||'|'||(v_claim#>>'{scope,topic_key}');
    v_claim_key:=v_claim->>'claim_key';v_schema_key:=v_claim->>'schema_key';
    v_source_identity:=v_claim#>'{evidence,source}';
    v_source:=v_source_identity->>'source_key';v_snapshot:=v_source_identity->>'snapshot_ref';
    v_section:=v_source_identity->>'section_id';
    IF v_tenant IS NULL OR v_claim#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_schema_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(octet_length(v_source),0) NOT BETWEEN 1 AND 512
       OR coalesce(octet_length(v_snapshot),0) NOT BETWEEN 1 AND 512
       OR coalesce(octet_length(v_section),0) NOT BETWEEN 1 AND 512
       OR jsonb_typeof(v_req->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_req->'revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_req->'dictionary_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_claim->'schema_revision') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'expected_revision','') !~ '^[0-9]+$'
       OR coalesce(v_req->>'revision','') !~ '^[0-9]+$'
       OR coalesce(v_req->>'dictionary_revision','') !~ '^[0-9]+$'
       OR coalesce(v_claim->>'schema_revision','') !~ '^[0-9]+$'
       OR (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_req->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_req->>'dictionary_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_claim->>'schema_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Candidate scope or identity denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_req->>'revision')::bigint;
    v_schema_revision:=(v_claim->>'schema_revision')::bigint;v_dict_revision:=(v_req->>'dictionary_revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Candidate revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_knowledge_edition_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.candidate.commit',
        'postgres_store','postgres.knowledge.candidate.commit','knowledge.candidate_commit');
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-schema|'||v_context||'|'||v_schema_key,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-entities|'||v_context||'|'||v_schema_key,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-candidate|'||v_context||'|'||v_claim_key,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.knowledge_candidate_receipts_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
           OR v_old.context_key IS DISTINCT FROM v_context OR v_old.claim_key IS DISTINCT FROM v_claim_key
           OR v_old.revision IS DISTINCT FROM v_revision
           OR NOT EXISTS(SELECT 1 FROM kb.knowledge_candidate_revisions_v1
                WHERE context_key=v_context AND claim_key=v_claim_key AND edition_key=v_ed AND revision=v_revision AND candidate_doc=v_req)
        THEN RAISE EXCEPTION 'Candidate receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.knowledge_candidate_revisions_v1
            WHERE context_key=v_context AND claim_key=v_claim_key AND edition_key=v_ed;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Candidate revision conflict' USING ERRCODE='AV005'; END IF;
    END IF;
    v_basis:=pipeline.candidate_basis_at_edition_v2(v_context,v_tenant,v_req,
        pipeline.knowledge_edition_v2(p_input));
    IF p_write AND v_old.run_id IS NULL THEN
        IF v_basis->'schema'='null'::jsonb OR v_basis->'dictionary'='null'::jsonb
           OR (v_basis->'authored'='null'::jsonb AND v_basis->'captured'='null'::jsonb)
           OR v_basis#>'{dictionary,schema_revision}' IS DISTINCT FROM to_jsonb(v_schema_revision)
        THEN RAISE EXCEPTION 'Candidate reference missing' USING ERRCODE='AV003'; END IF;
        INSERT INTO kb.knowledge_candidate_revisions_v1
            (context_key,claim_key,revision,schema_key,schema_revision,dictionary_revision,candidate_doc,
             schema_edition_key,dictionary_edition_key,edition_key)
            VALUES(v_context,v_claim_key,v_revision,v_schema_key,v_schema_revision,v_dict_revision,v_req,v_ed,v_ed,v_ed);
        INSERT INTO pipeline.knowledge_candidate_receipts_v1
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_claim_key,v_revision,v_ed);
        v_old.run_id:=p_run;
    END IF;
    RETURN v_basis || jsonb_build_object('committed',v_old.run_id IS NOT NULL);
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.record_candidate_expert_decision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_ed JSONB;v_req JSONB;v_context TEXT;v_claim TEXT;v_candidate BIGINT;v_expected BIGINT;
    v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_principal TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_row kb.candidate_expert_decisions_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Expert decision input denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);
    v_ed:=coalesce(pipeline.knowledge_edition_v2(p_input),'{}'::jsonb);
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
    PERFORM pipeline.require_knowledge_edition_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.expert_decision.record',
        'postgres_store','postgres.knowledge.expert_decision.record','knowledge.candidate_expert_decision');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND pipeline.site_architect_policy_context_matches_v1(context_key,v_context,v_tenant);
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
            WHERE context_key=v_context AND claim_key=v_claim AND edition_key=v_ed;
        IF v_current<>v_candidate THEN RAISE EXCEPTION 'Candidate missing or changed; reconsider' USING ERRCODE='AV005'; END IF;
        IF NOT EXISTS(SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1
            WHERE context_key=v_context AND claim_key=v_claim AND edition_key=v_ed AND revision=v_candidate)
        THEN RAISE EXCEPTION 'Candidate receipt missing' USING ERRCODE='AV003'; END IF;
        SELECT coalesce(max(decision_revision),0) INTO v_current FROM kb.candidate_expert_decisions_v1
            WHERE context_key=v_context AND claim_key=v_claim AND edition_key=v_ed AND candidate_revision=v_candidate;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Expert decision changed' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.candidate_expert_decisions_v1
            (context_key,claim_key,candidate_revision,decision_revision,decision_doc,recorded_by,
             run_id,instance,dispatch_key,input_sha256,edition_key)
            VALUES(v_context,v_claim,v_candidate,v_revision,v_req,v_principal,p_run,p_instance,p_dispatch,v_sha,v_ed)
            RETURNING * INTO v_row;
    END IF;
    RETURN jsonb_build_object('record',jsonb_build_object('decision',v_row.decision_doc,'recorded_by',v_row.recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM v_row.recorded_at))::bigint,'dispatch_key',v_row.dispatch_key),
        'materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,v_row.decision_doc));
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.resolve_knowledge_admissibility_v2(
    v_context TEXT,v_tenant TEXT,v_claim TEXT,v_ed JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE STRICT SET search_path=pg_catalog AS $$
DECLARE v_result JSONB;
BEGIN
    -- All the current versions and material are read from one statement
    -- snapshot. A future verified commit must repeat the check under locks.
    WITH c AS (
        SELECT * FROM kb.knowledge_candidate_revisions_v1
        WHERE context_key=v_context AND claim_key=v_claim AND edition_key=v_ed ORDER BY revision DESC LIMIT 1
    )
    SELECT jsonb_build_object(
        'candidate',c.candidate_doc,
        'candidate_receipt_valid',CASE WHEN c.revision IS NULL THEN true ELSE
            c.edition_key=v_ed AND c.schema_edition_key=coalesce(e.edition,'{}'::jsonb)
            AND c.dictionary_edition_key=c.schema_edition_key AND EXISTS(
            SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE r.context_key=v_context AND r.claim_key=v_claim AND r.edition_key=v_ed AND r.revision=c.revision
              AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)) END,
        'basis',pipeline.candidate_basis_at_edition_v2(v_context,v_tenant,c.candidate_doc,e.edition),
        'current_schema_revision',(SELECT max(s.revision) FROM kb.knowledge_schema_revisions_v1 s
            WHERE s.context_key=v_context AND s.schema_key=c.schema_key
              AND s.edition_key=coalesce(e.edition,'{}'::jsonb)),
        'current_dictionary_revision',(SELECT max(s.revision) FROM kb.knowledge_entity_dictionary_revisions_v1 s
            WHERE s.context_key=v_context AND s.schema_key=c.schema_key
              AND s.edition_key=coalesce(e.edition,'{}'::jsonb)),
        'decision',CASE WHEN d.decision_revision IS NULL THEN NULL ELSE jsonb_build_object(
            'decision',d.decision_doc,
            'recorded_by',CASE WHEN b.tenant_id=v_tenant
                               AND pipeline.site_architect_policy_context_matches_v1(b.context_key,d.context_key,v_tenant)
                               AND b.policy_principal_id=d.recorded_by THEN d.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,'dispatch_key',d.dispatch_key) END,
        'additional_materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,d.decision_doc),
        'policy',pipeline.source_policy_at_edition_v2(v_context,
            CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                 THEN 'authored' ELSE 'captured' END,
            CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                 THEN substring(c.candidate_doc#>>'{claim,evidence,source,source_key}' FROM 10)
                 ELSE c.candidate_doc#>>'{claim,evidence,source,source_key}' END,e.edition),
        'evaluated_at_utc_seconds',floor(extract(epoch FROM transaction_timestamp()))::bigint)
        INTO v_result
        FROM (SELECT 1) anchor
        LEFT JOIN c ON true
        LEFT JOIN LATERAL (
            SELECT * FROM kb.candidate_expert_decisions_v1 d
            WHERE d.context_key=v_context AND d.claim_key=v_claim AND d.edition_key=v_ed AND d.candidate_revision=c.revision
            ORDER BY d.decision_revision DESC LIMIT 1
        ) d ON true
        LEFT JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=d.run_id
        LEFT JOIN pipeline.knowledge_candidate_receipts_v1 r
          ON r.context_key=c.context_key AND r.claim_key=c.claim_key AND r.edition_key=c.edition_key AND r.revision=c.revision
        LEFT JOIN pipeline.knowledge_editions_v2 e ON e.run_id=r.run_id AND e.instance=r.instance;
    RETURN v_result;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.resolve_knowledge_admissibility_v2(TEXT,TEXT,TEXT,JSONB) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.resolve_knowledge_admissibility_v1(
    v_context TEXT,v_tenant TEXT,v_claim TEXT)
RETURNS JSONB LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT pipeline.resolve_knowledge_admissibility_v2(v_context,v_tenant,v_claim,'{}'::jsonb)
$$;

CREATE OR REPLACE FUNCTION pipeline.resolve_verified_knowledge_read_v2(
    v_context TEXT,v_tenant TEXT,v_claim TEXT,v_kind TEXT,v_value BIGINT,v_ed JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_result JSONB;
BEGIN
    WITH selected AS (
        SELECT * FROM kb.verified_knowledge_revisions_v1 k
        WHERE k.context_key=v_context AND k.claim_key=v_claim AND k.edition_key=v_ed
          AND (v_kind='current' OR (v_kind='exact' AND k.revision=v_value)
              OR (v_kind='as_of' AND floor(extract(epoch FROM k.recorded_at))<=v_value))
        ORDER BY k.revision DESC LIMIT 1
    )
    SELECT jsonb_build_object(
        'receipt',jsonb_build_object('commit',k.commit_doc,'basis',k.basis_doc,
            'recorded_by',CASE WHEN kb_run.tenant_id=v_tenant
                               AND pipeline.site_architect_policy_context_matches_v1(kb_run.context_key,k.context_key,v_tenant)
                               AND kb_run.policy_principal_id=k.recorded_by THEN k.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM k.recorded_at))::bigint,
            'dispatch_key',k.dispatch_key),
        'latest_revision',(SELECT max(n.revision) FROM kb.verified_knowledge_revisions_v1 n
            WHERE n.context_key=v_context AND n.claim_key=v_claim AND n.edition_key=v_ed),
        'superseded_by_revision',(SELECT min(n.revision) FROM kb.verified_knowledge_revisions_v1 n
            WHERE n.context_key=v_context AND n.claim_key=v_claim AND n.edition_key=v_ed AND n.revision>k.revision),
        'candidate',c.candidate_doc,
        'candidate_receipt_valid',CASE WHEN k.candidate_revision IS NULL THEN true ELSE
            c.edition_key=v_ed AND c.schema_edition_key=coalesce(e.edition,'{}'::jsonb)
            AND c.dictionary_edition_key=c.schema_edition_key AND EXISTS(
            SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE r.context_key=v_context AND r.claim_key=v_claim AND r.edition_key=k.candidate_edition_key AND r.revision=k.candidate_revision
              AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)) END,
        'basis',pipeline.candidate_basis_at_edition_v2(v_context,v_tenant,c.candidate_doc,e.edition),
        'decision',CASE WHEN d.decision_revision IS NULL THEN NULL ELSE jsonb_build_object(
            'decision',d.decision_doc,
            'recorded_by',CASE WHEN db_run.tenant_id=v_tenant
                               AND pipeline.site_architect_policy_context_matches_v1(db_run.context_key,d.context_key,v_tenant)
                               AND db_run.policy_principal_id=d.recorded_by THEN d.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,
            'dispatch_key',d.dispatch_key) END,
        'additional_materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,d.decision_doc),
        'policy',CASE WHEN p.revision IS NULL THEN NULL ELSE jsonb_build_object(
            'policy',p.policy_doc,'recorded_by',CASE WHEN EXISTS(
                SELECT 1 FROM pipeline.source_policy_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                LEFT JOIN pipeline.knowledge_editions_v2 pe ON pe.run_id=r.run_id AND pe.instance=r.instance
                WHERE pe.edition IS NOT DISTINCT FROM e.edition AND r.context_key=p.context_key AND r.source_kind=p.source_kind
                  AND r.source_key=p.source_key AND r.revision=p.revision AND r.edition_key=p.edition_key
                  AND b.tenant_id=v_tenant
                  AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)
                  AND b.policy_principal_id=p.recorded_by) THEN p.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM p.recorded_at))::bigint) END,
        'current_admission',CASE WHEN v_kind='current' AND k.candidate_revision IS NOT NULL
            THEN pipeline.resolve_knowledge_admissibility_v2(v_context,v_tenant,v_claim,v_ed) END,
        'evaluated_date_utc',jsonb_build_object(
            'year',extract(year FROM transaction_timestamp() AT TIME ZONE 'UTC')::int,
            'month',extract(month FROM transaction_timestamp() AT TIME ZONE 'UTC')::int,
            'day',extract(day FROM transaction_timestamp() AT TIME ZONE 'UTC')::int))
        INTO v_result
        FROM selected k
        LEFT JOIN pipeline.knowledge_editions_v2 e ON e.run_id=k.run_id AND e.instance=k.instance
        JOIN pipeline.operation_dag_business_runs_v1 kb_run ON kb_run.run_id=k.run_id
        LEFT JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=k.context_key
            AND c.claim_key=k.claim_key AND c.edition_key=k.candidate_edition_key AND c.revision=k.candidate_revision
        LEFT JOIN kb.candidate_expert_decisions_v1 d ON d.context_key=k.context_key
            AND d.claim_key=k.claim_key AND d.edition_key=k.candidate_edition_key AND d.candidate_revision=k.candidate_revision
            AND d.decision_revision=k.decision_revision
        LEFT JOIN pipeline.operation_dag_business_runs_v1 db_run ON db_run.run_id=d.run_id
        LEFT JOIN kb.source_policy_revisions_v1 p ON p.context_key=k.context_key
            AND p.source_kind=k.source_kind AND p.source_key_hash=k.source_key_hash
            AND p.source_key=k.source_key AND p.revision=k.source_policy_revision
            AND p.edition_key=k.policy_edition_key AND p.edition_key=coalesce(e.edition,'{}'::jsonb);
    RETURN v_result;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.resolve_verified_knowledge_read_v2(TEXT,TEXT,TEXT,TEXT,BIGINT,JSONB) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.resolve_verified_knowledge_read_v1(
    v_context TEXT,v_tenant TEXT,v_claim TEXT,v_kind TEXT,v_value BIGINT)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT pipeline.resolve_verified_knowledge_read_v2(v_context,v_tenant,v_claim,v_kind,v_value,'{}'::jsonb)
$$;

CREATE OR REPLACE FUNCTION pipeline.write_verified_knowledge_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,p_write BOOLEAN)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim TEXT;v_kind TEXT;v_expected BIGINT;v_revision BIGINT;
    v_candidate BIGINT;v_decision BIGINT;v_policy BIGINT;v_source_kind TEXT;v_source_key TEXT;
    v_schema TEXT;v_basis JSONB;v_admission JSONB;v_competitors JSONB:='[]'::jsonb;
    v_current_candidate JSONB;v_previous_candidate JSONB;v_sha TEXT;v_principal TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_previous kb.verified_knowledge_revisions_v1%ROWTYPE;
    v_row kb.verified_knowledge_revisions_v1%ROWTYPE;
    v_ed JSONB;
BEGIN
    v_ed:=coalesce(pipeline.knowledge_edition_v2(p_input),'{}'::jsonb);
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$' OR p_write IS NULL
    THEN RAISE EXCEPTION 'Verified knowledge input denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim:=v_req->>'claim_key';v_kind:=v_req#>>'{change,kind}';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_kind,'') NOT IN ('confirm','revoke')
       OR jsonb_typeof(v_req->'reason') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'reason') NOT BETWEEN 1 AND 4096
       OR btrim(v_req->>'reason')<>v_req->>'reason'
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['expected_revision','revision']) AS keys(key)
           WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
              OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Verified knowledge scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_req->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Verified knowledge revision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_req->>'revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Verified knowledge revision invalid' USING ERRCODE='AV005'; END IF;
    IF v_kind='confirm' THEN
        IF EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','decision_revision','source_policy_revision']) AS keys(key)
            WHERE jsonb_typeof(v_req->'change'->key) IS DISTINCT FROM 'number'
               OR coalesce(v_req->'change'->>key,'') !~ '^[0-9]+$')
        THEN RAISE EXCEPTION 'Verified knowledge basis denied' USING ERRCODE='AV001'; END IF;
        IF EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','decision_revision','source_policy_revision']) AS keys(key)
            WHERE (v_req->'change'->>key)::numeric NOT BETWEEN 1 AND 9223372036854775807)
        THEN RAISE EXCEPTION 'Verified knowledge basis revision denied' USING ERRCODE='AV001'; END IF;
        v_candidate:=(v_req#>>'{change,candidate_revision}')::bigint;
        v_decision:=(v_req#>>'{change,decision_revision}')::bigint;
        v_policy:=(v_req#>>'{change,source_policy_revision}')::bigint;
    END IF;
    PERFORM pipeline.require_knowledge_edition_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.verified.commit',
        'postgres_store','postgres.knowledge.verified.commit','knowledge.verified_commit');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND pipeline.site_architect_policy_context_matches_v1(context_key,v_context,v_tenant);
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Knowledge principal missing' USING ERRCODE='AV001'; END IF;
    -- Serialize only verified writes in this topic. Existing schema, entity,
    -- candidate and policy locks fence concurrent changes to the chosen basis.
    PERFORM pg_advisory_xact_lock(hashtextextended('verified-knowledge|'||v_context,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_row FROM kb.verified_knowledge_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.dispatch_key IS DISTINCT FROM p_dispatch OR v_row.input_sha256 IS DISTINCT FROM v_sha
           OR v_row.commit_doc IS DISTINCT FROM v_req OR v_row.recorded_by IS DISTINCT FROM v_principal
        THEN RAISE EXCEPTION 'Verified knowledge receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT * INTO v_previous FROM kb.verified_knowledge_revisions_v1
            WHERE context_key=v_context AND claim_key=v_claim AND edition_key=v_ed ORDER BY revision DESC LIMIT 1;
        IF coalesce(v_previous.revision,0)<>v_expected
        THEN RAISE EXCEPTION 'Verified knowledge revision conflict' USING ERRCODE='AV005'; END IF;
        IF v_kind='revoke' THEN
            IF v_previous.candidate_revision IS NULL
            THEN RAISE EXCEPTION 'No confirmed knowledge to revoke' USING ERRCODE='AV005'; END IF;
        ELSE
            SELECT schema_key INTO v_schema FROM kb.knowledge_candidate_revisions_v1
                WHERE context_key=v_context AND claim_key=v_claim AND edition_key=v_ed ORDER BY revision DESC LIMIT 1;
            IF v_schema IS NOT NULL THEN
                PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-schema|'||v_context||'|'||v_schema,0));
                PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-entities|'||v_context||'|'||v_schema,0));
            END IF;
            PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-candidate|'||v_context||'|'||v_claim,0));
            SELECT candidate_doc INTO v_current_candidate FROM kb.knowledge_candidate_revisions_v1
                WHERE context_key=v_context AND claim_key=v_claim AND edition_key=v_ed ORDER BY revision DESC LIMIT 1;
            IF convert_from(p_input,'UTF8')::jsonb ? 'request' AND (
                pipeline.knowledge_source_changed_for_edition_v2(v_context,v_tenant,
                    v_current_candidate#>'{claim,evidence,source}',pipeline.knowledge_edition_v2(p_input)))
            THEN RAISE EXCEPTION 'Source or edition changed' USING ERRCODE='AV005'; END IF;
            IF v_current_candidate#>>'{claim,schema_key}' IS DISTINCT FROM v_schema
            THEN RAISE EXCEPTION 'Candidate schema changed' USING ERRCODE='AV005'; END IF;
            v_source_key:=v_current_candidate#>>'{claim,evidence,source,source_key}';
            IF v_source_key LIKE 'authored:%' THEN
                v_source_kind:='authored';v_source_key:=substring(v_source_key FROM 10);
            ELSE v_source_kind:='captured'; END IF;
            IF v_source_key IS NOT NULL THEN
                PERFORM pg_advisory_xact_lock(hashtextextended('source-policy|'||v_context||'|'||v_source_kind||'|'||
                    encode(public.digest(v_source_key,'sha256'),'hex'),0));
            END IF;
            PERFORM pipeline.check_knowledge_lineage_v2(v_context,v_tenant,'knowledge.candidate.commit',
                v_current_candidate,pipeline.knowledge_edition_v2(p_input));
            v_admission:=pipeline.resolve_knowledge_admissibility_v2(v_context,v_tenant,v_claim,v_ed);
            IF v_previous.candidate_revision IS NOT NULL AND v_current_candidate IS NOT NULL THEN
                SELECT candidate_doc INTO v_previous_candidate FROM kb.knowledge_candidate_revisions_v1
                    WHERE context_key=v_context AND claim_key=v_claim AND edition_key=v_ed AND revision=v_previous.candidate_revision;
                IF v_previous_candidate#>'{claim,subject}' IS DISTINCT FROM v_current_candidate#>'{claim,subject}'
                   OR v_previous_candidate#>'{claim,predicate_key}' IS DISTINCT FROM v_current_candidate#>'{claim,predicate_key}'
                THEN RAISE EXCEPTION 'Replacement changes knowledge identity' USING ERRCODE='AV005'; END IF;
            END IF;
            -- Only latest non-revoked facts, with the same semantic identity.
            -- More than 64 competitors holds the write; never truncate to PASS.
            SELECT coalesce(jsonb_agg(jsonb_build_object(
                    'edition',nullif(q.edition_key,'{}'::jsonb),'candidate',q.candidate_doc,
                    'schema_matches',q.schema_matches)
                    ORDER BY q.claim_key COLLATE "C",q.edition_key),'[]'::jsonb)
                INTO v_competitors FROM (
                    SELECT k.claim_key,k.edition_key,c.candidate_doc,
                        coalesce(k.edition_key=k.candidate_edition_key
                            AND s.schema_doc=v_admission#>'{basis,schema}',false) AS schema_matches
                    FROM kb.verified_knowledge_revisions_v1 k
                    JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=k.context_key
                        AND c.claim_key=k.claim_key AND c.edition_key=k.candidate_edition_key AND c.revision=k.candidate_revision
                    LEFT JOIN kb.knowledge_schema_revisions_v1 s ON s.context_key=c.context_key
                        AND s.schema_key=c.schema_key AND s.edition_key=c.schema_edition_key
                        AND s.revision=c.schema_revision
                    -- Only the same persisted identity is a replacement.
                    -- Edition metadata does not override semantic applicability.
                    WHERE k.context_key=v_context AND (k.claim_key,k.edition_key) IS DISTINCT FROM (v_claim,v_ed)
                      AND c.candidate_doc#>'{claim,subject}'=v_current_candidate#>'{claim,subject}'
                      AND c.candidate_doc#>'{claim,predicate_key}'=v_current_candidate#>'{claim,predicate_key}'
                      AND NOT EXISTS(SELECT 1 FROM kb.verified_knowledge_revisions_v1 newer
                          WHERE newer.context_key=k.context_key AND newer.claim_key=k.claim_key
                            AND newer.edition_key=k.edition_key AND newer.revision>k.revision)
                    ORDER BY k.claim_key COLLATE "C",k.edition_key LIMIT 65
                ) q;
            IF p_write THEN
                -- SQL fences the exact current refs; the typed owner evaluates
                -- quote/structure, freshness and competing claims in this transaction.
                IF v_admission#>'{candidate,revision}' IS DISTINCT FROM to_jsonb(v_candidate)
                   OR v_admission#>'{decision,decision,decision_revision}' IS DISTINCT FROM to_jsonb(v_decision)
                   OR v_admission#>>'{decision,decision,conclusion}' IS DISTINCT FROM 'confirm'
                   OR v_admission#>'{policy,policy,revision}' IS DISTINCT FROM to_jsonb(v_policy)
                   OR v_admission#>>'{policy,policy,status}' IS DISTINCT FROM 'enabled'
                   OR coalesce((v_admission#>>'{policy,policy,authority,trust_level}')::int,0)<=0
                   OR coalesce((v_admission#>>'{basis,observed_at_utc_seconds}')::bigint,0)<=0
                   OR (v_admission#>>'{basis,observed_at_utc_seconds}')::bigint >
                       (v_admission->>'evaluated_at_utc_seconds')::bigint
                   OR (v_admission->>'evaluated_at_utc_seconds')::bigint -
                       (v_admission#>>'{basis,observed_at_utc_seconds}')::bigint >=
                       (v_admission#>>'{policy,policy,freshness_ttl_days}')::bigint*86400
                   OR v_admission->'candidate_receipt_valid' IS DISTINCT FROM 'true'::jsonb
                   OR v_admission#>'{candidate,claim,schema_revision}' IS DISTINCT FROM v_admission->'current_schema_revision'
                   OR v_admission#>'{candidate,dictionary_revision}' IS DISTINCT FROM v_admission->'current_dictionary_revision'
                   OR jsonb_array_length(v_competitors)>64
                THEN RAISE EXCEPTION 'Verified knowledge basis changed' USING ERRCODE='AV005'; END IF;
                v_basis:=jsonb_build_object('schema_key',v_schema,
                    'schema_revision',v_admission->'current_schema_revision',
                    'dictionary_revision',v_admission->'current_dictionary_revision',
                    'source',jsonb_build_object('kind',v_source_kind,'key',v_source_key),
                    'source_policy_revision',v_policy);
            END IF;
        END IF;
        IF p_write THEN
            INSERT INTO kb.verified_knowledge_revisions_v1
                (context_key,claim_key,revision,commit_doc,basis_doc,candidate_revision,decision_revision,
                 source_kind,source_key,source_policy_revision,recorded_by,run_id,instance,dispatch_key,input_sha256,
                 policy_edition_key,edition_key,candidate_edition_key)
                VALUES(v_context,v_claim,v_revision,v_req,v_basis,v_candidate,v_decision,
                    v_source_kind,v_source_key,v_policy,v_principal,p_run,p_instance,p_dispatch,v_sha,v_ed,v_ed,v_ed)
                RETURNING * INTO v_row;
        END IF;
    END IF;
    RETURN jsonb_build_object('receipt',CASE WHEN v_row.run_id IS NULL THEN NULL ELSE
        jsonb_build_object('commit',v_row.commit_doc,'basis',v_row.basis_doc,
            'recorded_by',v_row.recorded_by,'recorded_at_utc_seconds',floor(extract(epoch FROM v_row.recorded_at))::bigint,
            'dispatch_key',v_row.dispatch_key) END,
        'admission',v_admission,'edition',nullif(v_ed,'{}'::jsonb),'competitors',v_competitors);
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.freeze_knowledge_rows_v2(
    sid UUID,ctx TEXT,tenant TEXT,p_operation TEXT,req JSONB,sel JSONB)
RETURNS VOID LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE items JSONB; sc JSONB:=req#>'{window,scope}';
BEGIN
    IF p_operation='evidence.sources.read' THEN
        -- Bound the base catalog before materializing policy and edition
        -- joins. Never report a truncated catalog as a complete window.
        items:=pipeline.source_catalog_rows_v1(ctx,tenant,req->>'source_key',req->>'snapshot_ref',
            NULL,NULL,10001,'{}'::jsonb);
        IF jsonb_array_length(items)>10000
        THEN RAISE EXCEPTION 'Source catalog exceeds window limit; narrow selection' USING ERRCODE='AV004'; END IF;
        INSERT INTO pipeline.knowledge_window_items_v2
        SELECT sid,row_number() OVER(ORDER BY x.ord,e.edition NULLS FIRST)-1,
            jsonb_build_object('edition',e.edition,'source',
                CASE WHEN e.observation_count IS NULL THEN x.item
                ELSE jsonb_set(x.item,'{summary,observed_at_utc_seconds}',to_jsonb(e.first_observed))
                    ||jsonb_build_object('latest_observed_at_utc_seconds',e.latest_observed,
                        'observation_count',e.observation_count,'recorded_at_utc_seconds',e.first_recorded)
                END || jsonb_build_object('policy',pipeline.source_policy_at_edition_v2(
                    ctx,x.item->>'kind',CASE WHEN x.item->>'kind'='authored'
                        THEN x.item#>>'{summary,source_key}' ELSE x.item->>'source_key' END,e.edition)))
        FROM jsonb_array_elements(items) WITH ORDINALITY AS x(item,ord)
        LEFT JOIN LATERAL pipeline.authored_observations_v2(ctx,tenant,
            x.item#>>'{summary,source_key}',x.item#>>'{summary,snapshot_key}') e
            ON x.item->>'kind'='authored'
        WHERE sel#>'{window,edition}' IS NULL OR e.edition=sel#>'{window,edition}'
        ORDER BY x.ord,e.edition NULLS FIRST LIMIT 10001;
    ELSIF p_operation='knowledge.research_questions.query' THEN
        INSERT INTO pipeline.knowledge_window_items_v2
        SELECT sid,row_number() OVER(ORDER BY q.question_key COLLATE "C",q.revision)-1,
            jsonb_build_object('question',pipeline.research_question_record_v1(q,tenant),
            'edition',e.edition,'subject',e.subject,'decision',d.decision_doc,
            'superseded',EXISTS(SELECT FROM kb.knowledge_candidate_revisions_v1 c
                WHERE c.context_key=ctx AND c.claim_key=e.subject->>'claim_key'
                AND c.edition_key=e.subject_edition_key
                  AND c.revision>(e.subject->>'revision')::bigint))
        FROM kb.research_question_revisions_v1 q
        LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
        LEFT JOIN LATERAL (SELECT de.decision_doc FROM kb.candidate_expert_decisions_v1 de
            WHERE de.context_key=ctx AND de.claim_key=e.subject->>'claim_key'
                AND de.edition_key=e.subject_edition_key
                AND de.candidate_revision=(e.subject->>'revision')::bigint
            ORDER BY de.decision_revision DESC LIMIT 1) d ON true
        WHERE q.context_key=ctx AND q.commit_doc->'scope'=sc
            AND (sel#>'{window,edition}' IS NULL OR e.edition=sel#>'{window,edition}')
            AND (req->>'question_key' IS NULL OR q.question_key=req->>'question_key')
            AND ((req->>'include_history')::boolean OR NOT EXISTS(
                SELECT FROM kb.research_question_revisions_v1 later WHERE later.context_key=ctx
                    AND later.question_key=q.question_key AND later.revision>q.revision))
            AND (NOT (req->>'open_only')::boolean OR q.commit_doc->>'state'='open')
        ORDER BY q.question_key COLLATE "C",q.revision LIMIT 10001;
    ELSE
        INSERT INTO pipeline.knowledge_window_items_v2
        WITH versions AS (
            SELECT v.*,max(v.revision) OVER(PARTITION BY v.claim_key,v.edition_key) AS latest
            FROM kb.verified_knowledge_revisions_v1 v
            WHERE v.context_key=ctx AND v.commit_doc->'scope'=sc
              AND (req->>'claim_key' IS NULL OR v.claim_key=req->>'claim_key')
              AND (req->>'as_of_utc_seconds' IS NULL OR
                floor(extract(epoch FROM v.recorded_at))<=(req->>'as_of_utc_seconds')::bigint)
        )
        SELECT sid,row_number() OVER(ORDER BY k.claim_key COLLATE "C",k.edition_key,k.revision)-1,
            jsonb_build_object('edition',e.edition,
            'receipt',jsonb_build_object('commit',k.commit_doc,'basis',k.basis_doc,
                'recorded_by',k.recorded_by,'recorded_at_utc_seconds',floor(extract(epoch FROM k.recorded_at))::bigint,
                'dispatch_key',k.dispatch_key),
            'candidate',c.candidate_doc,'decision',d.decision_doc,
            'source_changed',coalesce(pipeline.knowledge_source_changed_for_edition_v2(ctx,tenant,
                c.candidate_doc#>'{claim,evidence,source}',e.edition),false),
            -- Pre-upgrade references can name a different edition.
            -- Equal local numbers must never make that policy current.
            'policy_changed',k.source_policy_revision IS NOT NULL AND (
                k.candidate_edition_key<>k.edition_key OR k.policy_edition_key<>coalesce(e.edition,'{}'::jsonb)
                OR (pipeline.source_policy_at_edition_v2(ctx,k.source_kind,k.source_key,e.edition)
                    #>>'{policy,revision}')::bigint IS DISTINCT FROM k.source_policy_revision))
        FROM versions k LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
        LEFT JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=ctx AND c.claim_key=k.claim_key
            AND c.edition_key=k.candidate_edition_key
            AND c.revision=k.candidate_revision
        LEFT JOIN kb.candidate_expert_decisions_v1 d ON d.context_key=ctx AND d.claim_key=k.claim_key
            AND d.edition_key=k.candidate_edition_key
            AND d.candidate_revision=k.candidate_revision AND d.decision_revision=k.decision_revision
        WHERE ((req->>'include_history')::boolean OR k.latest=k.revision)
          AND (sel#>'{window,edition}' IS NULL OR e.edition=sel#>'{window,edition}')
          AND (sel->'subject' IS NULL OR c.candidate_doc#>'{claim,subject}'=req->'subject')
          AND (req->>'predicate_key' IS NULL OR c.candidate_doc#>>'{claim,predicate_key}'=req->>'predicate_key')
        ORDER BY k.claim_key COLLATE "C",k.edition_key,k.revision LIMIT 10001;
    END IF;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.read_knowledge_candidate_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim_key TEXT;v_kind TEXT;v_revision BIGINT;
    v_result JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Candidate read input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim_key:=v_req->>'claim_key';v_kind:=v_req#>>'{version,kind}';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
                     WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_kind,'') NOT IN ('current','exact')
    THEN RAISE EXCEPTION 'Candidate read scope or identity denied' USING ERRCODE='AV001'; END IF;
    IF v_kind='exact' THEN
        IF jsonb_typeof(v_req#>'{version,revision}') IS DISTINCT FROM 'number'
           OR coalesce(v_req#>>'{version,revision}','') !~ '^[0-9]+$'
           OR (v_req#>>'{version,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Candidate read revision denied' USING ERRCODE='AV001'; END IF;
        v_revision:=(v_req#>>'{version,revision}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.candidate.read',
        'postgres_store','postgres.knowledge.candidate.read','knowledge.candidate_read');
    SELECT jsonb_build_object('candidate',c.candidate_doc,
        'recorded_at_utc_seconds',floor(extract(epoch FROM c.recorded_at))::bigint,
        'dispatch_key',CASE WHEN b.tenant_id=v_tenant
            AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant) THEN r.dispatch_key END)
        INTO v_result
        FROM kb.knowledge_candidate_revisions_v1 c
        LEFT JOIN pipeline.knowledge_candidate_receipts_v1 r
          USING(context_key,claim_key,edition_key,revision)
        LEFT JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
        WHERE c.context_key=v_context AND c.claim_key=v_claim_key AND c.edition_key='{}'
          AND (v_revision IS NULL OR c.revision=v_revision)
        ORDER BY c.revision DESC LIMIT 1;
    IF v_result IS NOT NULL AND v_result->>'dispatch_key' IS NULL
    THEN RAISE EXCEPTION 'Candidate receipt missing or foreign' USING ERRCODE='AV003'; END IF;
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.search_verified_knowledge_v1(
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
        WHERE k.context_key=v_context AND k.edition_key='{}' AND (v_after IS NULL OR k.claim_key COLLATE "C">v_after COLLATE "C")
          AND (v_kind='current' OR floor(extract(epoch FROM k.recorded_at))<=v_value)
        ORDER BY k.claim_key,k.revision DESC
    ), hits AS (
        SELECT k.claim_key FROM selected k
        JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=v_context
            AND c.claim_key=k.claim_key AND c.edition_key='{}' AND c.revision=k.candidate_revision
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

CREATE OR REPLACE FUNCTION pipeline.query_candidate_expert_decisions_v1(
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
                    'recorded_by',CASE WHEN b.tenant_id=v_tenant
                                       AND pipeline.site_architect_policy_context_matches_v1(b.context_key,d.context_key,v_tenant)
                                       AND b.policy_principal_id=d.recorded_by THEN d.recorded_by END,
                    'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,
                    'dispatch_key',d.dispatch_key) AS doc
            FROM kb.candidate_expert_decisions_v1 d
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=d.run_id
            WHERE d.context_key=v_context AND d.edition_key='{}' AND (v_claim IS NULL OR d.claim_key=v_claim)
              AND (v_after_claim IS NULL OR
                  (d.claim_key COLLATE "C",d.candidate_revision,d.decision_revision)>
                  (v_after_claim COLLATE "C",v_after_candidate,v_after_decision))
              AND (v_view='history' OR (
                  d.decision_doc->>'conclusion' IN ('clarify','needs_research')
                  AND NOT EXISTS(SELECT 1 FROM kb.knowledge_candidate_revisions_v1 c
                      WHERE c.context_key=d.context_key AND c.claim_key=d.claim_key AND c.edition_key=d.edition_key AND c.revision>d.candidate_revision)
                  AND NOT EXISTS(SELECT 1 FROM kb.candidate_expert_decisions_v1 newer
                      WHERE newer.context_key=d.context_key AND newer.claim_key=d.claim_key AND newer.edition_key=d.edition_key
                        AND newer.candidate_revision=d.candidate_revision AND newer.decision_revision>d.decision_revision)))
            ORDER BY d.claim_key COLLATE "C",d.candidate_revision,d.decision_revision
            LIMIT v_limit+1
        ) q;
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.editorial_topic_support_rows_v1(p_tenant TEXT,p_context TEXT)
RETURNS JSONB LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_support JSONB;
BEGIN
    IF coalesce(p_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
            WHERE o.context_key=p_context AND o.tenant_id=p_tenant)
    THEN RAISE EXCEPTION 'Editorial topic scope denied' USING ERRCODE='AV001'; END IF;
    WITH current_records AS MATERIALIZED (
        SELECT k.claim_key,k.revision,k.dispatch_key,k.source_key,k.candidate_revision,
            k.decision_revision,k.source_policy_revision,
            pipeline.resolve_verified_knowledge_read_v2(
                p_context,p_tenant,k.claim_key,'current',NULL::bigint,k.edition_key) AS state
        FROM kb.verified_knowledge_revisions_v1 k
        JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=k.run_id
        WHERE k.context_key=p_context AND b.tenant_id=p_tenant
          AND pipeline.site_architect_policy_context_matches_v1(b.context_key,k.context_key,p_tenant)
          AND b.policy_principal_id=k.recorded_by
          AND k.candidate_revision IS NOT NULL AND k.source_kind='captured'
          AND k.source_key LIKE 'https://%' AND octet_length(k.source_key)<=2048
          AND NOT EXISTS(SELECT 1 FROM kb.verified_knowledge_revisions_v1 newer
              WHERE newer.context_key=k.context_key AND newer.claim_key=k.claim_key AND newer.edition_key=k.edition_key
                AND newer.revision>k.revision)
    ), candidates AS (
        SELECT q.*,q.state#>'{candidate,claim}' AS claim,
            q.state->'current_admission' AS admission
        FROM current_records q
    ), eligible AS (
        SELECT c.dispatch_key,c.claim->>'predicate_key' AS role_type,
            c.claim#>>'{evidence,quote}' AS fragment_text,c.source_key,
            encode(public.digest(jsonb_build_object(
                'receipt',c.state->'receipt','candidate',c.state->'candidate',
                'decision',c.state->'decision','policy',c.state->'policy',
                'source',c.claim#>'{evidence,source}',
                'observed_at_utc_seconds',c.state#>'{basis,observed_at_utc_seconds}'
            )::text,'sha256'),'hex') AS provenance_hash
        FROM candidates c
        WHERE c.state#>>'{receipt,dispatch_key}'=c.dispatch_key
          AND c.state#>'{receipt,commit,revision}'=to_jsonb(c.revision)
          AND c.state->'latest_revision'=to_jsonb(c.revision)
          AND c.state#>>'{receipt,recorded_by}' IS NOT NULL
          AND c.state->'candidate_receipt_valid'='true'::jsonb
          AND c.admission->'candidate_receipt_valid'='true'::jsonb
          AND c.state->'candidate'=c.admission->'candidate'
          AND c.state->'decision'=c.admission->'decision'
          AND c.state->'policy'=c.admission->'policy'
          AND c.state->'basis'=c.admission->'basis'
          AND c.state#>'{candidate,revision}'=to_jsonb(c.candidate_revision)
          AND c.state#>'{decision,decision,decision_revision}'=to_jsonb(c.decision_revision)
          AND c.state#>>'{decision,decision,conclusion}'='confirm'
          AND c.state#>>'{decision,recorded_by}' IS NOT NULL
          AND c.state#>'{policy,policy,revision}'=to_jsonb(c.source_policy_revision)
          AND c.state#>>'{policy,recorded_by}' IS NOT NULL
          AND c.state#>>'{policy,policy,status}'='enabled'
          AND (c.state#>>'{policy,policy,authority,trust_level}')::int>0
          AND c.claim->'schema_revision'=c.admission->'current_schema_revision'
          AND c.state#>'{candidate,dictionary_revision}'=c.admission->'current_dictionary_revision'
          AND c.state#>>'{basis,captured_hash}'=c.claim#>>'{evidence,section_content_hash}'
          AND c.state#>'{basis,captured,source}'=c.claim#>'{evidence,source}'
          AND c.claim#>>'{evidence,source,source_key}'=c.source_key
          AND c.claim#>>'{scope,tenant_id}'=p_tenant
          AND 'topic|'||(c.claim#>>'{scope,site_key}')||'|'||(c.claim#>>'{scope,topic_key}')=p_context
          AND c.claim#>>'{applicability,kind}'='global'
          AND CASE c.claim#>>'{validity,kind}'
              WHEN 'timeless' THEN true
              WHEN 'interval' THEN
                  (transaction_timestamp() AT TIME ZONE 'UTC')::date >= make_date(
                      (c.claim#>>'{validity,interval,start,year}')::int,
                      (c.claim#>>'{validity,interval,start,month}')::int,
                      (c.claim#>>'{validity,interval,start,day}')::int)
                  AND (transaction_timestamp() AT TIME ZONE 'UTC')::date < make_date(
                      (c.claim#>>'{validity,interval,end_exclusive,year}')::int,
                      (c.claim#>>'{validity,interval,end_exclusive,month}')::int,
                      (c.claim#>>'{validity,interval,end_exclusive,day}')::int)
              ELSE false END
          AND (c.state#>>'{basis,observed_at_utc_seconds}')::bigint>0
          AND (c.state#>>'{basis,observed_at_utc_seconds}')::bigint <=
              (c.admission->>'evaluated_at_utc_seconds')::bigint
          AND (c.admission->>'evaluated_at_utc_seconds')::bigint -
              (c.state#>>'{basis,observed_at_utc_seconds}')::bigint <
              (c.state#>>'{policy,policy,freshness_ttl_days}')::bigint*86400
          AND octet_length(c.claim#>>'{evidence,quote}') BETWEEN 1 AND 65536
          AND btrim(c.claim#>>'{evidence,quote}')<>''
          AND substring(convert_to(c.state#>>'{basis,captured,text}','UTF8')
              FROM (c.claim#>>'{evidence,byte_start}')::int+1
              FOR greatest(0,(c.claim#>>'{evidence,byte_end}')::int-
                  (c.claim#>>'{evidence,byte_start}')::int)) =
              convert_to(c.claim#>>'{evidence,quote}','UTF8')
        ORDER BY c.dispatch_key COLLATE "C" LIMIT 257
    )
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'support',jsonb_build_object('support_ref','verified-knowledge-v1:'||dispatch_key,
            'fragment_text',fragment_text,'role_type',role_type,'freshness_class','fresh','source_url',source_key),
        'provenance_hash',provenance_hash) ORDER BY dispatch_key COLLATE "C"),'[]'::jsonb)
        INTO v_support FROM eligible;
    IF jsonb_array_length(v_support)>256 THEN
        RAISE EXCEPTION 'Editorial topic evidence set exceeds typed bound' USING ERRCODE='AV001';
    END IF;
    RETURN v_support;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.prepare_knowledge_graph_history_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    v_context:=pipeline.admit_graph_source_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'graph.knowledge_history.prepare');
    RETURN QUERY
        SELECT pipeline.resolve_verified_knowledge_read_v2(
            v_context,v_tenant,k.claim_key,'exact',k.revision,k.edition_key)
            ||jsonb_build_object('policy_edition',nullif(k.edition_key,'{}'::jsonb))
        FROM kb.verified_knowledge_revisions_v1 k
        WHERE k.context_key=v_context
        ORDER BY k.claim_key COLLATE "C",k.edition_key,k.revision;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.prepare_topic_graph_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    v_context:=pipeline.admit_graph_source_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'graph.topic.prepare');
    RETURN QUERY
        SELECT q.doc FROM (
            SELECT 0 AS kind,k.claim_key AS item_key,k.revision AS revision,
                jsonb_build_object('kind','knowledge','value',
                    pipeline.resolve_verified_knowledge_read_v2(
                        v_context,v_tenant,k.claim_key,'exact',k.revision,k.edition_key)
                        ||jsonb_build_object('policy_edition',nullif(k.edition_key,'{}'::jsonb))) AS doc
            FROM kb.verified_knowledge_revisions_v1 k WHERE k.context_key=v_context
            UNION ALL
            SELECT 1,p.value->>'key',0::bigint,
                jsonb_build_object('kind','page','value',p.value)
            FROM pipeline.read_topic_graph_pages_v1(v_context,v_tenant) p(value)
        ) q ORDER BY q.kind,q.item_key COLLATE "C",q.doc#>'{value,policy_edition}',q.revision;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.prepare_site_graph_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    v_context:=pipeline.admit_graph_source_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'graph.site.prepare');
    RETURN QUERY
        WITH topics AS MATERIALIZED (
            SELECT o.context_key,split_part(o.context_key,'|',3) AS topic_key
            FROM pipeline.tenant_context_ownership o
            WHERE o.tenant_id=v_tenant AND split_part(o.context_key,'|',1)='topic'
                AND split_part(o.context_key,'|',2)=split_part(v_context,'|',2)
                AND o.context_key COLLATE "C" ~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
        ), rows AS (
            SELECT t.topic_key,0 AS kind,''::text AS item_key,0::bigint AS revision,NULL::jsonb AS doc
            FROM topics t
            UNION ALL
            SELECT t.topic_key,1,k.claim_key,k.revision,
                jsonb_build_object('kind','knowledge','value',
                    pipeline.resolve_verified_knowledge_read_v2(
                        t.context_key,v_tenant,k.claim_key,'exact',k.revision,k.edition_key)
                        ||jsonb_build_object('policy_edition',nullif(k.edition_key,'{}'::jsonb)))
            FROM topics t JOIN kb.verified_knowledge_revisions_v1 k USING(context_key)
            UNION ALL
            SELECT t.topic_key,2,p.value->>'key',0::bigint,
                jsonb_build_object('kind','page','value',p.value)
            FROM pipeline.read_topic_graph_pages_v1(v_context,v_tenant) p(value)
            JOIN site.page_nodes n ON n.page_node_key=p.value->>'key'
            JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
            JOIN topics t ON t.context_key=s.context_key
        )
        SELECT jsonb_build_object('topic_key',q.topic_key,'row',q.doc)
        FROM rows q ORDER BY q.topic_key COLLATE "C",q.kind,q.item_key COLLATE "C",q.doc#>'{value,policy_edition}',q.revision;
END;
$$;

COMMIT;
