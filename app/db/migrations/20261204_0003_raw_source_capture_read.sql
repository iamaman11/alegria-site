-- Read-only bridge from an independently committed Web receipt to a
-- raw-source registration operation. No archive reads, new network effects,
-- source attestation or raw writes are authorized by this function alone.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.read_raw_source_capture_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_parent BYTEA,p_source BYTEA)
RETURNS TABLE(capture_operation TEXT,capture_run_id UUID,capture_parent_run TEXT,
    capture_child_run TEXT,capture_instance TEXT,capture_result BYTEA,capture_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;b RECORD;c RECORD;
    v_parent JSONB;v_node JSONB;v_input JSONB;v_artifact TEXT;v_parent_sha TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288
       OR EXISTS (
          SELECT 1 FROM pg_catalog.pg_class rel
          JOIN pg_catalog.pg_namespace ns ON ns.oid=rel.relnamespace
          WHERE (ns.nspname,rel.relname) IN (
              ('pipeline','web_owner_attempts_v1'),
              ('pipeline','web_owner_receipts_v1'),
              ('pipeline','web_owner_policies_v1'),
              ('pipeline','operation_dag_business_runs_v1'),
              ('pipeline','operation_dag_run_governance_v2'),
              ('pipeline','operation_dag_external_source_attestations_v1'),
              ('pipeline','operation_dag_one_step_request_grants_v1'),
              ('pipeline','operation_dag_one_step_request_approvals_v1'))
            AND (has_any_column_privilege(session_user,rel.oid,'INSERT')
              OR has_any_column_privilege(session_user,rel.oid,'UPDATE')
              OR has_table_privilege(session_user,rel.oid,'DELETE')
              OR has_table_privilege(session_user,rel.oid,'TRUNCATE')))
       OR has_any_column_privilege(session_user,'pipeline.web_owner_attempts_v1','SELECT')
       OR has_any_column_privilege(session_user,'pipeline.web_owner_receipts_v1','SELECT')
       OR has_function_privilege(session_user,
          'pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.confirm_web_owner_effect_v1(text,uuid,bytea)','EXECUTE')
    THEN
        RAISE EXCEPTION 'Raw source capture reader identity denied' USING ERRCODE='AV001';
    END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_input:=convert_from(p_source,'UTF8')::jsonb;
    IF jsonb_typeof(v_input) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input))<>4
       OR EXISTS (SELECT 1 FROM unnest(ARRAY['context_key','capture_dispatch_key',
             'source_url','content_hash']) k
             WHERE jsonb_typeof(v_input->k) IS DISTINCT FROM 'string'
                OR btrim(v_input->>k)='')
       OR octet_length(v_input->>'context_key') NOT BETWEEN 1 AND 512
       OR octet_length(v_input->>'source_url') NOT BETWEEN 1 AND 4096
       OR v_input->>'capture_dispatch_key' !~ '^[0-9a-f]{64}$'
       OR v_input->>'content_hash' !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Raw source capture locator denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2 h
        WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Raw source governance pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 br WHERE br.run_id=p_run;
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    IF g.issued_by=session_user OR b.issued_by=session_user OR g.issued_by=b.issued_by
       OR g.context_key IS DISTINCT FROM v_input->>'context_key'
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,TRUE)
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR ((v_parent #> '{plan,allowed_effects}') @> '["evidence.raw_source.register"]'::jsonb) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Raw source registration authority denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node #>> '{inputs,source,artifact}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"evidence.raw_source.register","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["evidence.raw_source.register"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('source',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"evidence.source_capture","revision":1}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_source,i) FROM generate_series(0,octet_length(p_source)-1) i))
    THEN RAISE EXCEPTION 'Raw source registration exact input denied' USING ERRCODE='AV001'; END IF;
    -- The prior capture must be a committed, immutable receipt for this
    -- tenant AND business context, not merely a caller-supplied digest.
    -- Its historical authority may have expired; no new Web effect occurs.
    SELECT a.operation_id,a.run_id,a.parent_run,a.child_run,a.instance_id,
           r.result_bytes,r.result_sha256
      INTO c
      FROM pipeline.web_owner_attempts_v1 a
      JOIN pipeline.web_owner_receipts_v1 r ON r.dispatch_key=a.dispatch_key
      JOIN pipeline.operation_dag_business_runs_v1 br ON br.run_id=a.run_id
      JOIN pipeline.operation_dag_run_governance_v2 h ON h.parent_workflow_run_id=a.parent_run
     WHERE a.dispatch_key=v_input->>'capture_dispatch_key'
       AND a.tenant_id=p_tenant AND br.tenant_id=p_tenant AND h.tenant_id=p_tenant
       AND br.context_key=g.context_key AND h.context_key=g.context_key
       AND h.canonical_run_id=a.run_id AND a.run_id<>p_run
       AND a.started_by=r.confirmed_by AND a.started_by<>session_user
       AND a.operation_id IN ('web.public_page.fetch','web.site.crawl');
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Raw source committed capture unavailable' USING ERRCODE='AV001';
    END IF;
    -- Opaque receipt bytes are NOT authenticated HTML. The native owner
    -- must decode the correct Web result, attest its completed History,
    -- select the exact page and re-read/verify the private archive.
    RETURN QUERY SELECT c.operation_id,c.run_id,c.parent_run,c.child_run,c.instance_id,
        c.result_bytes,c.result_sha256;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_raw_source_capture_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;
COMMIT;
