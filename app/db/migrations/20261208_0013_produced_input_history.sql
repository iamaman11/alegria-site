-- Generic technical evidence for a Produced input under the installed policy.
-- Only the existing restricted PG History-attesting worker login may record
-- this observation. Business reader/writer logins may only consume it.
-- This is NOT a second permission, a business receipt or a source registry.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.site_architect_produced_inputs_v1 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    port TEXT NOT NULL CHECK(octet_length(port) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL,
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    parent_sha256 TEXT NOT NULL CHECK(parent_sha256 ~ '^[0-9a-f]{64}$'),
    schema_id TEXT NOT NULL CHECK(octet_length(schema_id) BETWEEN 1 AND 128),
    schema_revision INTEGER NOT NULL CHECK(schema_revision>0),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    producer_evidence JSONB NOT NULL CHECK(jsonb_typeof(producer_evidence)='object'
        AND octet_length(producer_evidence::text)<=8192),
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(run_id,instance,port)
);
ALTER TABLE pipeline.site_architect_produced_inputs_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.site_architect_produced_inputs_v1 FROM PUBLIC;
CREATE FUNCTION pipeline.guard_site_architect_produced_input_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Produced input evidence is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_site_architect_produced_input_v1() FROM PUBLIC;
CREATE TRIGGER site_architect_produced_input_immutable BEFORE UPDATE OR DELETE
    ON pipeline.site_architect_produced_inputs_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_site_architect_produced_input_v1();
CREATE TRIGGER site_architect_produced_input_no_truncate BEFORE TRUNCATE
    ON pipeline.site_architect_produced_inputs_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_site_architect_produced_input_v1();

-- The caller is the independently authenticated History adapter, not the
-- ChatGPT/Start login or the subject effect login. The Rust adapter obtains
-- the exact producer result and receipt from reciprocal server Histories.
-- SQL binds that evidence to the exact authorized parent, edge, scope and
-- payload bytes. PostgreSQL does not pretend to fetch Temporal History.
CREATE FUNCTION pipeline.record_site_architect_produced_input_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_port TEXT,
    p_schema TEXT,p_revision INTEGER,p_input BYTEA,p_proof JSONB)
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_parent JSONB;v_node JSONB;v_producer JSONB;v_binding JSONB;
    v_context TEXT;v_effect TEXT;v_parent_sha TEXT;v_input_sha TEXT;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_port IS NULL OR octet_length(p_port) NOT BETWEEN 1 AND 128
       OR p_schema IS NULL OR octet_length(p_schema) NOT BETWEEN 1 AND 128
       OR p_revision IS NULL OR p_revision<1
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR jsonb_typeof(p_proof) IS DISTINCT FROM 'object'
       OR octet_length(p_proof::text)>8192
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['producer','port','artifact_id',
           'dispatch_execution_key','child_workflow_id','result_hash','receipt_hash','payload_hash']) k
           WHERE jsonb_typeof(p_proof->k) IS DISTINCT FROM 'string' OR btrim(p_proof->>k)='')
       OR (SELECT count(*) FROM jsonb_object_keys(p_proof))<>8
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['dispatch_execution_key','result_hash','receipt_hash','payload_hash']) k
           WHERE p_proof->>k COLLATE "C" !~ '^[0-9a-f]{64}$')
       OR p_proof->>'child_workflow_id' IS DISTINCT FROM
           'alegria-owner-operation-v2-'||(p_proof->>'dispatch_execution_key')
    THEN RAISE EXCEPTION 'Produced input evidence shape denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_proof->>'producer')<>1
       OR p_instance=p_proof->>'producer'
    THEN RAISE EXCEPTION 'Produced input parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n WHERE n->>'instance'=p_instance;
    SELECT n INTO v_producer FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_proof->>'producer';
    v_binding:=v_node->'inputs'->p_port;
    IF v_binding IS DISTINCT FROM jsonb_build_object('source','produced',
           'producer',p_proof->>'producer','port',p_proof->>'port','artifact',p_proof->>'artifact_id')
       OR v_producer->'outputs'->>(p_proof->>'port') IS DISTINCT FROM p_proof->>'artifact_id'
       OR v_parent->'admitted' ? (p_proof->>'artifact_id')
       OR jsonb_typeof(v_node->'permitted_effects') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_node->'permitted_effects')<>1
    THEN RAISE EXCEPTION 'Produced input edge denied' USING ERRCODE='AV001'; END IF;
    v_effect:=v_node#>>'{permitted_effects,0}';
    SELECT context_key INTO v_context FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'Produced input scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,v_context,v_effect);
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_input_sha:=encode(public.digest(p_input,'sha256'),'hex');
    INSERT INTO pipeline.site_architect_produced_inputs_v1(
        run_id,instance,port,tenant_id,context_key,parent_run,parent_sha256,
        schema_id,schema_revision,input_sha256,producer_evidence)
    VALUES(p_run,p_instance,p_port,v_tenant,v_context,p_parent_run,v_parent_sha,
        p_schema,p_revision,v_input_sha,p_proof)
    ON CONFLICT(run_id,instance,port) DO NOTHING;
    IF NOT EXISTS(SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 a
        WHERE a.run_id=p_run AND a.instance=p_instance AND a.port=p_port
          AND a.tenant_id=v_tenant AND a.context_key=v_context AND a.parent_run=p_parent_run
          AND a.parent_sha256=v_parent_sha AND a.schema_id=p_schema AND a.schema_revision=p_revision
          AND a.input_sha256=v_input_sha AND a.producer_evidence=p_proof AND a.recorded_by=session_user)
    THEN RAISE EXCEPTION 'Produced input evidence conflict' USING ERRCODE='AV003'; END IF;
    RETURN TRUE;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb) FROM PUBLIC;

-- Retain the private SQL entrypoint used by all existing installed-policy
-- subject functions. External is still compared byte for byte with Start.
-- Produced must have a distinct History adapter's exact immutable evidence.
CREATE OR REPLACE FUNCTION pipeline.require_site_architect_single_external_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_context TEXT,p_operation TEXT,p_owner TEXT,p_effect TEXT,p_schema TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_parent JSONB;v_node JSONB;v_artifact TEXT;v_source JSONB;v_binding JSONB;
BEGIN
    IF v_tenant IS NULL OR p_run IS NULL OR p_instance IS NULL
       OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Installed policy node identity denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR ((v_parent#>'{plan,allowed_effects}') @> jsonb_build_array(p_effect)) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Installed policy exact parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node#>>'{inputs,input,artifact}';
    v_binding:=v_node#>'{inputs,input}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',1)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(p_effect)
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('input',v_binding)
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM p_owner
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
    THEN RAISE EXCEPTION 'Installed policy exact node denied' USING ERRCODE='AV001'; END IF;
    IF v_binding->>'source'='external' THEN
        SELECT jsonb_agg(get_byte(p_input,idx) ORDER BY idx) INTO v_source
            FROM generate_series(0,octet_length(p_input)-1) AS bytes(idx);
        IF v_binding IS DISTINCT FROM jsonb_build_object('source','external','artifact',v_artifact)
           OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',p_schema,'revision',1)
           OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
           OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_source
        THEN RAISE EXCEPTION 'Installed policy exact External input denied' USING ERRCODE='AV001'; END IF;
    ELSIF v_binding->>'source'='produced' THEN
        IF has_function_privilege(session_user,'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)','EXECUTE')
           OR NOT EXISTS(SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 a
               WHERE a.run_id=p_run AND a.instance=p_instance AND a.port='input'
                 AND a.tenant_id=v_tenant AND a.context_key=p_context AND a.parent_run=p_parent_run
                 AND a.parent_sha256=encode(public.digest(p_parent,'sha256'),'hex')
                 AND a.schema_id=p_schema AND a.schema_revision=1
                 AND a.input_sha256=encode(public.digest(p_input,'sha256'),'hex')
                 AND a.recorded_by<>session_user
                 AND v_binding=jsonb_build_object('source','produced',
                     'producer',a.producer_evidence->>'producer','port',a.producer_evidence->>'port',
                     'artifact',a.producer_evidence->>'artifact_id'))
        THEN RAISE EXCEPTION 'Installed policy exact Produced input evidence denied' USING ERRCODE='AV001'; END IF;
    ELSE RAISE EXCEPTION 'Installed policy input delivery denied' USING ERRCODE='AV001';
    END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,p_context,p_effect);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_site_architect_single_external_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT) FROM PUBLIC;

COMMIT;
