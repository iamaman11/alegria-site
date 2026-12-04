-- One independently admitted native Verified Truth transaction. The
-- incomplete receipt is private and can never survive COMMIT. The existing
-- canonical Rust writer performs the mutation, HITL and projection intent.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.verified_truth_commit_receipts_v1 (
    receipt_id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance_id TEXT NOT NULL CHECK(octet_length(instance_id) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL,
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    child_run TEXT NOT NULL CHECK(octet_length(child_run) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    source_sha256 TEXT NOT NULL CHECK(source_sha256 ~ '^[0-9a-f]{64}$'),
    candidate_set_sha256 TEXT NOT NULL CHECK(candidate_set_sha256 ~ '^[0-9a-f]{64}$'),
    adjudication_sha256 TEXT NOT NULL CHECK(adjudication_sha256 ~ '^[0-9a-f]{64}$'),
    staged_xid XID8 NOT NULL DEFAULT pg_current_xact_id(),
    candidate_count BIGINT NOT NULL CHECK(candidate_count BETWEEN 1 AND 128),
    result_bytes BYTEA CHECK(octet_length(result_bytes) BETWEEN 1 AND 524288),
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(run_id,instance_id)
);
ALTER TABLE pipeline.verified_truth_commit_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.verified_truth_commit_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_verified_truth_commit_receipt_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='UPDATE' AND OLD.result_bytes IS NULL AND NEW.result_bytes IS NOT NULL
       AND OLD.staged_xid=pg_current_xact_id()
       AND (to_jsonb(OLD)-'result_bytes') IS NOT DISTINCT FROM (to_jsonb(NEW)-'result_bytes')
    THEN RETURN NEW; END IF;
    RAISE EXCEPTION 'Verified Truth commit receipt is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_verified_truth_commit_receipt_v1() FROM PUBLIC;
CREATE TRIGGER verified_truth_commit_receipt_immutable
    BEFORE UPDATE OR DELETE ON pipeline.verified_truth_commit_receipts_v1
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_verified_truth_commit_receipt_v1();
CREATE TRIGGER verified_truth_commit_receipt_no_truncate
    BEFORE TRUNCATE ON pipeline.verified_truth_commit_receipts_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_verified_truth_commit_receipt_v1();

CREATE FUNCTION pipeline.assert_verified_truth_commit_complete_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pipeline.verified_truth_commit_receipts_v1 r
        WHERE r.receipt_id=NEW.receipt_id AND r.result_bytes IS NOT NULL)
    THEN RAISE EXCEPTION 'Verified Truth cannot commit an incomplete receipt'
        USING ERRCODE='AV001'; END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.assert_verified_truth_commit_complete_v1() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER verified_truth_commit_receipt_complete
    AFTER INSERT OR UPDATE ON pipeline.verified_truth_commit_receipts_v1
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
    EXECUTE FUNCTION pipeline.assert_verified_truth_commit_complete_v1();

-- A trusted owner LOGIN may mutate the existing canonical domain tables but
-- cannot write raw evidence, curate policies, issue governance or write its
-- own receipts. Provision this separate credential only for the native PG
-- owner; no PUBLIC grants or implicit installation are made here.
CREATE FUNCTION pipeline.assert_verified_truth_commit_writer_v1()
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF NOT pipeline.one_step_is_separate_login_v1()
       OR EXISTS (
          SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
          WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
            AND c.relkind IN ('r','p','v','m','f')
            AND ((has_any_column_privilege(session_user,c.oid,'INSERT')
                AND (n.nspname,c.relname) NOT IN (
                  ('verified','rule_instances'),('verified','rule_instance_profiles'),
                  ('system','sync_outbox'),
                  ('system','verified_rule_projection_heads')))
              OR (has_any_column_privilege(session_user,c.oid,'UPDATE')
                AND (n.nspname,c.relname) NOT IN (
                  ('extracted','rule_candidates'),('verified','rule_instances'),
                  ('system','verified_rule_projection_heads')))
              OR (has_table_privilege(session_user,c.oid,'DELETE')
                AND (n.nspname,c.relname) NOT IN (('kb','qdrant_points')))
              OR has_table_privilege(session_user,c.oid,'TRUNCATE')
              OR has_table_privilege(session_user,c.oid,'TRIGGER')))
       OR EXISTS (SELECT 1 FROM pg_attribute a
            JOIN pg_class c ON c.oid=a.attrelid JOIN pg_namespace n ON n.oid=c.relnamespace
            WHERE (n.nspname,c.relname)=('extracted','rule_candidates')
              AND a.attnum>0 AND NOT a.attisdropped
              AND a.attname NOT IN ('epistemic_status','updated_at')
              AND has_column_privilege(session_user,c.oid,a.attnum,'UPDATE'))
       OR EXISTS (SELECT 1 FROM pg_namespace n
            WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
              AND has_schema_privilege(session_user,n.oid,'CREATE'))
       OR EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
            WHERE c.relkind='S' AND n.nspname !~ '^pg_'
              AND (has_sequence_privilege(session_user,c.oid,'USAGE')
                OR has_sequence_privilege(session_user,c.oid,'UPDATE')))
       OR has_any_column_privilege(session_user,'pipeline.verified_truth_commit_receipts_v1','SELECT')
       OR has_function_privilege(session_user,'pipeline.confirm_truth_source_policy_v1(text,text,text,text)','EXECUTE')
       OR has_function_privilege(session_user,'pipeline.revoke_truth_source_policy_v1(text,text,uuid)','EXECUTE')
       OR has_function_privilege(session_user,'pipeline.execute_truth_review_submit_v1(uuid,text,text,text,bytea,bytea,bytea)','EXECUTE')
    THEN RAISE EXCEPTION 'Verified Truth owner LOGIN privileges denied' USING ERRCODE='AV001'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.assert_verified_truth_commit_writer_v1() FROM PUBLIC;

CREATE FUNCTION pipeline.prepare_verified_truth_commit_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,p_child_run TEXT,
    p_dispatch TEXT,p_parent BYTEA,p_source BYTEA)
RETURNS TABLE(receipt_id UUID,result_bytes BYTEA)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;b RECORD;r RECORD;
    v_parent JSONB;v_node JSONB;v_input JSONB;v_artifact TEXT;v_source_sha TEXT;v_parent_sha TEXT;
    v_count BIGINT;
BEGIN
    PERFORM pipeline.assert_verified_truth_commit_writer_v1();
    IF current_setting('transaction_isolation')<>'read committed'
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Verified Truth commit identity denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_input:=convert_from(p_source,'UTF8')::jsonb;
    IF jsonb_typeof(v_input) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input))<>3
       OR jsonb_typeof(v_input->'context_key') IS DISTINCT FROM 'string'
       OR octet_length(v_input->>'context_key') NOT BETWEEN 1 AND 512
       OR jsonb_typeof(v_input->'candidate_set_sha256') IS DISTINCT FROM 'string'
       OR v_input->>'candidate_set_sha256' !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_input->'adjudication_sha256') IS DISTINCT FROM 'string'
       OR v_input->>'adjudication_sha256' !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Verified Truth exact input denied' USING ERRCODE='AV001'; END IF;
    -- Serialize with the existing Truth context writers first (same order
    -- as PG reconcile); business/governance locks prevent active revocation
    -- between the authority check and the effect/receipt commit.
    PERFORM pg_advisory_xact_lock(hashtextextended('truth-context|'||(v_input->>'context_key'),0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2 h
        WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Truth review governance pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 br WHERE br.run_id=p_run;
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_source_sha:=encode(public.digest(p_source,'sha256'),'hex');
    IF g.issued_by=session_user OR b.issued_by=session_user OR g.issued_by=b.issued_by
       OR g.context_key IS DISTINCT FROM v_input->>'context_key'
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,FALSE)
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR ((v_parent #> '{plan,allowed_effects}') @> '["truth.verified.commit"]'::jsonb) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1 THEN
        RAISE EXCEPTION 'Verified Truth commit authority or plan denied' USING ERRCODE='AV001';
    END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node #>> '{inputs,decision,artifact}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"truth.verified.commit","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["truth.verified.commit"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('decision',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"truth.adjudication","revision":1}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_source,i) FROM generate_series(0,octet_length(p_source)-1) i)) THEN
        RAISE EXCEPTION 'Verified Truth commit exact input denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO r FROM pipeline.verified_truth_commit_receipts_v1 rr
        WHERE rr.run_id=p_run AND rr.instance_id=p_instance;
    IF FOUND THEN
        IF r.tenant_id<>p_tenant OR r.parent_run<>p_parent_run OR r.child_run<>p_child_run
           OR r.dispatch_key<>p_dispatch OR r.source_sha256<>v_source_sha
           OR r.recorded_by<>session_user OR r.result_bytes IS NULL
        THEN RAISE EXCEPTION 'Verified Truth commit receipt conflict' USING ERRCODE='AV001'; END IF;
    ELSE
        IF NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,TRUE)
        THEN RAISE EXCEPTION 'Verified Truth requires active authority' USING ERRCODE='AV001'; END IF;
        IF EXISTS (
            SELECT 1 FROM pipeline.verified_truth_commit_receipts_v1 rr
            JOIN pipeline.operation_dag_business_runs_v1 br ON br.run_id=rr.run_id
            WHERE rr.tenant_id=p_tenant AND rr.context_key=g.context_key
              AND rr.run_id<>p_run AND rr.result_bytes IS NOT NULL
              AND br.issued_at>=b.issued_at
        ) OR EXISTS (
            SELECT 1 FROM pipeline.execution_runs er
            JOIN pipeline.step_executions done ON done.run_id=er.run_id
              AND done.step_name='verified_truth_write' AND done.status='done'
            WHERE er.context_key=g.context_key AND er.created_at>=b.issued_at
        ) THEN RAISE EXCEPTION 'A newer Truth run already committed' USING ERRCODE='TR001'; END IF;
        SELECT count(*) INTO v_count FROM extracted.rule_candidates c
            WHERE c.context_key=g.context_key AND c.tenant_id=p_tenant;
        IF v_count NOT BETWEEN 1 AND 128 THEN
            RAISE EXCEPTION 'Verified Truth candidate set unavailable' USING ERRCODE='CS001';
        END IF;
        INSERT INTO pipeline.verified_truth_commit_receipts_v1 AS rr
            (run_id,instance_id,tenant_id,context_key,parent_run,child_run,dispatch_key,
             source_sha256,candidate_set_sha256,adjudication_sha256,candidate_count)
        VALUES(p_run,p_instance,p_tenant,g.context_key,p_parent_run,p_child_run,p_dispatch,
             v_source_sha,v_input->>'candidate_set_sha256',v_input->>'adjudication_sha256',v_count)
        RETURNING rr.* INTO r;
    END IF;
    RETURN QUERY SELECT r.receipt_id,r.result_bytes;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_verified_truth_commit_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;

CREATE FUNCTION pipeline.finish_verified_truth_commit_v1(
    p_receipt UUID,p_dispatch TEXT,p_result BYTEA)
RETURNS BYTEA LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE r RECORD; v_result JSONB;v_verified BIGINT;v_demoted BIGINT;v_keys TEXT[];
BEGIN
    PERFORM pipeline.assert_verified_truth_commit_writer_v1();
    SELECT * INTO r FROM pipeline.verified_truth_commit_receipts_v1 rr
        WHERE rr.receipt_id=p_receipt FOR UPDATE;
    IF NOT FOUND OR r.recorded_by<>session_user OR r.dispatch_key IS DISTINCT FROM p_dispatch
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM r.tenant_id
       OR r.staged_xid<>pg_current_xact_id() OR r.result_bytes IS NOT NULL
       OR p_result IS NULL OR octet_length(p_result) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Verified Truth receipt finalization denied' USING ERRCODE='AV001'; END IF;
    v_result:=convert_from(p_result,'UTF8')::jsonb;
    IF jsonb_typeof(v_result) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_result))<>7
       OR v_result->>'receipt_id' IS DISTINCT FROM p_receipt::text
       OR v_result->>'context_key' IS DISTINCT FROM r.context_key
       OR v_result->>'candidate_set_sha256' IS DISTINCT FROM r.candidate_set_sha256
       OR v_result->>'adjudication_sha256' IS DISTINCT FROM r.adjudication_sha256
       OR jsonb_typeof(v_result->'verified_rule_count') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_result->'demoted_rule_count') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_result->'changed_truth_keys') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Verified Truth result shape denied' USING ERRCODE='AV001'; END IF;
    v_verified:=(v_result->>'verified_rule_count')::bigint;
    v_demoted:=(v_result->>'demoted_rule_count')::bigint;
    SELECT ARRAY(SELECT value FROM jsonb_array_elements_text(v_result->'changed_truth_keys')) INTO v_keys;
    IF v_verified<0 OR v_demoted<0 OR v_verified+v_demoted NOT BETWEEN 1 AND r.candidate_count
       OR cardinality(v_keys)<>v_verified+v_demoted
       OR v_keys IS DISTINCT FROM ARRAY(SELECT DISTINCT x COLLATE "C" FROM unnest(v_keys) x ORDER BY x COLLATE "C")
       OR EXISTS (SELECT 1 FROM unnest(v_keys) x WHERE x !~ '^verified[.]rule_instance:[0-9a-f]{64}$')
       OR (SELECT count(*) FROM extracted.rule_candidates c
            WHERE c.context_key=r.context_key AND c.tenant_id=r.tenant_id
              AND c.xmin=pg_current_xact_id()::xid)<>r.candidate_count
       OR (SELECT count(*) FROM verified.rule_instances v
            WHERE v.context_key=r.context_key AND v.status='verified'
              AND v.xmin=pg_current_xact_id()::xid
              AND ('verified.rule_instance:'||v.rule_instance_id)=ANY(v_keys))<>v_verified
    THEN RAISE EXCEPTION 'Verified Truth receipt has no matching atomic mutation' USING ERRCODE='AV001'; END IF;
    UPDATE pipeline.verified_truth_commit_receipts_v1 rr SET result_bytes=p_result
        WHERE rr.receipt_id=p_receipt;
    RETURN p_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.finish_verified_truth_commit_v1(UUID,TEXT,BYTEA) FROM PUBLIC;
-- Native reconciliation uses the same canonical SQL implementation as the
-- legacy writer, with no direct task/vote mutation privilege.
CREATE FUNCTION pipeline.reconcile_verified_truth_commit_reviews_v1(p_context TEXT,p_run TEXT)
RETURNS BIGINT LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.assert_verified_truth_commit_writer_v1();
    IF NOT EXISTS (SELECT 1 FROM pipeline.verified_truth_commit_receipts_v1 r
        WHERE r.context_key=p_context AND r.run_id::text=p_run
          AND r.tenant_id=pipeline.current_session_tenant_v1()
          AND r.recorded_by=session_user AND r.staged_xid=pg_current_xact_id()
          AND r.result_bytes IS NULL)
    THEN RAISE EXCEPTION 'Verified Truth review reconciliation lacks pending receipt'
        USING ERRCODE='AV001'; END IF;
    RETURN site.reconcile_truth_candidate_reviews_v1(p_context,p_run);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.reconcile_verified_truth_commit_reviews_v1(TEXT,TEXT) FROM PUBLIC;

-- Lock the exact registered profile through COMMIT without granting
-- UPDATE on the profile ontology to the native writer.
CREATE FUNCTION pipeline.lock_verified_truth_commit_profile_v1(p_context TEXT,p_profile TEXT)
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.assert_verified_truth_commit_writer_v1();
    IF NOT EXISTS (SELECT 1 FROM pipeline.verified_truth_commit_receipts_v1 r
        WHERE r.context_key=p_context AND r.tenant_id=pipeline.current_session_tenant_v1()
          AND r.recorded_by=session_user AND r.staged_xid=pg_current_xact_id()
          AND r.result_bytes IS NULL)
    THEN RAISE EXCEPTION 'Verified Truth profile lock lacks pending receipt' USING ERRCODE='AV001'; END IF;
    PERFORM p.profile_key FROM kb.applicant_profiles p
        WHERE p.profile_key=p_profile AND p.status='active' FOR SHARE;
    RETURN FOUND;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.lock_verified_truth_commit_profile_v1(TEXT,TEXT) FROM PUBLIC;

-- Enforce exact context even on direct DML by this restricted native
-- credential. Other existing writers retain their own canonical fences.
CREATE FUNCTION pipeline.guard_native_verified_truth_scope_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_old_context TEXT;v_key TEXT;v_old_key TEXT;v_tenant TEXT;
BEGIN
    IF NOT pipeline.one_step_is_separate_login_v1()
       OR NOT has_function_privilege(session_user,
          'pipeline.prepare_verified_truth_commit_v1(uuid,text,text,text,text,text,bytea,bytea)','EXECUTE')
    THEN
        IF TG_OP='DELETE' THEN RETURN OLD; END IF;
        RETURN NEW;
    END IF;
    IF TG_TABLE_SCHEMA='extracted' OR (TG_TABLE_SCHEMA='verified' AND TG_TABLE_NAME='rule_instances') THEN
        IF TG_OP<>'DELETE' THEN v_context:=NEW.context_key; END IF;
        IF TG_OP<>'INSERT' THEN v_old_context:=OLD.context_key; END IF;
        IF TG_TABLE_SCHEMA='extracted' THEN v_tenant:=NEW.tenant_id; END IF;
    ELSE
        IF TG_TABLE_SCHEMA='verified' THEN
            IF TG_OP<>'DELETE' THEN v_key:=NEW.rule_instance_id; END IF;
            IF TG_OP<>'INSERT' THEN v_old_key:=OLD.rule_instance_id; END IF;
        ELSIF TG_TABLE_SCHEMA='kb' THEN
            IF TG_OP<>'DELETE' THEN v_key:=NEW.entity_key; END IF;
            IF TG_OP<>'INSERT' THEN v_old_key:=OLD.entity_key; END IF;
            IF TG_OP<>'DELETE' OR OLD.collection_name<>'verified_rules_4' OR OLD.entity_type<>'rule_instance'
            THEN RAISE EXCEPTION 'Native Truth can delete only verified-rule registry points'
                USING ERRCODE='AV001'; END IF;
        ELSE
            IF TG_OP<>'DELETE' THEN v_key:=NEW.aggregate_key; END IF;
            IF TG_OP<>'INSERT' THEN v_old_key:=OLD.aggregate_key; END IF;
            IF TG_TABLE_NAME='sync_outbox' AND
               (TG_OP<>'INSERT' OR NEW.target_system<>'qdrant' OR NEW.aggregate_type<>'rule_instance'
                OR NEW.event_type<>'QdrantDeleteCommand')
            THEN RAISE EXCEPTION 'Native Truth may stage only revisioned projection tombstones'
                USING ERRCODE='AV001'; END IF;
        END IF;
        IF v_key IS NOT NULL THEN
            SELECT v.context_key INTO v_context FROM verified.rule_instances v
                WHERE v.rule_instance_id=v_key;
        END IF;
        IF v_old_key IS NOT NULL THEN
            SELECT v.context_key INTO v_old_context FROM verified.rule_instances v
                WHERE v.rule_instance_id=v_old_key;
        END IF;
    END IF;
    IF (TG_OP<>'DELETE' AND v_context IS NULL) OR (TG_OP<>'INSERT' AND v_old_context IS NULL)
       OR (TG_OP='UPDATE' AND v_context IS DISTINCT FROM v_old_context)
       OR (v_tenant IS NOT NULL AND v_tenant IS DISTINCT FROM pipeline.current_session_tenant_v1())
       OR NOT EXISTS (SELECT 1 FROM pipeline.verified_truth_commit_receipts_v1 r
           WHERE r.context_key=coalesce(v_context,v_old_context)
             AND r.tenant_id=pipeline.current_session_tenant_v1()
             AND r.recorded_by=session_user AND r.staged_xid=pg_current_xact_id()
             AND r.result_bytes IS NULL)
    THEN RAISE EXCEPTION 'Native Verified Truth write is outside its admitted context/transaction'
        USING ERRCODE='AV001'; END IF;
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_native_verified_truth_scope_v1() FROM PUBLIC;
CREATE TRIGGER native_truth_candidate_scope BEFORE UPDATE ON extracted.rule_candidates
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_native_verified_truth_scope_v1();
CREATE TRIGGER native_truth_rule_scope BEFORE INSERT OR UPDATE ON verified.rule_instances
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_native_verified_truth_scope_v1();
CREATE TRIGGER native_truth_profile_scope BEFORE INSERT ON verified.rule_instance_profiles
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_native_verified_truth_scope_v1();
CREATE TRIGGER native_truth_projection_registry_scope BEFORE DELETE ON kb.qdrant_points
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_native_verified_truth_scope_v1();
CREATE TRIGGER native_truth_outbox_scope BEFORE INSERT ON system.sync_outbox
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_native_verified_truth_scope_v1();
CREATE TRIGGER native_truth_projection_revision_scope BEFORE INSERT OR UPDATE ON system.verified_rule_projection_heads
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_native_verified_truth_scope_v1();

-- A delayed legacy journal must not overwrite a newer completed native
-- commit. This check is in the old transaction, so denial rolls back all
-- canonical rows and Outbox together. No new legacy chain is required.
CREATE FUNCTION pipeline.guard_legacy_truth_after_native_commit_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    IF NEW.step_name='verified_truth_write' AND NEW.status='done'
       AND EXISTS (
           SELECT 1 FROM pipeline.execution_runs er
           JOIN pipeline.verified_truth_commit_receipts_v1 rr ON rr.context_key=er.context_key
           JOIN pipeline.operation_dag_business_runs_v1 br ON br.run_id=rr.run_id
           WHERE er.run_id=NEW.run_id AND rr.result_bytes IS NOT NULL
             AND br.issued_at>=er.created_at AND rr.run_id<>er.run_id)
    THEN RAISE EXCEPTION 'A newer native Verified Truth commit supersedes this legacy run'
        USING ERRCODE='TR001'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_legacy_truth_after_native_commit_v1() FROM PUBLIC;
CREATE TRIGGER guard_legacy_truth_after_native_commit BEFORE INSERT OR UPDATE
    ON pipeline.step_executions FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_legacy_truth_after_native_commit_v1();
COMMIT;
