-- One existing durable inbox; native editorial tasks have authenticated
-- ownership. Legacy tasks retain NULL provenance and their old discriminator.
-- This is task issuance only, not the ED-02 submission admission or execution.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.manual_llm_jobs
    DROP CONSTRAINT manual_llm_jobs_operation_check,
    ADD CONSTRAINT manual_llm_jobs_operation_check
        CHECK (operation IN ('editorial_draft','truth_candidates','editorial_draft_native')),
    ADD COLUMN tenant_id TEXT,
    ADD COLUMN native_run_id UUID REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    ADD COLUMN native_context_key TEXT,
    ADD COLUMN native_issued_by NAME,
    ADD CONSTRAINT manual_editorial_native_identity_v1 CHECK (
        (operation<>'editorial_draft_native' AND tenant_id IS NULL
            AND native_run_id IS NULL AND native_context_key IS NULL AND native_issued_by IS NULL)
        OR
        (operation='editorial_draft_native' AND tenant_id IS NOT NULL
            AND length(tenant_id) BETWEEN 1 AND 128 AND tenant_id=btrim(tenant_id)
            AND native_run_id IS NOT NULL AND run_id=native_run_id::text
            AND native_context_key IS NOT NULL AND length(native_context_key) BETWEEN 1 AND 512
            AND native_context_key=btrim(native_context_key) AND native_issued_by IS NOT NULL)
    );

CREATE UNIQUE INDEX manual_editorial_native_one_page_v1
    ON pipeline.manual_llm_jobs(native_run_id,
        (input_json #>> '{request,editorial_brief,page_node_key}'))
    WHERE operation='editorial_draft_native';

ALTER TABLE pipeline.manual_llm_jobs ENABLE ROW LEVEL SECURITY;
-- Do not infer a tenant for unattributed historical work.
CREATE POLICY manual_llm_legacy_unbound_v1 ON pipeline.manual_llm_jobs
    USING (operation<>'editorial_draft_native' AND tenant_id IS NULL
        AND pipeline.current_session_tenant_v1() IS NULL)
    WITH CHECK (operation<>'editorial_draft_native' AND tenant_id IS NULL
        AND pipeline.current_session_tenant_v1() IS NULL);
CREATE POLICY manual_llm_native_tenant_read_v1 ON pipeline.manual_llm_jobs
    FOR SELECT USING (operation='editorial_draft_native'
        AND tenant_id=pipeline.current_session_tenant_v1());
-- No direct native INSERT/UPDATE policy and no new grants.

CREATE FUNCTION pipeline.guard_manual_editorial_native_task_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='DELETE' THEN
        IF OLD.operation='editorial_draft_native' THEN
            RAISE EXCEPTION 'native editorial task cannot be deleted' USING ERRCODE='AV001';
        END IF;
        RETURN OLD;
    END IF;
    IF TG_OP='UPDATE' THEN
        IF OLD.operation='editorial_draft_native' OR NEW.operation='editorial_draft_native' THEN
            RAISE EXCEPTION 'native editorial task mutation requires admitted owner'
                USING ERRCODE='AV001';
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.operation='editorial_draft_native' THEN
        -- Only a restricted LOGIN entering the private issuer function may
        -- create native tasks. The function runs as the schema/table owner.
        IF current_user=session_user
           OR current_user<>(SELECT pg_get_userbyid(relowner)
               FROM pg_class WHERE oid='pipeline.manual_llm_jobs'::regclass)
           OR pipeline.current_session_tenant_v1() IS DISTINCT FROM NEW.tenant_id
           OR NEW.native_issued_by IS DISTINCT FROM session_user
           OR NEW.job_status<>'pending' OR NEW.model_key IS NOT NULL
           OR NEW.input_sha256 IS DISTINCT FROM
                encode(public.digest(NEW.input_json::text,'sha256'),'hex')
           OR NEW.task_id IS DISTINCT FROM encode(public.digest(
                'native_editorial:' || NEW.tenant_id || ':' || NEW.run_id || ':' ||
                NEW.input_sha256,'sha256'),'hex')
        THEN
            RAISE EXCEPTION 'untrusted native editorial task insertion' USING ERRCODE='AV001';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_manual_editorial_native_task_v1() FROM PUBLIC;
CREATE TRIGGER guard_manual_editorial_native_task_v1
    BEFORE INSERT OR UPDATE OR DELETE ON pipeline.manual_llm_jobs
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_manual_editorial_native_task_v1();

-- A TRUNCATE grant bypasses RLS; inspect all rows as the table owner.
CREATE FUNCTION pipeline.guard_manual_editorial_native_truncate_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM pipeline.manual_llm_jobs WHERE operation='editorial_draft_native') THEN
        RAISE EXCEPTION 'native editorial tasks cannot be truncated' USING ERRCODE='AV001';
    END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_manual_editorial_native_truncate_v1() FROM PUBLIC;
CREATE TRIGGER guard_manual_editorial_native_truncate_v1
    BEFORE TRUNCATE ON pipeline.manual_llm_jobs FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_manual_editorial_native_truncate_v1();

-- A private task issuer is independent of the existing business-run issuer.
-- The request is untrusted content, not source verification or approval.
CREATE FUNCTION pipeline.issue_manual_editorial_task_v1(
    p_run UUID,p_context TEXT,p_plan_hash TEXT,p_input JSONB)
RETURNS TABLE(task_id TEXT,input_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    v_tenant TEXT := pipeline.current_session_tenant_v1();
    v_hash TEXT;
    v_task TEXT;
    v_page TEXT;
BEGIN
    IF v_tenant IS NULL
       OR p_run IS NULL OR p_context IS NULL OR p_plan_hash IS NULL
       OR current_setting('transaction_isolation')<>'read committed'
       OR EXISTS (SELECT 1 FROM pg_roles WHERE rolname=session_user
            AND (rolsuper OR rolbypassrls OR rolcreaterole OR rolcreatedb OR rolreplication))
       OR EXISTS (SELECT 1 FROM pg_auth_members m JOIN pg_roles r ON r.oid=m.member
            WHERE r.rolname=session_user)
       OR has_table_privilege(session_user,'pipeline.operation_dag_business_runs_v1','INSERT')
       OR has_table_privilege(session_user,'pipeline.manual_llm_jobs','INSERT')
       OR has_table_privilege(session_user,'pipeline.manual_llm_jobs','UPDATE')
       OR has_table_privilege(session_user,'pipeline.manual_llm_jobs','DELETE')
       OR has_table_privilege(session_user,'pipeline.manual_llm_jobs','TRUNCATE')
    THEN
        RAISE EXCEPTION 'untrusted manual editorial task issuer' USING ERRCODE='AV001';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|' || p_run::text,0));
    IF NOT EXISTS (
        SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
        WHERE b.run_id=p_run AND b.tenant_id=v_tenant
          AND b.context_key=p_context AND b.plan_hash=p_plan_hash
          AND b.issued_by<>session_user AND b.revoked_at IS NULL
          AND b.issued_at<=clock_timestamp() AND b.expires_at>clock_timestamp()
    ) THEN
        RAISE EXCEPTION 'manual editorial issuance requires matching live business root'
            USING ERRCODE='AV001';
    END IF;
    v_page := p_input #>> '{request,editorial_brief,page_node_key}';
    IF p_input IS NULL OR jsonb_typeof(p_input)<>'object'
       OR octet_length(p_input::text)>524288
       OR p_input->>'run_id' IS DISTINCT FROM p_run::text
       OR p_input #>> '{request,run_id}' IS DISTINCT FROM p_run::text
       OR p_input #>> '{request,output_contract}' IS DISTINCT FROM 'llm_draft_candidate@2'
       OR p_input->>'provider_policy' IS DISTINCT FROM 'chat_manual'
       OR p_input #>> '{request,provider_policy}' IS DISTINCT FROM 'chat_manual'
       OR coalesce(length(btrim(p_input #>> '{request,request_key}')),0) NOT BETWEEN 1 AND 256
       OR coalesce(length(v_page),0) NOT BETWEEN 1 AND 256 OR v_page<>btrim(v_page)
    THEN
        RAISE EXCEPTION 'invalid native editorial task envelope' USING ERRCODE='AV001';
    END IF;
    v_hash := encode(public.digest(p_input::text,'sha256'),'hex');
    v_task := encode(public.digest('native_editorial:' || v_tenant || ':' ||
        p_run::text || ':' || v_hash,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(21920,hashtext(p_run::text || ':' || v_page));
    IF EXISTS (SELECT 1 FROM pipeline.manual_llm_jobs j WHERE j.task_id=v_task
        AND j.operation='editorial_draft_native'
        AND j.tenant_id=v_tenant AND j.native_run_id=p_run
        AND j.native_context_key=p_context AND j.input_json=p_input
        AND j.job_status='pending') THEN
        RETURN QUERY SELECT v_task,v_hash;
        RETURN;
    END IF;
    IF EXISTS (SELECT 1 FROM pipeline.manual_llm_jobs j WHERE j.run_id=p_run::text
        AND j.operation='editorial_draft_native'
        AND j.input_json #>> '{request,editorial_brief,page_node_key}'=v_page) THEN
        RAISE EXCEPTION 'manual editorial page request already exists' USING ERRCODE='AV001';
    END IF;
    INSERT INTO pipeline.manual_llm_jobs
        (task_id,schema_version,run_id,operation,input_sha256,input_json,
         tenant_id,native_run_id,native_context_key,native_issued_by)
    VALUES (v_task,1,p_run::text,'editorial_draft_native',v_hash,p_input,
        v_tenant,p_run,p_context,session_user);
    RETURN QUERY SELECT v_task,v_hash;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.issue_manual_editorial_task_v1(UUID,TEXT,TEXT,JSONB) FROM PUBLIC;
COMMENT ON FUNCTION pipeline.issue_manual_editorial_task_v1(UUID,TEXT,TEXT,JSONB) IS
    'Private task issuance only; not source authentication, submission admission or Temporal execution';
COMMIT;
