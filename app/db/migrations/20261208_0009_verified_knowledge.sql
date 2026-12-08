-- Durable confirmation/replacement/revocation. One immutable ledger and
-- one exact execution receipt per revision. No expert task or approval gate.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE kb.verified_knowledge_revisions_v1 (
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    claim_key TEXT NOT NULL,
    revision BIGINT NOT NULL CHECK(revision>0),
    commit_doc JSONB NOT NULL CHECK(jsonb_typeof(commit_doc)='object'),
    basis_doc JSONB,
    candidate_revision BIGINT,
    decision_revision BIGINT,
    source_kind TEXT,
    source_key TEXT CHECK(octet_length(source_key) BETWEEN 1 AND 4096),
    source_key_hash BYTEA GENERATED ALWAYS AS (public.digest(source_key,'sha256')) STORED,
    source_policy_revision BIGINT,
    recorded_by TEXT NOT NULL CHECK(octet_length(recorded_by) BETWEEN 1 AND 256),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(context_key,claim_key,revision),
    UNIQUE(run_id,instance),
    FOREIGN KEY(context_key,claim_key,candidate_revision,decision_revision)
        REFERENCES kb.candidate_expert_decisions_v1(context_key,claim_key,candidate_revision,decision_revision),
    FOREIGN KEY(context_key,source_kind,source_key_hash,source_policy_revision)
        REFERENCES kb.source_policy_revisions_v1(context_key,source_kind,source_key_hash,revision),
    CHECK((candidate_revision IS NULL AND decision_revision IS NULL AND source_kind IS NULL
           AND source_key IS NULL AND source_policy_revision IS NULL AND basis_doc IS NULL
           AND commit_doc#>>'{change,kind}'='revoke')
       OR (candidate_revision IS NOT NULL AND decision_revision IS NOT NULL AND source_kind IS NOT NULL
           AND source_key IS NOT NULL AND source_policy_revision IS NOT NULL AND basis_doc IS NOT NULL
           AND commit_doc#>>'{change,kind}'='confirm'))
);
ALTER TABLE kb.verified_knowledge_revisions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON kb.verified_knowledge_revisions_v1 FROM PUBLIC;
CREATE TRIGGER verified_knowledge_immutable BEFORE UPDATE OR DELETE
    ON kb.verified_knowledge_revisions_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();
CREATE TRIGGER verified_knowledge_no_truncate BEFORE TRUNCATE
    ON kb.verified_knowledge_revisions_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();

CREATE FUNCTION pipeline.write_verified_knowledge_v1(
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
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$' OR p_write IS NULL
    THEN RAISE EXCEPTION 'Verified knowledge input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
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
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.verified.commit',
        'postgres_store','postgres.knowledge.verified.commit','knowledge.verified_commit');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant AND context_key=v_context;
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
            WHERE context_key=v_context AND claim_key=v_claim ORDER BY revision DESC LIMIT 1;
        IF coalesce(v_previous.revision,0)<>v_expected
        THEN RAISE EXCEPTION 'Verified knowledge revision conflict' USING ERRCODE='AV005'; END IF;
        IF v_kind='revoke' THEN
            IF v_previous.candidate_revision IS NULL
            THEN RAISE EXCEPTION 'No confirmed knowledge to revoke' USING ERRCODE='AV005'; END IF;
        ELSE
            SELECT schema_key INTO v_schema FROM kb.knowledge_candidate_revisions_v1
                WHERE context_key=v_context AND claim_key=v_claim ORDER BY revision DESC LIMIT 1;
            IF v_schema IS NOT NULL THEN
                PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-schema|'||v_context||'|'||v_schema,0));
                PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-entities|'||v_context||'|'||v_schema,0));
            END IF;
            PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-candidate|'||v_context||'|'||v_claim,0));
            SELECT candidate_doc INTO v_current_candidate FROM kb.knowledge_candidate_revisions_v1
                WHERE context_key=v_context AND claim_key=v_claim ORDER BY revision DESC LIMIT 1;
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
            v_admission:=pipeline.resolve_knowledge_admissibility_v1(v_context,v_tenant,v_claim);
            IF v_previous.candidate_revision IS NOT NULL AND v_current_candidate IS NOT NULL THEN
                SELECT candidate_doc INTO v_previous_candidate FROM kb.knowledge_candidate_revisions_v1
                    WHERE context_key=v_context AND claim_key=v_claim AND revision=v_previous.candidate_revision;
                IF v_previous_candidate#>'{claim,subject}' IS DISTINCT FROM v_current_candidate#>'{claim,subject}'
                   OR v_previous_candidate#>'{claim,predicate_key}' IS DISTINCT FROM v_current_candidate#>'{claim,predicate_key}'
                THEN RAISE EXCEPTION 'Replacement changes knowledge identity' USING ERRCODE='AV005'; END IF;
            END IF;
            -- Only latest non-revoked facts, with the same semantic identity.
            -- More than 64 competitors holds the write; never truncate to PASS.
            SELECT coalesce(jsonb_agg(q.candidate_doc ORDER BY q.claim_key COLLATE "C"),'[]'::jsonb)
                INTO v_competitors FROM (
                    SELECT c.claim_key,c.candidate_doc FROM kb.verified_knowledge_revisions_v1 k
                    JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=k.context_key
                        AND c.claim_key=k.claim_key AND c.revision=k.candidate_revision
                    WHERE k.context_key=v_context AND k.claim_key<>v_claim
                      AND c.candidate_doc#>'{claim,subject}'=v_current_candidate#>'{claim,subject}'
                      AND c.candidate_doc#>'{claim,predicate_key}'=v_current_candidate#>'{claim,predicate_key}'
                      AND NOT EXISTS(SELECT 1 FROM kb.verified_knowledge_revisions_v1 newer
                          WHERE newer.context_key=k.context_key AND newer.claim_key=k.claim_key AND newer.revision>k.revision)
                    ORDER BY c.claim_key COLLATE "C" LIMIT 65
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
                 source_kind,source_key,source_policy_revision,recorded_by,run_id,instance,dispatch_key,input_sha256)
                VALUES(v_context,v_claim,v_revision,v_req,v_basis,v_candidate,v_decision,
                    v_source_kind,v_source_key,v_policy,v_principal,p_run,p_instance,p_dispatch,v_sha)
                RETURNING * INTO v_row;
        END IF;
    END IF;
    RETURN jsonb_build_object('receipt',CASE WHEN v_row.run_id IS NULL THEN NULL ELSE
        jsonb_build_object('commit',v_row.commit_doc,'basis',v_row.basis_doc,
            'recorded_by',v_row.recorded_by,'recorded_at_utc_seconds',floor(extract(epoch FROM v_row.recorded_at))::bigint,
            'dispatch_key',v_row.dispatch_key) END,
        'admission',v_admission,'competitors',v_competitors);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.write_verified_knowledge_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,BOOLEAN) FROM PUBLIC;
COMMIT;
