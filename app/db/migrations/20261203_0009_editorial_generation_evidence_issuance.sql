-- Bind independently observed evidence and an exact model quote to the
-- existing single-send admission. No new table, provider credential,
-- approval authority or generic orchestration mechanism.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.editorial_generation_admissions_v1
    ADD COLUMN evidence_observation JSONB,
    ADD CONSTRAINT editorial_generation_evidence_shape_v1 CHECK (
        evidence_observation IS NULL OR
        (jsonb_typeof(evidence_observation)='object'
         AND octet_length(evidence_observation::text)<=524288));

-- No historical quote is promoted into an authenticated evidence record.
-- An old row may be read for forensic/receipt replay, but cannot obtain
-- a new send permit. A new row must be issued through the guarded function.
CREATE FUNCTION pipeline.read_editorial_generation_issuance_v1(p_grant UUID)
RETURNS TABLE(run_id UUID,tenant_id TEXT,context_key TEXT,instance_id TEXT,
    artifact_id TEXT,source_hash TEXT,command_hash TEXT)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;a RECORD;b RECORD;
BEGIN
    SELECT x.* INTO STRICT g FROM pipeline.operation_dag_one_step_request_grants_v1 x
      WHERE x.request_id=p_grant AND x.tenant_id=pipeline.current_session_tenant_v1();
    PERFORM pipeline.assert_truth_source_observer_v1(g.tenant_id,g.context_key);
    SELECT * INTO STRICT a FROM pipeline.operation_dag_one_step_request_approvals_v1
      WHERE authorization_event_id=g.authorization_event_id;
    SELECT x.* INTO STRICT b FROM pipeline.operation_dag_business_runs_v1 x
      WHERE x.run_id=g.run_id;
    IF NOT pipeline.one_step_is_separate_login_v1()
       OR g.operation_id<>'editorial.draft.generate' OR g.operation_revision<>1
       OR g.state<>'unclaimed' OR g.revoked_at IS NOT NULL OR a.revoked_at IS NOT NULL OR b.revoked_at IS NOT NULL
       OR least(g.expires_at,a.expires_at,b.expires_at)<=statement_timestamp()+interval '90 seconds'
       OR g.issued_by=session_user OR a.approved_by=session_user OR b.issued_by=session_user
       OR g.tenant_id IS DISTINCT FROM a.tenant_id OR g.tenant_id IS DISTINCT FROM b.tenant_id
       OR g.context_key IS DISTINCT FROM a.context_key OR g.context_key IS DISTINCT FROM b.context_key
       OR g.run_id IS DISTINCT FROM a.run_id OR g.request_id IS DISTINCT FROM a.request_id
       OR g.plan_hash IS DISTINCT FROM a.plan_hash OR g.plan_hash IS DISTINCT FROM b.plan_hash
       OR g.expected_start IS DISTINCT FROM a.expected_start OR g.limits IS DISTINCT FROM a.limits
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric<>1
       OR g.limits->>'currency_code'<>'USD'
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))<>1
       OR has_function_privilege(session_user,
          'pipeline.confirm_truth_source_policy_v1(text,text,text,text)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.revoke_truth_source_policy_v1(text,text,uuid)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint)','EXECUTE')
    THEN RAISE EXCEPTION 'independent editorial issuance identity denied' USING ERRCODE='AV001'; END IF;
    RETURN QUERY SELECT g.run_id,g.tenant_id,g.context_key,cmd.key,src.key,src.value,cmd.value
      FROM jsonb_each_text(g.expected_start->'command_hashes') cmd
      CROSS JOIN jsonb_each_text(g.expected_start->'source_payload_hashes') src;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_editorial_generation_issuance_v1(UUID) FROM PUBLIC;

CREATE FUNCTION pipeline.editorial_generation_evidence_matches_v1(
    p_tenant TEXT,p_context TEXT,p_source BYTEA,p_observation JSONB)
RETURNS BOOLEAN LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE src JSONB;v_brief JSONB;v_current JSONB;v_support JSONB;v_links JSONB;
BEGIN
    IF p_observation IS NULL OR jsonb_typeof(p_observation)<>'object'
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288 THEN RETURN FALSE; END IF;
    src:=convert_from(p_source,'UTF8')::jsonb;
    v_brief:=src #> '{assembly,brief}';
    IF COALESCE(src->>'truth_snapshot_ref','') !~ '^editorial-evidence-v1:[0-9a-f]{64}$'
       OR jsonb_typeof(src #> '{assembly,candidate_support}') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_brief->'required_link_targets') IS DISTINCT FROM 'array'
       OR p_observation->>'tenant_id' IS DISTINCT FROM p_tenant
       OR p_observation->>'context_key' IS DISTINCT FROM p_context
       OR p_observation->>'locale' IS DISTINCT FROM v_brief->>'locale'
       OR p_observation->>'page_node_key' IS DISTINCT FROM v_brief->>'page_node_key'
       OR p_observation->>'target_audience' IS DISTINCT FROM v_brief->>'target_audience'
    THEN RETURN FALSE; END IF;
    v_current:=pipeline.editorial_evidence_rows_v1(p_tenant,p_context,
        v_brief->>'page_node_key',v_brief->>'target_audience');
    IF v_current IS DISTINCT FROM p_observation THEN RETURN FALSE; END IF;
    SELECT COALESCE(jsonb_agg(x->'support'),'[]'::jsonb) INTO v_support
        FROM jsonb_array_elements(v_current->'support') x;
    SELECT COALESCE(jsonb_agg(x->'target_page_key'),'[]'::jsonb) INTO v_links
        FROM jsonb_array_elements(v_current->'required_links') x;
    -- The Rust issuer binds the canonical BLAKE3 observation reference and
    -- exact typed request. SQL independently rejects altered source facts or
    -- links even if the caller of the issuer function bypasses Rust.
    RETURN COALESCE(NOT EXISTS (
        SELECT 1 FROM jsonb_array_elements(src #> '{assembly,candidate_support}') requested
        WHERE NOT EXISTS (SELECT 1 FROM jsonb_array_elements(v_support) actual WHERE actual=requested))
        AND v_links @> (v_brief->'required_link_targets')
        AND (v_brief->'required_link_targets') @> v_links
        AND jsonb_array_length(v_links)=jsonb_array_length(v_brief->'required_link_targets'),FALSE);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.editorial_generation_evidence_matches_v1(TEXT,TEXT,BYTEA,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.guard_editorial_generation_evidence_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE e RECORD;g RECORD;
BEGIN
    IF TG_TABLE_NAME='editorial_generation_admissions_v1' THEN
        SELECT * INTO STRICT g FROM pipeline.operation_dag_one_step_request_grants_v1
          WHERE request_id=NEW.grant_id;
        -- A separately credentialed read-only LOGIN calls the function.
        -- An old directly granted INSERT must not bypass the new boundary.
        PERFORM pipeline.assert_truth_source_observer_v1(NEW.tenant_id,g.context_key);
        IF NEW.provider<>'openai' OR NEW.fixed_charge<>0
           OR NEW.input_rate<=0 OR NEW.output_rate<=0
           OR NOT pipeline.editorial_generation_evidence_matches_v1(
                NEW.tenant_id,g.context_key,NEW.source_bytes,NEW.evidence_observation)
        THEN RAISE EXCEPTION 'editorial generation evidence or tariff denied' USING ERRCODE='AV001'; END IF;
    ELSE
        SELECT * INTO STRICT e FROM pipeline.editorial_generation_admissions_v1 WHERE grant_id=NEW.grant_id;
        SELECT * INTO STRICT g FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=NEW.grant_id;
        -- Recheck the exact current observation at first preclaim, inside
        -- the existing business/grant lock transaction. Never re-send a
        -- committed attempt. This does not hold Truth rows over HTTP.
        IF NOT pipeline.editorial_generation_evidence_matches_v1(
             e.tenant_id,g.context_key,e.source_bytes,e.evidence_observation)
        THEN RAISE EXCEPTION 'editorial generation evidence changed before first send' USING ERRCODE='AV001'; END IF;
    END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_editorial_generation_evidence_v1() FROM PUBLIC;
CREATE TRIGGER editorial_generation_evidence_admission_guard
    BEFORE INSERT ON pipeline.editorial_generation_admissions_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_editorial_generation_evidence_v1();
CREATE TRIGGER editorial_generation_evidence_first_send_guard
    BEFORE INSERT ON pipeline.editorial_generation_attempts_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_editorial_generation_evidence_v1();

CREATE FUNCTION pipeline.issue_editorial_generation_admission_v1(
    p_grant UUID,p_source BYTEA,p_body BYTEA,p_prompt_hash TEXT,
    p_source_hash TEXT,p_command_hash TEXT,p_observation JSONB,p_model TEXT,
    p_max_input BIGINT,p_max_output INTEGER,p_input_rate BIGINT,p_output_rate BIGINT,p_max_cost BIGINT)
RETURNS UUID LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE i RECORD;g RECORD;a RECORD;b RECORD;v_expiry TIMESTAMPTZ;
BEGIN
    SELECT * INTO STRICT i FROM pipeline.read_editorial_generation_issuance_v1(p_grant);
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||i.run_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||p_grant::text,0));
    SELECT * INTO STRICT i FROM pipeline.read_editorial_generation_issuance_v1(p_grant);
    SELECT * INTO STRICT g FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE request_id=p_grant;
    SELECT * INTO STRICT a FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE authorization_event_id=g.authorization_event_id;
    SELECT * INTO STRICT b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=i.run_id;
    v_expiry:=least(g.expires_at,a.expires_at,b.expires_at,clock_timestamp()+interval '9 minutes');
    IF i.source_hash IS DISTINCT FROM p_source_hash OR i.command_hash IS DISTINCT FROM p_command_hash
    THEN RAISE EXCEPTION 'editorial generation sealed hashes differ' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.editorial_generation_admissions_v1
        (grant_id,run_id,tenant_id,instance_id,artifact_id,source_hash,command_hash,source_bytes,
         request_body,prompt_hash,provider,model,max_input_tokens,max_output_tokens,input_rate,
         output_rate,fixed_charge,max_cost,expires_at,evidence_observation)
        VALUES(p_grant,i.run_id,i.tenant_id,i.instance_id,i.artifact_id,p_source_hash,p_command_hash,p_source,
         p_body,p_prompt_hash,'openai',p_model,p_max_input,p_max_output,p_input_rate,p_output_rate,
         0,p_max_cost,v_expiry,p_observation);
    RETURN p_grant;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.issue_editorial_generation_admission_v1(
    UUID,BYTEA,BYTEA,TEXT,TEXT,TEXT,JSONB,TEXT,BIGINT,INTEGER,BIGINT,BIGINT,BIGINT) FROM PUBLIC;

-- Old unattested quotes may not reserve a fresh Start after this migration.
-- Retain the canonical reservation implementation and add only the exact
-- paid-generation condition to its existing row transition.
CREATE FUNCTION pipeline.guard_editorial_generation_start_evidence_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    IF OLD.state='unclaimed' AND NEW.state='reserved'
       AND NEW.operation_id='editorial.draft.generate'
       AND NOT EXISTS(SELECT 1 FROM pipeline.editorial_generation_admissions_v1 e
           WHERE e.grant_id=NEW.request_id AND e.evidence_observation IS NOT NULL)
    THEN RAISE EXCEPTION 'editorial generation Start lacks independent evidence' USING ERRCODE='AV001'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_editorial_generation_start_evidence_v1() FROM PUBLIC;
CREATE TRIGGER editorial_generation_start_evidence_guard
    BEFORE UPDATE ON pipeline.operation_dag_one_step_request_grants_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_editorial_generation_start_evidence_v1();
COMMIT;
