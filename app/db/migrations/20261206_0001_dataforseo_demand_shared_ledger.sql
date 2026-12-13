-- Extend the same immutable paid owner ledger to exact demand operation IDs.
-- No new tables, grants, worker routes or provider calls. Preserve historical
-- migrations; replace only the canonical admission/attempt/receipt predicates.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.dataforseo_paid_owner_admissions_v2
    DROP CONSTRAINT dataforseo_paid_owner_admissions_v2_operation_id_check,
    ADD CONSTRAINT dataforseo_paid_owner_admissions_v2_operation_id_check
        CHECK (operation_id IN ('dataforseo.google_organic.search@2',
             'dataforseo.keyword_ideas.discover@1','dataforseo.keyword_metrics.query@1'));

-- Raw demand results may contain 20,000 rows and years of monthly history.
-- The compact typed receipt stays bounded at 512 KiB. Preserve the original
-- 4 MiB SERP function cap, and widen only the raw result storage constraint.
-- Resolve the original generated CHECK name by exact single-column identity.
DO $migration$
DECLARE v_check NAME;
BEGIN
    SELECT c.conname INTO STRICT v_check
      FROM pg_constraint c
      JOIN pg_attribute a ON a.attrelid=c.conrelid
        AND c.conkey=ARRAY[a.attnum]::smallint[]
     WHERE c.conrelid='pipeline.dataforseo_paid_owner_receipts_v2'::regclass
       AND c.contype='c' AND a.attname='provider_result_raw_bytes';
    EXECUTE format('ALTER TABLE pipeline.dataforseo_paid_owner_receipts_v2 DROP CONSTRAINT %I',
                   v_check);
END;
$migration$;
ALTER TABLE pipeline.dataforseo_paid_owner_receipts_v2
    ADD CONSTRAINT paid_provider_result_bytes_bound
        CHECK (octet_length(provider_result_raw_bytes) BETWEEN 1 AND 134217728);

-- Live returns the entire result in its single paid POST. The existing
-- immutable task ledger must preserve that response before completion.
DO $migration$
DECLARE v_check NAME;
BEGIN
    SELECT c.conname INTO STRICT v_check
      FROM pg_constraint c
      JOIN pg_attribute a ON a.attrelid=c.conrelid
        AND c.conkey=ARRAY[a.attnum]::smallint[]
     WHERE c.conrelid='pipeline.dataforseo_paid_owner_posted_tasks_v2'::regclass
       AND c.contype='c' AND a.attname='provider_post_response_bytes';
    EXECUTE format('ALTER TABLE pipeline.dataforseo_paid_owner_posted_tasks_v2 DROP CONSTRAINT %I',
                   v_check);
END;
$migration$;
ALTER TABLE pipeline.dataforseo_paid_owner_posted_tasks_v2
    ADD CONSTRAINT paid_provider_post_bytes_bound
        CHECK (octet_length(provider_post_response_bytes) BETWEEN 1 AND 134217728);

CREATE OR REPLACE FUNCTION pipeline.record_dataforseo_paid_task_v2(
    p_admission_id UUID,p_command_bytes BYTEA,p_dispatch_key TEXT,
    p_provider_task_id TEXT,p_post_raw_bytes BYTEA,p_post_reported_cost_micros BIGINT
) RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE a RECORD;v_posted RECORD;
BEGIN
    SELECT * INTO a FROM pipeline.dataforseo_paid_owner_admissions_v2
        WHERE admission_id=p_admission_id FOR UPDATE;
    IF NOT FOUND OR a.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR a.issued_by=session_user OR a.provider_mode<>'paid'
       OR a.command_bytes IS DISTINCT FROM p_command_bytes
       OR a.dispatch_execution_key IS DISTINCT FROM p_dispatch_key
       OR a.command_sha256<>encode(public.digest(p_command_bytes,'sha256'),'hex')
       OR p_provider_task_id !~ '^[A-Za-z0-9_-]{1,128}$'
       OR octet_length(p_post_raw_bytes) NOT BETWEEN 1 AND 134217728
       OR (a.operation_id='dataforseo.google_organic.search@2'
           AND octet_length(p_post_raw_bytes)>4194304)
       OR p_post_reported_cost_micros IS NULL
       OR p_post_reported_cost_micros NOT BETWEEN 0 AND 900000000000000000
       OR NOT EXISTS (SELECT 1 FROM pipeline.dataforseo_paid_owner_attempts_v2 at
           WHERE at.admission_id=a.admission_id AND at.tenant_id=a.tenant_id) THEN
        RAISE EXCEPTION 'paid DataForSEO POST task evidence denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO v_posted FROM pipeline.dataforseo_paid_owner_posted_tasks_v2
        WHERE admission_id=a.admission_id;
    IF FOUND THEN
        IF v_posted.tenant_id IS DISTINCT FROM a.tenant_id
           OR v_posted.provider_task_id IS DISTINCT FROM p_provider_task_id
           OR v_posted.provider_post_response_bytes IS DISTINCT FROM p_post_raw_bytes
           OR v_posted.post_reported_cost_usd_micros IS DISTINCT FROM p_post_reported_cost_micros THEN
            RAISE EXCEPTION 'paid DataForSEO immutable POST evidence conflict'
                USING ERRCODE='AV001';
        END IF;
        RETURN TRUE;
    END IF;
    INSERT INTO pipeline.dataforseo_paid_owner_posted_tasks_v2 (
        admission_id,tenant_id,provider_task_id,provider_post_response_bytes,
        provider_post_sha256,post_reported_cost_usd_micros)
    VALUES (a.admission_id,a.tenant_id,p_provider_task_id,p_post_raw_bytes,
        encode(public.digest(p_post_raw_bytes,'sha256'),'hex'),p_post_reported_cost_micros);
    RETURN TRUE;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.guard_dataforseo_paid_owner_admission_v2()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE
    g RECORD;
    approval RECORD;
BEGIN
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'paid DataForSEO admission requires READ COMMITTED' USING ERRCODE='AV001';
    END IF;
    IF TG_OP='DELETE' THEN
        RAISE EXCEPTION 'paid DataForSEO admission cannot be deleted' USING ERRCODE='AV001';
    END IF;
    IF TG_OP='UPDATE' THEN
        IF OLD.issued_by<>session_user
           OR pipeline.current_session_tenant_v1() IS DISTINCT FROM OLD.tenant_id
           OR OLD.revoked_at IS NOT NULL OR NEW.revoked_at IS NULL
           OR (to_jsonb(NEW)-'revoked_at') IS DISTINCT FROM (to_jsonb(OLD)-'revoked_at') THEN
            RAISE EXCEPTION 'paid DataForSEO only permits issuer-owned revocation'
                USING ERRCODE='AV001';
        END IF;
        PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||OLD.run_id::text,0));
        PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||OLD.run_id::text,0));
        NEW.revoked_at:=clock_timestamp();
        RETURN NEW;
    END IF;
    IF NEW.issued_by<>session_user
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM NEW.tenant_id
       OR NEW.revoked_at IS NOT NULL
       OR has_table_privilege(session_user,'pipeline.operation_dag_business_runs_v1','INSERT')
       OR has_table_privilege(session_user,'pipeline.operation_dag_run_governance_v2','INSERT')
       OR has_table_privilege(session_user,'pipeline.operation_dag_one_step_request_grants_v1','INSERT')
       OR EXISTS (SELECT 1 FROM pg_roles r WHERE r.rolname=session_user
                  AND (r.rolsuper OR r.rolbypassrls OR r.rolcreaterole
                       OR r.rolcreatedb OR r.rolreplication)) THEN
        RAISE EXCEPTION 'untrusted paid DataForSEO issuer or tenant' USING ERRCODE='AV001';
    END IF;

    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||NEW.run_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||NEW.run_id::text,0));

    SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1
        WHERE request_id=NEW.grant_request_id AND run_id=NEW.run_id FOR SHARE;
    IF NOT FOUND OR g.tenant_id IS DISTINCT FROM NEW.tenant_id
       OR g.context_key IS DISTINCT FROM NEW.context_key
       OR g.operation_revision IS DISTINCT FROM 1
       OR NEW.operation_id IS DISTINCT FROM g.operation_id || '@' || g.operation_revision::text
       OR g.operation_id NOT IN ('dataforseo.google_organic.search',
           'dataforseo.keyword_ideas.discover','dataforseo.keyword_metrics.query')
       OR g.plan_hash IS DISTINCT FROM NEW.plan_hash
       OR g.parent_workflow_id IS DISTINCT FROM NEW.parent_workflow_id
       OR g.state<>'start_confirmed' OR g.revoked_at IS NOT NULL
       OR g.expires_at<=clock_timestamp()
       OR g.issued_by=session_user OR g.reserved_by=session_user
       OR g.limits->>'currency_code'<>'USD'
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric IS DISTINCT FROM 1
       OR (g.limits->>'max_charge_minor_units')::numeric * 10000
             < NEW.max_cost_usd_micros::numeric
       OR g.expected_start->'command_hashes'->>NEW.operation_instance
            IS DISTINCT FROM NEW.command_hash THEN
        RAISE EXCEPTION 'paid DataForSEO requires exact unused one-step USD grant'
            USING ERRCODE='AV001';
    END IF;
    -- Demand accepts only the one approved external DTO identical to the
    -- command bytes, never an implicit source or another operation's grant.
    IF NEW.operation_id IN ('dataforseo.keyword_ideas.discover@1',
                            'dataforseo.keyword_metrics.query@1')
       AND NOT (
          (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
          AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=1
          AND EXISTS (
              SELECT 1 FROM jsonb_each_text(g.expected_start->'source_payload_hashes') src
               WHERE src.value=NEW.command_hash
          )
       ) THEN
        RAISE EXCEPTION 'paid demand requires exact approved query' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO approval FROM pipeline.operation_dag_one_step_request_approvals_v1
        WHERE authorization_event_id=g.authorization_event_id FOR SHARE;
    IF NOT FOUND OR approval.tenant_id IS DISTINCT FROM NEW.tenant_id
       OR approval.run_id IS DISTINCT FROM NEW.run_id
       OR approval.principal_id IS DISTINCT FROM g.principal_id
       OR approval.policy_id IS DISTINCT FROM g.policy_id
       OR approval.request_id IS DISTINCT FROM g.request_id
       OR approval.context_key IS DISTINCT FROM g.context_key
       OR approval.operation_id IS DISTINCT FROM g.operation_id
       OR approval.operation_revision IS DISTINCT FROM g.operation_revision
       OR approval.plan_hash IS DISTINCT FROM g.plan_hash
       OR approval.expected_start IS DISTINCT FROM g.expected_start
       OR approval.limits IS DISTINCT FROM g.limits
       OR approval.revoked_at IS NOT NULL
       OR approval.approved_by=session_user
       OR approval.expires_at<=clock_timestamp() THEN
        RAISE EXCEPTION 'paid DataForSEO user approval absent or invalid' USING ERRCODE='AV001';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
        WHERE b.run_id=NEW.run_id AND b.tenant_id=NEW.tenant_id
          AND b.context_key=NEW.context_key AND b.plan_hash=NEW.plan_hash
          AND b.revoked_at IS NULL AND b.expires_at>clock_timestamp()
    ) OR NOT pipeline.operation_dag_governance_matches_v2(
        NEW.run_id,NEW.tenant_id,NEW.context_key,
        NEW.parent_workflow_id,NEW.parent_workflow_run_id,
        NEW.plan_hash,NEW.parent_sha256,TRUE) THEN
        RAISE EXCEPTION 'paid DataForSEO requires independent live V2 History authority'
            USING ERRCODE='AV001';
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.begin_dataforseo_paid_owner_v2(
    p_admission_id UUID,p_command_bytes BYTEA,p_dispatch_key TEXT,
    p_max_cost_micros BIGINT
) RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE a RECORD;g RECORD;approval RECORD;v_run_id UUID;v_attempt RECORD;v_posted RECORD;v_receipt RECORD;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR has_table_privilege(session_user,'pipeline.dataforseo_paid_owner_admissions_v2','INSERT') THEN
        RAISE EXCEPTION 'paid DataForSEO first-attempt identity denied' USING ERRCODE='AV001';
    END IF;
    SELECT run_id INTO v_run_id FROM pipeline.dataforseo_paid_owner_admissions_v2
        WHERE admission_id=p_admission_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'paid DataForSEO admission absent' USING ERRCODE='AV001';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||v_run_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||v_run_id::text,0));
    SELECT * INTO a FROM pipeline.dataforseo_paid_owner_admissions_v2
        WHERE admission_id=p_admission_id FOR UPDATE;
    IF NOT FOUND OR a.run_id IS DISTINCT FROM v_run_id
       OR a.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR a.issued_by=session_user OR a.provider_mode<>'paid'
       OR a.command_bytes IS DISTINCT FROM p_command_bytes
       OR a.dispatch_execution_key IS DISTINCT FROM p_dispatch_key
       OR a.max_cost_usd_micros IS DISTINCT FROM p_max_cost_micros
       OR a.command_sha256<>encode(public.digest(p_command_bytes,'sha256'),'hex') THEN
        RAISE EXCEPTION 'paid DataForSEO exact command denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO v_attempt FROM pipeline.dataforseo_paid_owner_attempts_v2
        WHERE admission_id=p_admission_id FOR UPDATE;
    IF FOUND THEN
        SELECT * INTO v_receipt FROM pipeline.dataforseo_paid_owner_receipts_v2
            WHERE admission_id=p_admission_id;
        IF FOUND THEN
            IF v_receipt.tenant_id IS DISTINCT FROM a.tenant_id
               OR v_receipt.command_sha256 IS DISTINCT FROM a.command_sha256
               OR v_receipt.dispatch_execution_key IS DISTINCT FROM a.dispatch_execution_key
               OR v_receipt.actual_cost_usd_micros>a.max_cost_usd_micros
               OR NOT EXISTS (SELECT 1 FROM pipeline.dataforseo_paid_owner_posted_tasks_v2 pt
                   WHERE pt.admission_id=a.admission_id AND pt.tenant_id=a.tenant_id
                     AND pt.provider_task_id=v_receipt.provider_task_id) THEN
                RAISE EXCEPTION 'paid DataForSEO confirmed result mismatch' USING ERRCODE='AV001';
            END IF;
            RETURN 'confirmed';
        END IF;
        SELECT * INTO v_posted FROM pipeline.dataforseo_paid_owner_posted_tasks_v2
            WHERE admission_id=p_admission_id;
        IF FOUND THEN
            IF v_posted.tenant_id IS DISTINCT FROM a.tenant_id THEN
                RAISE EXCEPTION 'paid DataForSEO posted task mismatch' USING ERRCODE='AV001';
            END IF;
            RETURN 'posted'; -- GET/readback only, NEVER repeat POST
        END IF;
        RETURN 'uncertain'; -- network may have charged; NEVER repeat POST
    END IF;
    IF EXISTS (SELECT 1 FROM pipeline.dataforseo_paid_owner_receipts_v2
               WHERE admission_id=p_admission_id) THEN
        RAISE EXCEPTION 'paid receipt without first attempt' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1
        WHERE request_id=a.grant_request_id FOR SHARE;
    IF NOT FOUND OR g.run_id IS DISTINCT FROM a.run_id
       OR g.tenant_id IS DISTINCT FROM a.tenant_id
       OR a.operation_id IS DISTINCT FROM g.operation_id || '@' || g.operation_revision::text
       OR g.state<>'start_confirmed' OR g.revoked_at IS NOT NULL
       OR g.expires_at<=clock_timestamp() OR a.revoked_at IS NOT NULL
       OR a.expires_at<=clock_timestamp()
       OR NOT pipeline.operation_dag_governance_matches_v2(
            a.run_id,a.tenant_id,a.context_key,a.parent_workflow_id,
            a.parent_workflow_run_id,a.plan_hash,a.parent_sha256,TRUE) THEN
        RAISE EXCEPTION 'paid DataForSEO first POST lacks active grant and History'
            USING ERRCODE='AV001';
    END IF;
    -- Approval may be independently revoked after admission issuance.
    -- Only a new POST needs fresh authority; durable posted/confirmed reads
    -- above never create another paid effect.
    SELECT * INTO approval FROM pipeline.operation_dag_one_step_request_approvals_v1
        WHERE authorization_event_id=g.authorization_event_id FOR SHARE;
    IF NOT FOUND OR approval.approved_by IN (session_user,g.issued_by,g.reserved_by)
       OR approval.request_id IS DISTINCT FROM g.request_id
       OR approval.run_id IS DISTINCT FROM g.run_id
       OR approval.tenant_id IS DISTINCT FROM g.tenant_id
       OR approval.context_key IS DISTINCT FROM g.context_key
       OR approval.principal_id IS DISTINCT FROM g.principal_id
       OR approval.policy_id IS DISTINCT FROM g.policy_id
       OR approval.operation_id IS DISTINCT FROM g.operation_id
       OR approval.operation_revision IS DISTINCT FROM g.operation_revision
       OR approval.plan_hash IS DISTINCT FROM g.plan_hash
       OR approval.expected_start IS DISTINCT FROM g.expected_start
       OR approval.limits IS DISTINCT FROM g.limits
       OR approval.revoked_at IS NOT NULL OR approval.expires_at<=clock_timestamp()
    THEN RAISE EXCEPTION 'paid DataForSEO approval no longer active' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.dataforseo_paid_owner_attempts_v2(admission_id,tenant_id)
        VALUES(a.admission_id,a.tenant_id);
    RETURN 'started'; -- COMMIT required BEFORE provider POST
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.confirm_dataforseo_paid_owner_v2(
    p_admission_id UUID,p_command_bytes BYTEA,p_dispatch_key TEXT,
    p_provider_task_id TEXT,p_provider_result_raw_bytes BYTEA,
    p_output_bytes BYTEA,p_receipt_bytes BYTEA,p_actual_cost_micros BIGINT
) RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE a RECORD;v_posted RECORD;v_receipt RECORD;
BEGIN
    SELECT * INTO a FROM pipeline.dataforseo_paid_owner_admissions_v2
        WHERE admission_id=p_admission_id FOR UPDATE;
    IF NOT FOUND OR a.tenant_id IS DISTINCT FROM pipeline.current_session_tenant_v1()
       OR a.issued_by=session_user OR a.provider_mode<>'paid'
       OR a.command_bytes IS DISTINCT FROM p_command_bytes
       OR a.dispatch_execution_key IS DISTINCT FROM p_dispatch_key
       OR a.command_sha256<>encode(public.digest(p_command_bytes,'sha256'),'hex')
       OR p_actual_cost_micros IS NULL
       OR p_actual_cost_micros NOT BETWEEN 0 AND a.max_cost_usd_micros
       OR octet_length(p_provider_result_raw_bytes) NOT BETWEEN 1 AND 134217728
       OR (a.operation_id='dataforseo.google_organic.search@2'
           AND octet_length(p_provider_result_raw_bytes)>4194304)
       OR octet_length(p_output_bytes) NOT BETWEEN 1 AND 524288
       OR octet_length(p_receipt_bytes) NOT BETWEEN 1 AND 524288
       OR NOT EXISTS (SELECT 1 FROM pipeline.dataforseo_paid_owner_attempts_v2 at
           WHERE at.admission_id=a.admission_id AND at.tenant_id=a.tenant_id) THEN
        RAISE EXCEPTION 'paid DataForSEO receipt admission/budget denied' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO v_posted FROM pipeline.dataforseo_paid_owner_posted_tasks_v2
        WHERE admission_id=a.admission_id FOR UPDATE;
    IF NOT FOUND OR v_posted.tenant_id IS DISTINCT FROM a.tenant_id
       OR v_posted.provider_task_id IS DISTINCT FROM p_provider_task_id
       OR v_posted.post_reported_cost_usd_micros>a.max_cost_usd_micros
       OR p_actual_cost_micros<v_posted.post_reported_cost_usd_micros THEN
        RAISE EXCEPTION 'paid DataForSEO POST task or spend cap mismatch' USING ERRCODE='AV001';
    END IF;
    SELECT * INTO v_receipt FROM pipeline.dataforseo_paid_owner_receipts_v2
        WHERE admission_id=a.admission_id;
    IF FOUND THEN
        IF v_receipt.tenant_id IS DISTINCT FROM a.tenant_id
           OR v_receipt.command_sha256 IS DISTINCT FROM a.command_sha256
           OR v_receipt.dispatch_execution_key IS DISTINCT FROM a.dispatch_execution_key
           OR v_receipt.provider_task_id IS DISTINCT FROM p_provider_task_id
           OR v_receipt.provider_result_raw_bytes IS DISTINCT FROM p_provider_result_raw_bytes
           OR v_receipt.output_bytes IS DISTINCT FROM p_output_bytes
           OR v_receipt.receipt_bytes IS DISTINCT FROM p_receipt_bytes
           OR v_receipt.actual_cost_usd_micros IS DISTINCT FROM p_actual_cost_micros THEN
            RAISE EXCEPTION 'paid DataForSEO confirmed receipt mutation denied'
                USING ERRCODE='AV001';
        END IF;
        RETURN TRUE;
    END IF;
    INSERT INTO pipeline.dataforseo_paid_owner_receipts_v2 (
        admission_id,tenant_id,command_sha256,dispatch_execution_key,
        provider_task_id,actual_cost_usd_micros,provider_result_raw_bytes,
        output_bytes,receipt_bytes,provider_result_sha256,output_sha256,receipt_sha256)
    VALUES(a.admission_id,a.tenant_id,a.command_sha256,a.dispatch_execution_key,
        p_provider_task_id,p_actual_cost_micros,p_provider_result_raw_bytes,
        p_output_bytes,p_receipt_bytes,
        encode(public.digest(p_provider_result_raw_bytes,'sha256'),'hex'),
        encode(public.digest(p_output_bytes,'sha256'),'hex'),
        encode(public.digest(p_receipt_bytes,'sha256'),'hex'));
    RETURN TRUE;
END;
$$;

-- A shared ledger must not make demand evidence acceptable as SERP evidence.
CREATE OR REPLACE FUNCTION serp.guard_native_serp_snapshot_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    IF TG_OP='TRUNCATE' THEN
        IF EXISTS(SELECT 1 FROM pipeline.serp_snapshot_receipts_v1) THEN
            RAISE EXCEPTION 'native SERP snapshots cannot be truncated' USING ERRCODE='AV001';
        END IF;
        RETURN NULL;
    END IF;
    IF TG_OP<>'INSERT' AND OLD.job_id LIKE 'native-serp:%' THEN
        RAISE EXCEPTION 'native SERP snapshot is immutable' USING ERRCODE='AV001';
    END IF;
    IF TG_OP<>'DELETE' AND NEW.job_id LIKE 'native-serp:%' THEN
        IF TG_OP<>'INSERT' OR NOT EXISTS(
            SELECT 1 FROM pipeline.serp_snapshot_receipts_v1 r
            JOIN pipeline.dataforseo_paid_owner_receipts_v2 src
                ON src.admission_id=r.source_admission_id
            JOIN pipeline.dataforseo_paid_owner_admissions_v2 a
                ON a.admission_id=src.admission_id
            WHERE r.raw_run_id=NEW.run_id AND r.job_id=NEW.job_id
              AND r.recorded_by=session_user
              AND a.operation_id='dataforseo.google_organic.search@2'
              AND NEW.raw_result=convert_from(src.output_bytes,'UTF8')::jsonb
              AND NEW.query=convert_from(a.command_bytes,'UTF8')::jsonb->>'keyword'
              AND NEW.recorded_at=src.committed_at
        ) THEN
            RAISE EXCEPTION 'native SERP insert lacks exact source receipt' USING ERRCODE='AV001';
        END IF;
    END IF;
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.persist_serp_snapshot_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_parent BYTEA,p_discovery BYTEA)
RETURNS TABLE(snapshot_id UUID,source_run_id UUID,source_dispatch_key TEXT,
    source_admission_id UUID,query TEXT,provider_task_id TEXT,device TEXT,os TEXT,
    discovery_sha256 TEXT,organic_result_count INTEGER)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;b RECORD;c RECORD;prior RECORD;
    v_parent JSONB;v_node JSONB;v_artifact TEXT;v_discovery JSONB;v_command JSONB;
    v_hash TEXT;v_job TEXT;v_id UUID;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_discovery IS NULL OR octet_length(p_discovery) NOT BETWEEN 1 AND 524288
       OR EXISTS (
           SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE (n.nspname,t.relname) IN (
               ('pipeline','serp_snapshot_receipts_v1'),
               ('serp','raw_snapshots'),
               ('pipeline','dataforseo_paid_owner_admissions_v2'),
               ('pipeline','dataforseo_paid_owner_receipts_v2'),
               ('pipeline','operation_dag_business_runs_v1'),
               ('pipeline','operation_dag_run_governance_v2'))
             AND (has_any_column_privilege(session_user,t.oid,'INSERT')
               OR has_any_column_privilege(session_user,t.oid,'UPDATE')
               OR has_table_privilege(session_user,t.oid,'DELETE')
               OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'SERP snapshot owner identity denied' USING ERRCODE='AV001'; END IF;

    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_discovery:=convert_from(p_discovery,'UTF8')::jsonb;
    v_hash:=encode(public.digest(p_discovery,'sha256'),'hex');
    IF v_discovery->>'source_status' IS DISTINCT FROM 'serp_discovery_only'
       OR v_discovery->>'schema_revision' IS DISTINCT FROM '2'
       OR jsonb_typeof(v_discovery->'target') IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_discovery->'target'))<>2
       OR NOT ((v_discovery#>>'{target,device}'='desktop' AND v_discovery#>>'{target,os}' IN ('windows','macos'))
            OR (v_discovery#>>'{target,device}'='mobile' AND v_discovery#>>'{target,os}' IN ('android','ios')))
       OR jsonb_typeof(v_discovery->'organic_results') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'SERP discovery fixture or malformed result denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2 h
        WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'SERP snapshot governance pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 br WHERE br.run_id=p_run;
    SELECT * INTO prior FROM pipeline.serp_snapshot_receipts_v1 r
        WHERE r.run_id=p_run AND r.instance_id=p_instance;
    IF g.issued_by=session_user OR b.issued_by=session_user OR g.issued_by=b.issued_by
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,
            encode(public.digest(p_parent,'sha256'),'hex'),prior.snapshot_id IS NULL)
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR ((v_parent #> '{plan,allowed_effects}') @> '["postgres.serp_snapshot.persist"]'::jsonb) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'SERP snapshot governance denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node #>> '{inputs,discovery,artifact}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"seo.serp_snapshot.persist","revision":2}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["postgres.serp_snapshot.persist"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('discovery',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"dataforseo.google_organic.discovery","revision":2}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_discovery,i) FROM generate_series(0,octet_length(p_discovery)-1) i))
    THEN RAISE EXCEPTION 'SERP snapshot exact input denied' USING ERRCODE='AV001'; END IF;

    -- The complete bytes, not a caller task ID or digest alone, identify the
    -- independently committed paid result. Ambiguous source identity fails.
    SELECT a.admission_id,a.run_id,a.dispatch_execution_key,a.command_bytes,
           r.provider_task_id,r.actual_cost_usd_micros,r.committed_at,
           count(*) OVER () AS match_count
      INTO c
      FROM pipeline.dataforseo_paid_owner_receipts_v2 r
      JOIN pipeline.dataforseo_paid_owner_admissions_v2 a USING(admission_id)
     WHERE r.tenant_id=p_tenant AND a.tenant_id=p_tenant AND a.context_key=g.context_key
       AND a.run_id<>p_run AND a.issued_by<>session_user
       AND a.operation_id='dataforseo.google_organic.search@2'
       AND r.output_sha256=v_hash AND r.output_bytes=p_discovery
       AND r.dispatch_execution_key=a.dispatch_execution_key
     LIMIT 1;
    IF NOT FOUND OR c.match_count<>1 THEN
        RAISE EXCEPTION 'SERP confirmed source not uniquely found' USING ERRCODE='AV001';
    END IF;
    v_command:=convert_from(c.command_bytes,'UTF8')::jsonb;
    IF v_command #>> '{scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_command #>> '{scope,run_id}' IS DISTINCT FROM c.run_id::text
       OR v_command->>'schema_revision' IS DISTINCT FROM '2'
       OR coalesce(btrim(v_command->>'keyword'),'')=''
       OR jsonb_typeof(v_command->'target') IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_command->'target'))<>2
       OR v_command#>>'{target,device}' IS DISTINCT FROM v_discovery#>>'{target,device}'
       OR v_command#>>'{target,os}' IS DISTINCT FROM v_discovery#>>'{target,os}'
       OR v_discovery->>'provider_task_id' IS DISTINCT FROM c.provider_task_id
       OR v_discovery->>'provider_reported_cost_usd_micros' IS DISTINCT FROM c.actual_cost_usd_micros::text
    THEN RAISE EXCEPTION 'SERP confirmed source command mismatch' USING ERRCODE='AV001'; END IF;
    v_job:='native-serp:'||c.dispatch_execution_key;
    IF prior.snapshot_id IS NOT NULL THEN
        IF prior.recorded_by<>session_user OR prior.tenant_id<>p_tenant
           OR prior.context_key<>g.context_key OR prior.parent_run<>p_parent_run
           OR prior.source_admission_id<>c.admission_id OR prior.discovery_sha256<>v_hash
           OR prior.job_id<>v_job
           OR prior.device IS DISTINCT FROM v_command#>>'{target,device}'
           OR prior.os IS DISTINCT FROM v_command#>>'{target,os}'
        THEN RAISE EXCEPTION 'SERP snapshot replay mismatch' USING ERRCODE='AV001'; END IF;
        v_id:=prior.snapshot_id;
    ELSE
        INSERT INTO pipeline.serp_snapshot_receipts_v1(
            run_id,raw_run_id,instance_id,tenant_id,context_key,parent_run,
            source_admission_id,source_dispatch_key,device,os,discovery_sha256,job_id)
        VALUES(p_run,p_run::text,p_instance,p_tenant,g.context_key,p_parent_run,
            c.admission_id,c.dispatch_execution_key,v_command#>>'{target,device}',v_command#>>'{target,os}',v_hash,v_job)
        RETURNING pipeline.serp_snapshot_receipts_v1.snapshot_id INTO v_id;
        INSERT INTO serp.raw_snapshots(run_id,job_id,query,recorded_at,raw_result)
        VALUES(p_run::text,v_job,v_command->>'keyword',c.committed_at,v_discovery);
    END IF;
    RETURN QUERY SELECT v_id,c.run_id,c.dispatch_execution_key,c.admission_id,
        v_command->>'keyword',c.provider_task_id,v_command#>>'{target,device}',v_command#>>'{target,os}',v_hash,
        jsonb_array_length(v_discovery->'organic_results');
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.read_serp_snapshot_source_v1(p_snapshot UUID)
RETURNS TABLE(source_parent_id TEXT,source_parent_run TEXT,source_child_id TEXT,
    source_child_run TEXT,source_instance TEXT,parent_sha256 TEXT,command_bytes BYTEA,
    receipt_bytes BYTEA,output_bytes BYTEA,source_input_hash TEXT,provider_result_raw_bytes BYTEA)
LANGUAGE sql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
    SELECT a.parent_workflow_id,a.parent_workflow_run_id,a.child_workflow_id,
        a.child_workflow_run_id,a.operation_instance,a.parent_sha256,a.command_bytes,
        r.receipt_bytes,r.output_bytes,a.input_hash,r.provider_result_raw_bytes
    FROM pipeline.serp_snapshot_receipts_v1 s
    JOIN pipeline.dataforseo_paid_owner_admissions_v2 a ON a.admission_id=s.source_admission_id
    JOIN pipeline.dataforseo_paid_owner_receipts_v2 r ON r.admission_id=a.admission_id
    WHERE s.snapshot_id=p_snapshot AND s.recorded_by=session_user
      AND s.tenant_id=pipeline.current_session_tenant_v1()
      AND a.tenant_id=s.tenant_id AND a.context_key=s.context_key
      AND a.operation_id='dataforseo.google_organic.search@2'
      AND r.tenant_id=s.tenant_id
      AND r.output_sha256=s.discovery_sha256
      AND r.dispatch_execution_key=s.source_dispatch_key
      AND r.command_sha256=a.command_sha256
      AND pipeline.one_step_is_separate_login_v1()
$$;

COMMIT;
