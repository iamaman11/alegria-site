-- Private immutable evidence reader shared by both authorized entrypoints.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.dataforseo_paid_evidence_rows_v1(
    p_admission UUID,p_command BYTEA,p_dispatch TEXT
) RETURNS TABLE(
    task_id TEXT,post_raw BYTEA,post_cost BIGINT,
    result_raw BYTEA,output_bytes BYTEA,receipt_bytes BYTEA,actual_cost BIGINT
) LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT pt.provider_task_id,pt.provider_post_response_bytes,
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
      AND a.provider_mode='paid'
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
$$;
REVOKE ALL ON FUNCTION pipeline.dataforseo_paid_evidence_rows_v1(UUID,BYTEA,TEXT) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.read_dataforseo_paid_evidence_v2(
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
    RETURN QUERY SELECT * FROM pipeline.dataforseo_paid_evidence_rows_v1(
        p_admission,p_command,p_dispatch);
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

-- Exact installed Start and Child identity. No admission, attempt or provider
-- transport is reachable from this read-only authorization.
CREATE FUNCTION pipeline.read_dataforseo_installed_archive_v1(
    p_run UUID,p_context TEXT,p_principal TEXT,p_parent BYTEA,
    p_parent_run TEXT,p_child_run TEXT,p_child BYTEA,p_instance TEXT,
    p_admission UUID,p_command BYTEA,p_dispatch TEXT
) RETURNS TABLE(
    task_id TEXT,post_raw BYTEA,post_cost BIGINT,
    result_raw BYTEA,output_bytes BYTEA,receipt_bytes BYTEA,actual_cost BIGINT
) LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_child IS NULL OR octet_length(p_child) NOT BETWEEN 1 AND 8388608
       OR p_command IS NULL OR octet_length(p_command) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_parent_run IS NULL OR p_child_run IS NULL OR p_instance IS NULL
       OR pipeline.verify_site_architect_local_start_v1(
           p_run,p_context,p_principal,p_parent) IS DISTINCT FROM TRUE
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
       OR NOT EXISTS (
           SELECT 1 FROM pipeline.dataforseo_paid_owner_admissions_v2 a
           WHERE a.admission_id=p_admission AND a.run_id=p_run
             AND a.tenant_id=v_tenant AND a.context_key=p_context
             AND a.issued_by=session_user AND a.grant_request_id IS NULL
             AND a.provider_mode='paid'
             AND a.operation_id IN ('dataforseo.competitor_domains.discover@1',
                 'dataforseo.keyword_ideas.discover@1','dataforseo.keyword_metrics.query@1')
             AND a.operation_instance=p_instance
             AND a.parent_workflow_run_id=p_parent_run
             AND a.child_workflow_run_id=p_child_run
             AND a.parent_sha256=encode(public.digest(p_parent,'sha256'),'hex')
             AND a.child_sha256=encode(public.digest(p_child,'sha256'),'hex')
             AND a.command_bytes=p_command AND a.dispatch_execution_key=p_dispatch
             AND a.command_sha256=encode(public.digest(p_command,'sha256'),'hex')
       )
    THEN RAISE EXCEPTION 'DataForSEO installed archive unavailable' USING ERRCODE='AV001'; END IF;
    RETURN QUERY SELECT * FROM pipeline.dataforseo_paid_evidence_rows_v1(
        p_admission,p_command,p_dispatch) e WHERE e.receipt_bytes IS NOT NULL;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'DataForSEO confirmed archive unavailable' USING ERRCODE='AV001';
    END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_dataforseo_installed_archive_v1(
    UUID,TEXT,TEXT,BYTEA,TEXT,TEXT,BYTEA,TEXT,UUID,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
