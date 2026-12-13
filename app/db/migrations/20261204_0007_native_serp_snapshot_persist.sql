-- Persist only an independently confirmed paid discovery into the existing
-- canonical SERP snapshot table. No provider request, crawl or Truth effect.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.serp_snapshot_receipts_v1 (
    snapshot_id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL,
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    source_admission_id UUID NOT NULL REFERENCES pipeline.dataforseo_paid_owner_receipts_v2(admission_id),
    source_dispatch_key TEXT NOT NULL,
    device TEXT NOT NULL CHECK(device IN ('desktop','mobile')),
    os TEXT NOT NULL CHECK(os IN ('windows','macos','android','ios')),
    discovery_sha256 TEXT NOT NULL CHECK(discovery_sha256 ~ '^[0-9a-f]{64}
    job_id TEXT NOT NULL,
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(run_id,instance_id),
    UNIQUE(run_id,job_id),
    raw_run_id TEXT NOT NULL CHECK(raw_run_id=run_id::text),
    FOREIGN KEY (raw_run_id,job_id) REFERENCES serp.raw_snapshots(run_id,job_id)
        DEFERRABLE INITIALLY DEFERRED
);
ALTER TABLE pipeline.serp_snapshot_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.serp_snapshot_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_serp_snapshot_receipt_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='INSERT' AND current_user<>session_user THEN RETURN NEW; END IF;
    RAISE EXCEPTION 'native SERP receipt is immutable or direct insert denied' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_serp_snapshot_receipt_v1() FROM PUBLIC;
CREATE TRIGGER native_serp_receipt_immutable BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.serp_snapshot_receipts_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_serp_snapshot_receipt_v1();
CREATE TRIGGER native_serp_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.serp_snapshot_receipts_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_serp_snapshot_receipt_v1();

CREATE FUNCTION serp.guard_native_serp_snapshot_v1()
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
              AND NEW.raw_result=convert_from(src.output_bytes,'UTF8')::jsonb
              AND NEW.query=convert_from(a.command_bytes,'UTF8')::jsonb->>'keyword'
              AND r.device=convert_from(a.command_bytes,'UTF8')::jsonb#>>'{target,device}'
              AND r.os=convert_from(a.command_bytes,'UTF8')::jsonb#>>'{target,os}'
              AND r.device=convert_from(src.output_bytes,'UTF8')::jsonb#>>'{target,device}'
              AND r.os=convert_from(src.output_bytes,'UTF8')::jsonb#>>'{target,os}'
              AND NEW.recorded_at=src.committed_at
        ) THEN
            RAISE EXCEPTION 'native SERP insert lacks exact source receipt' USING ERRCODE='AV001';
        END IF;
    END IF;
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION serp.guard_native_serp_snapshot_v1() FROM PUBLIC;
CREATE TRIGGER native_serp_snapshot_immutable BEFORE INSERT OR UPDATE OR DELETE
    ON serp.raw_snapshots FOR EACH ROW EXECUTE FUNCTION serp.guard_native_serp_snapshot_v1();
CREATE TRIGGER native_serp_snapshot_no_truncate BEFORE TRUNCATE
    ON serp.raw_snapshots FOR EACH STATEMENT EXECUTE FUNCTION serp.guard_native_serp_snapshot_v1();

-- No install grants. The native worker must also verify the reciprocal
-- current Child History and the completed source Child History before
-- executing this exact transaction capability. SQL checks the sealed parent
-- bytes, immutable paid receipt, tenant/context and active governance.
CREATE FUNCTION pipeline.persist_serp_snapshot_v1(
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
REVOKE ALL ON FUNCTION pipeline.persist_serp_snapshot_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;
-- Resolve the exact source identity only after the canonical snapshot
-- capability has bound the admitted input and this writer. The Activity
-- checks the independent completed History before committing the tx.
CREATE FUNCTION pipeline.read_serp_snapshot_source_v1(p_snapshot UUID)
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
      AND r.tenant_id=s.tenant_id
      AND r.output_sha256=s.discovery_sha256
      AND r.dispatch_execution_key=s.source_dispatch_key
      AND r.command_sha256=a.command_sha256
      AND pipeline.one_step_is_separate_login_v1()
$$;
REVOKE ALL ON FUNCTION pipeline.read_serp_snapshot_source_v1(UUID) FROM PUBLIC;
COMMIT;
),
    job_id TEXT NOT NULL,
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(run_id,instance_id),
    UNIQUE(run_id,job_id),
    raw_run_id TEXT NOT NULL CHECK(raw_run_id=run_id::text),
    FOREIGN KEY (raw_run_id,job_id) REFERENCES serp.raw_snapshots(run_id,job_id)
        DEFERRABLE INITIALLY DEFERRED
);
ALTER TABLE pipeline.serp_snapshot_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.serp_snapshot_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_serp_snapshot_receipt_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='INSERT' AND current_user<>session_user THEN RETURN NEW; END IF;
    RAISE EXCEPTION 'native SERP receipt is immutable or direct insert denied' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_serp_snapshot_receipt_v1() FROM PUBLIC;
CREATE TRIGGER native_serp_receipt_immutable BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.serp_snapshot_receipts_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_serp_snapshot_receipt_v1();
CREATE TRIGGER native_serp_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.serp_snapshot_receipts_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_serp_snapshot_receipt_v1();

CREATE FUNCTION serp.guard_native_serp_snapshot_v1()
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
REVOKE ALL ON FUNCTION serp.guard_native_serp_snapshot_v1() FROM PUBLIC;
CREATE TRIGGER native_serp_snapshot_immutable BEFORE INSERT OR UPDATE OR DELETE
    ON serp.raw_snapshots FOR EACH ROW EXECUTE FUNCTION serp.guard_native_serp_snapshot_v1();
CREATE TRIGGER native_serp_snapshot_no_truncate BEFORE TRUNCATE
    ON serp.raw_snapshots FOR EACH STATEMENT EXECUTE FUNCTION serp.guard_native_serp_snapshot_v1();

-- No install grants. The native worker must also verify the reciprocal
-- current Child History and the completed source Child History before
-- executing this exact transaction capability. SQL checks the sealed parent
-- bytes, immutable paid receipt, tenant/context and active governance.
CREATE FUNCTION pipeline.persist_serp_snapshot_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_parent BYTEA,p_discovery BYTEA)
RETURNS TABLE(snapshot_id UUID,source_run_id UUID,source_dispatch_key TEXT,
    source_admission_id UUID,query TEXT,provider_task_id TEXT,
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
       OR v_discovery->>'schema_revision' IS DISTINCT FROM '1'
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
       OR v_node->'operation' IS DISTINCT FROM '{"id":"seo.serp_snapshot.persist","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["postgres.serp_snapshot.persist"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('discovery',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"dataforseo.google_organic.discovery","revision":1}'::jsonb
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
       AND r.output_sha256=v_hash AND r.output_bytes=p_discovery
       AND r.dispatch_execution_key=a.dispatch_execution_key
     LIMIT 1;
    IF NOT FOUND OR c.match_count<>1 THEN
        RAISE EXCEPTION 'SERP confirmed source not uniquely found' USING ERRCODE='AV001';
    END IF;
    v_command:=convert_from(c.command_bytes,'UTF8')::jsonb;
    IF v_command #>> '{scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_command #>> '{scope,run_id}' IS DISTINCT FROM c.run_id::text
       OR coalesce(btrim(v_command->>'keyword'),'')=''
       OR v_discovery->>'provider_task_id' IS DISTINCT FROM c.provider_task_id
       OR v_discovery->>'provider_reported_cost_usd_micros' IS DISTINCT FROM c.actual_cost_usd_micros::text
    THEN RAISE EXCEPTION 'SERP confirmed source command mismatch' USING ERRCODE='AV001'; END IF;
    v_job:='native-serp:'||c.dispatch_execution_key;
    IF prior.snapshot_id IS NOT NULL THEN
        IF prior.recorded_by<>session_user OR prior.tenant_id<>p_tenant
           OR prior.context_key<>g.context_key OR prior.parent_run<>p_parent_run
           OR prior.source_admission_id<>c.admission_id OR prior.discovery_sha256<>v_hash
           OR prior.job_id<>v_job
        THEN RAISE EXCEPTION 'SERP snapshot replay mismatch' USING ERRCODE='AV001'; END IF;
        v_id:=prior.snapshot_id;
    ELSE
        INSERT INTO pipeline.serp_snapshot_receipts_v1(
            run_id,raw_run_id,instance_id,tenant_id,context_key,parent_run,
            source_admission_id,source_dispatch_key,discovery_sha256,job_id)
        VALUES(p_run,p_run::text,p_instance,p_tenant,g.context_key,p_parent_run,
            c.admission_id,c.dispatch_execution_key,v_hash,v_job)
        RETURNING pipeline.serp_snapshot_receipts_v1.snapshot_id INTO v_id;
        INSERT INTO serp.raw_snapshots(run_id,job_id,query,recorded_at,raw_result)
        VALUES(p_run::text,v_job,v_command->>'keyword',c.committed_at,v_discovery);
    END IF;
    RETURN QUERY SELECT v_id,c.run_id,c.dispatch_execution_key,c.admission_id,
        v_command->>'keyword',c.provider_task_id,v_hash,
        jsonb_array_length(v_discovery->'organic_results');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.persist_serp_snapshot_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;
-- Resolve the exact source identity only after the canonical snapshot
-- capability has bound the admitted input and this writer. The Activity
-- checks the independent completed History before committing the tx.
CREATE FUNCTION pipeline.read_serp_snapshot_source_v1(p_snapshot UUID)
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
      AND r.tenant_id=s.tenant_id
      AND r.output_sha256=s.discovery_sha256
      AND r.dispatch_execution_key=s.source_dispatch_key
      AND r.command_sha256=a.command_sha256
      AND pipeline.one_step_is_separate_login_v1()
$$;
REVOKE ALL ON FUNCTION pipeline.read_serp_snapshot_source_v1(UUID) FROM PUBLIC;
COMMIT;
