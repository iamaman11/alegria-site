-- Generic candidates reference immutable source/schema/dictionary revisions.
-- They are not written into verified knowledge or automatically approved.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE kb.knowledge_candidate_revisions_v1 (
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    claim_key TEXT NOT NULL CHECK(claim_key COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    revision BIGINT NOT NULL CHECK(revision>0),
    schema_key TEXT NOT NULL,
    schema_revision BIGINT NOT NULL,
    dictionary_revision BIGINT NOT NULL,
    candidate_doc JSONB NOT NULL CHECK(jsonb_typeof(candidate_doc)='object'),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(context_key,claim_key,revision),
    FOREIGN KEY(context_key,schema_key,schema_revision)
        REFERENCES kb.knowledge_schema_revisions_v1(context_key,schema_key,revision),
    FOREIGN KEY(context_key,schema_key,dictionary_revision)
        REFERENCES kb.knowledge_entity_dictionary_revisions_v1(context_key,schema_key,revision),
    CHECK(octet_length(candidate_doc::text)<=524288)
);
CREATE TABLE pipeline.knowledge_candidate_receipts_v1 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    context_key TEXT NOT NULL,
    claim_key TEXT NOT NULL,
    revision BIGINT NOT NULL,
    PRIMARY KEY(run_id,instance),
    UNIQUE(context_key,claim_key,revision),
    FOREIGN KEY(context_key,claim_key,revision)
        REFERENCES kb.knowledge_candidate_revisions_v1(context_key,claim_key,revision)
);
ALTER TABLE kb.knowledge_candidate_revisions_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.knowledge_candidate_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON kb.knowledge_candidate_revisions_v1,pipeline.knowledge_candidate_receipts_v1 FROM PUBLIC;

CREATE FUNCTION kb.guard_knowledge_candidate_immutable_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Candidate revisions and receipts are immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION kb.guard_knowledge_candidate_immutable_v1() FROM PUBLIC;
CREATE TRIGGER knowledge_candidate_immutable BEFORE UPDATE OR DELETE
    ON kb.knowledge_candidate_revisions_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();
CREATE TRIGGER knowledge_candidate_no_truncate BEFORE TRUNCATE
    ON kb.knowledge_candidate_revisions_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();
CREATE TRIGGER knowledge_candidate_receipt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.knowledge_candidate_receipts_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();
CREATE TRIGGER knowledge_candidate_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.knowledge_candidate_receipts_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();

-- Shared source resolution, independent of any claim or schema.
CREATE FUNCTION pipeline.resolve_knowledge_source_section_v1(
    v_context TEXT,v_tenant TEXT,v_scope JSONB,v_identity JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE STRICT SET search_path=pg_catalog AS $$
DECLARE v_source TEXT:=v_identity->>'source_key';v_snapshot TEXT:=v_identity->>'snapshot_ref';
    v_section TEXT:=v_identity->>'section_id';v_authored JSONB;v_captured JSONB;
    v_captured_hash TEXT;v_observed BIGINT;
BEGIN
    IF v_source LIKE 'authored:%' THEN
        SELECT material INTO v_authored FROM kb.authored_source_snapshots_v1
            WHERE context_key=v_context AND source_key=substring(v_source FROM 10) AND snapshot_key=v_snapshot;
    ELSIF v_section COLLATE "C" ~ '^[1-9][0-9]{0,18}$' THEN
        IF v_section::numeric<=9223372036854775807 THEN
            -- Existing exact capture registration plus immutable raw section.
            -- Redirected identity needs a separate generic read path first.
            SELECT jsonb_build_object('scope',v_scope,'source',
                jsonb_build_object('source_key',p.url,'snapshot_ref',format('pg-page:%s:%s',p.id,p.content_hash),
                    'section_id',s.id::text),'text',s.content_md),s.content_hash,
                floor(extract(epoch FROM p.snapshot_at))::bigint
                INTO v_captured,v_captured_hash,v_observed
                FROM raw.sections s JOIN raw.pages p ON p.id=s.page_id
                JOIN pipeline.raw_source_registration_receipts_v1 r ON r.page_id=p.id
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE s.id=v_section::bigint AND s.tenant_id=v_tenant AND p.tenant_id=v_tenant
                  AND r.tenant_id=v_tenant AND b.tenant_id=v_tenant AND b.context_key=v_context
                  AND s.id=ANY(r.section_ids) AND p.url=v_source AND p.final_url=p.url AND r.final_url=p.url
                  AND v_snapshot=format('pg-page:%s:%s',p.id,p.content_hash)
                  AND s.content_md IS NOT NULL AND s.content_hash IS NOT NULL;
        END IF;
    END IF;
    IF v_authored IS NOT NULL THEN
        v_observed:=(v_authored->>'observed_at_utc_seconds')::bigint;
    END IF;
    RETURN jsonb_build_object('authored',v_authored,'captured',v_captured,
        'captured_hash',v_captured_hash,'observed_at_utc_seconds',v_observed);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_knowledge_source_section_v1(TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

-- Shared internal resolver. It runs with the invoking SECURITY DEFINER
-- owner's rights, never as a public or separately granted operation.
CREATE FUNCTION pipeline.resolve_knowledge_candidate_basis_v1(
    v_context TEXT,v_tenant TEXT,v_req JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE STRICT SET search_path=pg_catalog AS $$
DECLARE v_claim JSONB:=v_req->'claim';v_schema_key TEXT:=v_claim->>'schema_key';
    v_schema_revision BIGINT:=(v_claim->>'schema_revision')::bigint;
    v_dict_revision BIGINT:=(v_req->>'dictionary_revision')::bigint;
    v_schema JSONB;v_dictionary JSONB;
BEGIN
    SELECT schema_doc INTO v_schema FROM kb.knowledge_schema_revisions_v1
        WHERE context_key=v_context AND schema_key=v_schema_key AND revision=v_schema_revision;
    SELECT dictionary INTO v_dictionary FROM kb.knowledge_entity_dictionary_revisions_v1
        WHERE context_key=v_context AND schema_key=v_schema_key AND revision=v_dict_revision;
    RETURN jsonb_build_object('schema',v_schema,'dictionary',v_dictionary,'committed',false)
        || pipeline.resolve_knowledge_source_section_v1(
            v_context,v_tenant,v_claim->'scope',v_claim#>'{evidence,source}');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_knowledge_candidate_basis_v1(TEXT,TEXT,JSONB) FROM PUBLIC;

-- A private function-only owner resolves exact references under transaction
-- locks. Rust assesses the actual bytes and dictionary before the write call.
CREATE FUNCTION pipeline.write_knowledge_candidate_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,p_write BOOLEAN)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_claim JSONB;v_context TEXT;v_claim_key TEXT;v_schema_key TEXT;
    v_expected BIGINT;v_revision BIGINT;v_schema_revision BIGINT;v_dict_revision BIGINT;v_current BIGINT;
    v_source TEXT;v_snapshot TEXT;v_section TEXT;v_sha TEXT;v_source_identity JSONB;
    v_basis JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_old pipeline.knowledge_candidate_receipts_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$' OR p_write IS NULL
    THEN RAISE EXCEPTION 'Candidate input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;v_claim:=v_req->'claim';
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
    PERFORM pipeline.require_site_architect_single_external_v1(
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
                WHERE context_key=v_context AND claim_key=v_claim_key AND revision=v_revision AND candidate_doc=v_req)
        THEN RAISE EXCEPTION 'Candidate receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.knowledge_candidate_revisions_v1
            WHERE context_key=v_context AND claim_key=v_claim_key;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Candidate revision conflict' USING ERRCODE='AV005'; END IF;
    END IF;
    v_basis:=pipeline.resolve_knowledge_candidate_basis_v1(v_context,v_tenant,v_req);
    IF p_write AND v_old.run_id IS NULL THEN
        IF v_basis->'schema'='null'::jsonb OR v_basis->'dictionary'='null'::jsonb
           OR (v_basis->'authored'='null'::jsonb AND v_basis->'captured'='null'::jsonb)
           OR v_basis#>'{dictionary,schema_revision}' IS DISTINCT FROM to_jsonb(v_schema_revision)
        THEN RAISE EXCEPTION 'Candidate reference missing' USING ERRCODE='AV003'; END IF;
        INSERT INTO kb.knowledge_candidate_revisions_v1
            (context_key,claim_key,revision,schema_key,schema_revision,dictionary_revision,candidate_doc)
            VALUES(v_context,v_claim_key,v_revision,v_schema_key,v_schema_revision,v_dict_revision,v_req);
        INSERT INTO pipeline.knowledge_candidate_receipts_v1
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_claim_key,v_revision);
        v_old.run_id:=p_run;
    END IF;
    RETURN v_basis || jsonb_build_object('committed',v_old.run_id IS NOT NULL);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.write_knowledge_candidate_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,BOOLEAN) FROM PUBLIC;
-- Read an exact immutable candidate revision or the current revision.
-- The original dispatch receipt is returned from the durable owner.
CREATE FUNCTION pipeline.read_knowledge_candidate_v1(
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
        'dispatch_key',CASE WHEN b.tenant_id=v_tenant AND b.context_key=v_context THEN r.dispatch_key END)
        INTO v_result
        FROM kb.knowledge_candidate_revisions_v1 c
        LEFT JOIN pipeline.knowledge_candidate_receipts_v1 r
          USING(context_key,claim_key,revision)
        LEFT JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
        WHERE c.context_key=v_context AND c.claim_key=v_claim_key
          AND (v_revision IS NULL OR c.revision=v_revision)
        ORDER BY c.revision DESC LIMIT 1;
    IF v_result IS NOT NULL AND v_result->>'dispatch_key' IS NULL
    THEN RAISE EXCEPTION 'Candidate receipt missing or foreign' USING ERRCODE='AV003'; END IF;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_knowledge_candidate_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
