-- Forward-only readback for the real paid DataForSEO Activity.
-- Existing V1 fixture and V2 append-only ledger are unchanged.
BEGIN;
SET LOCAL lock_timeout='5s';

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


-- Expose only exact immutable evidence for the authenticated paid worker.
-- Recovery must reconstruct and verify typed results from the provider bytes;
-- a task ID or an opaque receipt alone is not sufficient.
CREATE FUNCTION pipeline.read_dataforseo_paid_evidence_v2(
    p_admission UUID,p_command BYTEA,p_dispatch TEXT
) RETURNS TABLE(
    task_id TEXT,post_raw BYTEA,post_cost BIGINT,
    result_raw BYTEA,output_bytes BYTEA,receipt_bytes BYTEA,actual_cost BIGINT
) LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    IF NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS NULL
       OR p_command IS NULL OR octet_length(p_command) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR EXISTS (
           SELECT 1 FROM pg_catalog.pg_class c
           JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
           WHERE n.nspname='pipeline'
             AND c.relname IN ('dataforseo_paid_owner_admissions_v2',
                 'dataforseo_paid_owner_attempts_v2','dataforseo_paid_owner_posted_tasks_v2',
                 'dataforseo_paid_owner_receipts_v2')
             AND (has_any_column_privilege(session_user,c.oid,'SELECT')
                OR has_any_column_privilege(session_user,c.oid,'INSERT')
                OR has_any_column_privilege(session_user,c.oid,'UPDATE')
                OR has_table_privilege(session_user,c.oid,'DELETE')
                OR has_table_privilege(session_user,c.oid,'TRUNCATE'))
       )
    THEN RAISE EXCEPTION 'paid DataForSEO evidence reader identity denied' USING ERRCODE='AV001'; END IF;
    IF NOT EXISTS (
        SELECT 1 FROM pipeline.dataforseo_paid_owner_admissions_v2 a
        WHERE a.admission_id=p_admission
          AND a.tenant_id=pipeline.current_session_tenant_v1()
          AND a.issued_by<>session_user AND a.provider_mode='paid'
          AND a.command_bytes=p_command AND a.dispatch_execution_key=p_dispatch
          AND a.command_sha256=encode(public.digest(p_command,'sha256'),'hex')
    ) THEN RAISE EXCEPTION 'paid DataForSEO exact admission unavailable' USING ERRCODE='AV001'; END IF;
    RETURN QUERY SELECT pt.provider_task_id,pt.provider_post_response_bytes,
        pt.post_reported_cost_usd_micros,r.provider_result_raw_bytes,r.output_bytes,
        r.receipt_bytes,r.actual_cost_usd_micros
    FROM pipeline.dataforseo_paid_owner_admissions_v2 a
    JOIN pipeline.dataforseo_paid_owner_attempts_v2 at
      ON at.admission_id=a.admission_id AND at.tenant_id=a.tenant_id
    JOIN pipeline.dataforseo_paid_owner_posted_tasks_v2 pt
      ON pt.admission_id=a.admission_id AND pt.tenant_id=a.tenant_id
    LEFT JOIN pipeline.dataforseo_paid_owner_receipts_v2 r
      ON r.admission_id=a.admission_id
    WHERE a.admission_id=p_admission
      AND a.tenant_id=pipeline.current_session_tenant_v1()
      AND a.issued_by<>session_user AND a.provider_mode='paid'
      AND a.command_bytes=p_command AND a.dispatch_execution_key=p_dispatch
      AND a.command_sha256=encode(public.digest(p_command,'sha256'),'hex')
      AND pt.provider_post_sha256=encode(public.digest(pt.provider_post_response_bytes,'sha256'),'hex')
      AND (r.admission_id IS NULL OR (
          r.tenant_id=a.tenant_id AND r.provider_task_id=pt.provider_task_id
          AND r.command_sha256=a.command_sha256 AND r.dispatch_execution_key=a.dispatch_execution_key
          AND r.actual_cost_usd_micros BETWEEN pt.post_reported_cost_usd_micros AND a.max_cost_usd_micros
          AND r.provider_result_sha256=encode(public.digest(r.provider_result_raw_bytes,'sha256'),'hex')
          AND r.output_sha256=encode(public.digest(r.output_bytes,'sha256'),'hex')
          AND r.receipt_sha256=encode(public.digest(r.receipt_bytes,'sha256'),'hex')
      ));
    IF NOT FOUND AND (
        EXISTS (SELECT 1 FROM pipeline.dataforseo_paid_owner_posted_tasks_v2
                WHERE admission_id=p_admission)
        OR EXISTS (SELECT 1 FROM pipeline.dataforseo_paid_owner_receipts_v2
                   WHERE admission_id=p_admission)
    ) THEN RAISE EXCEPTION 'paid DataForSEO immutable evidence mismatch' USING ERRCODE='AV001'; END IF;
    -- No row means only that this exact admission has no posted evidence.
    -- The durable begin routine, not this read, decides whether POST is legal.
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_dataforseo_paid_evidence_v2(UUID,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
