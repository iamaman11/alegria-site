-- Installed policy replaces one-use approvals for the first migrated owner.
-- Existing business-run and governance rows are technical audit evidence,
-- not additional user consent. No legacy fallback for Knowledge Schema.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.site_architect_execution_policies_v1 (
    start_role NAME NOT NULL,
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    tenant_id TEXT NOT NULL,
    principal_id TEXT NOT NULL CHECK(octet_length(principal_id) BETWEEN 1 AND 256),
    revision BIGINT NOT NULL CHECK(revision>0),
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    allowed_effects TEXT[] NOT NULL CHECK(cardinality(allowed_effects) BETWEEN 1 AND 64),
    max_source_bytes INTEGER NOT NULL CHECK(max_source_bytes BETWEEN 1 AND 524288),
    max_effect_dispatches INTEGER NOT NULL CHECK(max_effect_dispatches BETWEEN 1 AND 64),
    max_run_seconds INTEGER NOT NULL CHECK(max_run_seconds BETWEEN 1 AND 3600),
    PRIMARY KEY(start_role,context_key)
);
ALTER TABLE pipeline.site_architect_execution_policies_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.site_architect_execution_policies_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_site_architect_execution_policy_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP IN ('DELETE','TRUNCATE') OR NOT EXISTS(
        SELECT 1 FROM pg_roles WHERE rolname=session_user AND (rolsuper OR rolcreaterole)
    ) THEN RAISE EXCEPTION 'Installed policy requires administrator' USING ERRCODE='AV001'; END IF;
    IF NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
        WHERE tenant_id=NEW.tenant_id AND context_key=NEW.context_key)
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_role_ownership
        WHERE tenant_id=NEW.tenant_id AND role_name=NEW.start_role)
       OR EXISTS(SELECT 1 FROM unnest(NEW.allowed_effects) e
        WHERE e IS NULL OR e COLLATE "C" !~ '^[a-z][a-z0-9._-]{0,127}$')
       OR cardinality(NEW.allowed_effects)<>(SELECT count(DISTINCT e) FROM unnest(NEW.allowed_effects) e)
       OR (TG_OP='INSERT' AND NEW.revision<>1)
       OR (TG_OP='UPDATE' AND (
         NEW.start_role<>OLD.start_role OR NEW.tenant_id<>OLD.tenant_id
         OR NEW.context_key<>OLD.context_key OR NEW.principal_id<>OLD.principal_id
         OR NEW.revision<>OLD.revision+1))
    THEN RAISE EXCEPTION 'Installed policy identity/revision denied' USING ERRCODE='AV001'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_site_architect_execution_policy_v1() FROM PUBLIC;
CREATE TRIGGER guard_site_architect_execution_policy_v1 BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.site_architect_execution_policies_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_site_architect_execution_policy_v1();
CREATE TRIGGER guard_site_architect_execution_policy_truncate_v1 BEFORE TRUNCATE
    ON pipeline.site_architect_execution_policies_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_site_architect_execution_policy_v1();

ALTER TABLE pipeline.operation_dag_business_runs_v1
    ADD COLUMN policy_principal_id TEXT,
    ADD COLUMN policy_revision BIGINT,
    ADD COLUMN policy_start_sha256 TEXT,
    ADD CONSTRAINT business_run_installed_policy_shape_v1 CHECK(
      (policy_principal_id IS NULL AND policy_revision IS NULL AND policy_start_sha256 IS NULL)
      OR (policy_principal_id IS NOT NULL AND policy_revision IS NOT NULL
          AND policy_revision>0 AND policy_start_sha256 IS NOT NULL
          AND policy_start_sha256 ~ '^[0-9a-f]{64}$'));

-- The native authenticated Start operator calls this once, automatically.
-- This function enforces installation-specific effect rights and bounds,
-- not a hardcoded inventory of operation names. The trusted native catalog
-- separately requires the owner-declared local-policy capability; the
-- actual owner must independently enforce its typed effect and receipt.
-- An effect merely appearing in a caller plan never grants authority.
CREATE FUNCTION pipeline.authorize_site_architect_local_run_v1(
    p_run UUID,p_context TEXT,p_principal TEXT,p_start BYTEA)
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    p pipeline.site_architect_execution_policies_v1%ROWTYPE;
    v_start JSONB;v_plan JSONB;v_effects TEXT[];v_nodes INTEGER;v_count BIGINT;
    v_bytes BIGINT;v_now TIMESTAMPTZ:=clock_timestamp();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_run='00000000-0000-0000-0000-000000000000'::uuid
       OR p_start IS NULL OR octet_length(p_start) NOT BETWEEN 1 AND 8388608
       OR EXISTS(SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
           AND t.relkind IN ('r','p','v','m','f')
           AND (has_any_column_privilege(session_user,t.oid,'INSERT')
             OR has_any_column_privilege(session_user,t.oid,'UPDATE')
             OR has_table_privilege(session_user,t.oid,'DELETE')
             OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'Installed policy Start identity denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO p FROM pipeline.site_architect_execution_policies_v1
      WHERE start_role=session_user AND context_key=p_context AND tenant_id=v_tenant
        AND principal_id=p_principal AND enabled FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Installed policy scope denied' USING ERRCODE='AV001'; END IF;
    v_start:=convert_from(p_start,'UTF8')::jsonb;v_plan:=v_start->'plan';
    IF v_start->>'schema_revision' IS DISTINCT FROM '6'
       OR v_plan#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_plan#>>'{scope,run_id}' IS DISTINCT FROM p_run::text
       OR coalesce(v_plan->>'hash','') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_plan->'nodes') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_plan->'allowed_effects') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_start->'admitted') IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Installed policy plan identity denied' USING ERRCODE='AV001'; END IF;
    v_nodes:=jsonb_array_length(v_plan->'nodes');
    IF v_nodes NOT BETWEEN 1 AND 64 OR EXISTS(
        SELECT 1 FROM jsonb_array_elements(v_plan->'nodes') n
        WHERE jsonb_typeof(n->'permitted_effects') IS DISTINCT FROM 'array')
    THEN RAISE EXCEPTION 'Installed policy plan shape denied' USING ERRCODE='AV001'; END IF;
    SELECT array_agg(DISTINCT e ORDER BY e),count(*) INTO v_effects,v_count
      FROM jsonb_array_elements(v_plan->'nodes') n
      CROSS JOIN LATERAL jsonb_array_elements_text(n->'permitted_effects') e;
    IF v_count NOT BETWEEN 1 AND p.max_effect_dispatches
       OR NOT (v_effects <@ p.allowed_effects)
       OR v_effects IS DISTINCT FROM ARRAY(SELECT e FROM
         jsonb_array_elements_text(v_plan->'allowed_effects') e ORDER BY e)
       OR EXISTS(SELECT 1 FROM jsonb_each(v_start->'admitted') a
         WHERE jsonb_typeof(a.value->'payload') IS DISTINCT FROM 'array')
    THEN RAISE EXCEPTION 'Installed policy effect budget denied' USING ERRCODE='AV001'; END IF;
    SELECT coalesce(sum(jsonb_array_length(a.value->'payload')),0) INTO v_bytes
        FROM jsonb_each(v_start->'admitted') a;
    IF v_bytes>p.max_source_bytes THEN
       RAISE EXCEPTION 'Installed policy source budget denied' USING ERRCODE='AV001';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    INSERT INTO pipeline.operation_dag_business_runs_v1(
        run_id,tenant_id,context_key,plan_hash,parent_workflow_id,issued_at,expires_at,
        policy_principal_id,policy_revision,policy_start_sha256)
    VALUES(p_run,v_tenant,p_context,v_plan->>'hash','alegria-operation-dag-v2-'||p_run::text,
        v_now,v_now+make_interval(secs=>p.max_run_seconds),p.principal_id,p.revision,
        encode(public.digest(p_start,'sha256'),'hex'))
    ON CONFLICT(run_id) DO NOTHING;
    IF FOUND THEN RETURN TRUE; END IF;
    -- A reused correlation ID is not a new authorization. Only an exact
    -- repetition of the same installed-policy request may be reconciled.
    IF NOT EXISTS(SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
       WHERE b.run_id=p_run AND b.tenant_id=v_tenant AND b.context_key=p_context
         AND b.issued_by=session_user AND b.policy_principal_id=p.principal_id
         AND b.policy_revision=p.revision AND b.plan_hash=v_plan->>'hash'
         AND b.policy_start_sha256=encode(public.digest(p_start,'sha256'),'hex'))
    THEN RAISE EXCEPTION 'Installed policy request identity conflict' USING ERRCODE='AV001'; END IF;
    RETURN FALSE;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_site_architect_local_run_v1(UUID,TEXT,TEXT,BYTEA) FROM PUBLIC;

-- Read/cancel/compare may inspect only the exact recorded Start for the
-- same authenticated installation. Revocation blocks effects, not historical
-- reconciliation. This function confers no execution authority.
CREATE FUNCTION pipeline.verify_site_architect_local_start_v1(
    p_run UUID,p_context TEXT,p_principal TEXT,p_start BYTEA)
RETURNS BOOLEAN LANGUAGE sql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
    SELECT pipeline.one_step_is_separate_login_v1()
      AND NOT has_any_column_privilege(session_user,
          'pipeline.operation_dag_business_runs_v1','INSERT')
      AND NOT has_any_column_privilege(session_user,
          'pipeline.operation_dag_business_runs_v1','UPDATE')
      AND EXISTS(
          SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
          JOIN pipeline.site_architect_execution_policies_v1 p
            ON p.start_role=b.issued_by AND p.context_key=b.context_key
           AND p.tenant_id=b.tenant_id AND p.principal_id=b.policy_principal_id
          JOIN pipeline.tenant_context_ownership o
            ON o.context_key=b.context_key AND o.tenant_id=b.tenant_id
          WHERE b.run_id=p_run AND b.issued_by=session_user
            AND b.tenant_id=pipeline.current_session_tenant_v1()
            AND b.context_key=p_context AND b.policy_principal_id=p_principal
            AND b.policy_start_sha256=encode(public.digest(p_start,'sha256'),'hex')
      );
$$;
REVOKE ALL ON FUNCTION pipeline.verify_site_architect_local_start_v1(UUID,TEXT,TEXT,BYTEA) FROM PUBLIC;

-- Invoked only inside a function-only owner, after independent actual
-- Temporal parent/child History attestation. Bind its server Run ID once
-- in the existing governance evidence table, in the same SQL transaction.
CREATE FUNCTION pipeline.require_site_architect_policy_start_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_context TEXT,p_effect TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    b pipeline.operation_dag_business_runs_v1%ROWTYPE;
    p pipeline.site_architect_execution_policies_v1%ROWTYPE;
    v_sha TEXT;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_effect IS NULL OR p_effect COLLATE "C" !~ '^[a-z][a-z0-9._-]{0,127}$'
       OR EXISTS(SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
           AND t.relkind IN ('r','p','v','m','f')
           AND (has_any_column_privilege(session_user,t.oid,'INSERT')
             OR has_any_column_privilege(session_user,t.oid,'UPDATE')
             OR has_table_privilege(session_user,t.oid,'DELETE')
             OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'Installed policy owner identity denied' USING ERRCODE='AV001'; END IF;
    -- Verify the exact declared effect in the admitted plan, not a prefix
    -- or an arbitrary effect name supplied to the function by an owner.
    IF NOT (convert_from(p_parent,'UTF8')::jsonb#>'{plan,allowed_effects}'
            @> jsonb_build_array(p_effect))
       OR NOT EXISTS(
           SELECT 1 FROM jsonb_array_elements(
               convert_from(p_parent,'UTF8')::jsonb#>'{plan,nodes}') n
           WHERE n->'permitted_effects' @> jsonb_build_array(p_effect))
    THEN RAISE EXCEPTION 'Installed policy planned effect denied' USING ERRCODE='AV001'; END IF;
    v_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run FOR SHARE;
    IF NOT FOUND OR b.tenant_id IS DISTINCT FROM v_tenant OR b.context_key IS DISTINCT FROM p_context
       OR b.policy_start_sha256 IS DISTINCT FROM v_sha OR b.policy_revision IS NULL
       OR b.issued_by=session_user OR b.revoked_at IS NOT NULL OR b.expires_at<=clock_timestamp()
       OR has_table_privilege(b.issued_by,'pipeline.operation_dag_business_runs_v1','INSERT')
       OR has_table_privilege(b.issued_by,'pipeline.operation_dag_business_runs_v1','UPDATE')
    THEN RAISE EXCEPTION 'Installed policy exact Start denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO p FROM pipeline.site_architect_execution_policies_v1
        WHERE start_role=b.issued_by AND context_key=b.context_key AND tenant_id=b.tenant_id
          AND principal_id=b.policy_principal_id AND revision=b.policy_revision AND enabled FOR SHARE;
    IF NOT FOUND OR NOT (p_effect=ANY(p.allowed_effects))
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
          WHERE tenant_id=v_tenant AND context_key=p_context)
    THEN RAISE EXCEPTION 'Installed policy revoked or effect denied' USING ERRCODE='AV001'; END IF;
    IF NOT EXISTS(SELECT 1 FROM pipeline.operation_dag_run_governance_v2
        WHERE canonical_run_id=p_run) THEN
        INSERT INTO pipeline.operation_dag_run_governance_v2(
            parent_workflow_run_id,canonical_run_id,tenant_id,context_key,parent_workflow_id,
            parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
        VALUES(p_parent_run,p_run,v_tenant,p_context,b.parent_workflow_id,
            'AlegriaOperationDagV2Workflow','alegria-operation-dag-v2',b.plan_hash,v_sha,b.expires_at);
    END IF;
    IF NOT pipeline.operation_dag_governance_matches_v2(p_run,v_tenant,p_context,
        b.parent_workflow_id,p_parent_run,b.plan_hash,v_sha,TRUE)
    THEN RAISE EXCEPTION 'Installed policy parent Run ID denied' USING ERRCODE='AV001'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_site_architect_policy_start_v1(UUID,TEXT,BYTEA,TEXT,TEXT) FROM PUBLIC;

-- Replace the former run-wide receipt identity with one receipt per node.
-- Historical receipts remain intact, with their original dispatch key.
ALTER TABLE pipeline.knowledge_schema_commit_receipts_v1
    ADD COLUMN instance TEXT NOT NULL DEFAULT 'legacy'
        CHECK(octet_length(instance) BETWEEN 1 AND 128);
ALTER TABLE pipeline.knowledge_schema_commit_receipts_v1
    DROP CONSTRAINT knowledge_schema_commit_receipts_v1_pkey,
    ADD PRIMARY KEY(run_id,instance),
    ALTER COLUMN instance DROP DEFAULT;

-- The installed owner supplies the exact History-attested node identity.
-- No user grant, payload-based node discovery or legacy fallback.
CREATE FUNCTION pipeline.knowledge_schema_request_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_operation TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_scope JSONB;v_source JSONB;v_context TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_parent JSONB;v_node JSONB;v_instance TEXT;v_artifact TEXT;v_effect TEXT;v_schema TEXT;
BEGIN
    IF p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_operation IS NULL OR p_operation NOT IN ('knowledge.schema.commit','knowledge.schema.read')
       OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
    THEN RAISE EXCEPTION 'Knowledge schema request denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_scope:=CASE WHEN p_operation='knowledge.schema.commit' THEN v_req#>'{schema,scope}' ELSE v_req->'scope' END;
    v_context:='topic|'||(v_scope->>'site_key')||'|'||(v_scope->>'topic_key');
    IF v_tenant IS NULL OR v_scope->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
           WHERE o.context_key=v_context AND o.tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Knowledge schema scope denied' USING ERRCODE='AV001'; END IF;
    v_effect:='postgres.'||p_operation;
    v_schema:=CASE WHEN p_operation='knowledge.schema.commit' THEN 'knowledge.schema_commit_request'
        ELSE 'knowledge.schema_read_request' END;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR jsonb_typeof(v_parent#>'{plan,allowed_effects}') IS DISTINCT FROM 'array'
       OR NOT (v_parent#>'{plan,allowed_effects}' @> jsonb_build_array(v_effect))
       OR jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Knowledge schema exact parent denied' USING ERRCODE='AV001'; END IF;
    SELECT jsonb_agg(get_byte(p_input,idx) ORDER BY idx) INTO v_source
        FROM generate_series(0,octet_length(p_input)-1) AS bytes(idx);
    SELECT n INTO v_node
      FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
      WHERE n->>'instance'=p_instance;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Knowledge schema node absent' USING ERRCODE='AV001';
    END IF;
    v_instance:=p_instance;
    v_artifact:=v_node#>>'{inputs,input,artifact}';
    IF v_instance IS NULL OR octet_length(v_instance) NOT BETWEEN 1 AND 128 OR v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',1)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('input',
           jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->v_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->v_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->v_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',v_schema,'revision',1)
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_source
    THEN RAISE EXCEPTION 'Knowledge schema exact input denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,v_context,v_effect);
    RETURN v_req;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.knowledge_schema_request_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.commit_knowledge_schema_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_schema JSONB;v_context TEXT;v_key TEXT;
    v_expected BIGINT;v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_stored JSONB;
    v_old pipeline.knowledge_schema_commit_receipts_v1%ROWTYPE;
BEGIN
    v_req:=pipeline.knowledge_schema_request_v2(
        p_run,p_parent_run,p_parent,p_input,'knowledge.schema.commit',p_instance);
    v_schema:=v_req->'schema';v_key:=v_schema->>'schema_key';
    v_context:='topic|'||(v_schema#>>'{scope,site_key}')||'|'||(v_schema#>>'{scope,topic_key}');
    IF p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_req->>'expected_revision','') !~ '^[0-9]+$'
       OR coalesce(v_schema->>'revision','') !~ '^[0-9]+$'
       OR jsonb_typeof(v_req->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_schema->'revision') IS DISTINCT FROM 'number'
       OR (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_schema->>'revision')::numeric>9223372036854775807
    THEN RAISE EXCEPTION 'Knowledge schema input denied' USING ERRCODE='AV003'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;
    v_revision:=(v_schema->>'revision')::bigint;
    IF v_revision<>v_expected+1
    THEN RAISE EXCEPTION 'Knowledge schema revision invalid' USING ERRCODE='AV003'; END IF;
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.knowledge_schema_commit_receipts_v1 r WHERE r.run_id=p_run AND r.instance=p_instance;
    IF FOUND THEN
        IF v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
           OR v_old.context_key IS DISTINCT FROM v_context OR v_old.schema_key IS DISTINCT FROM v_key
           OR v_old.revision IS DISTINCT FROM v_revision
        THEN RAISE EXCEPTION 'Knowledge schema receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'knowledge-schema|'||v_context||'|'||v_key,0));
        SELECT coalesce(max(r.revision),0) INTO v_current FROM kb.knowledge_schema_revisions_v1 r
            WHERE r.context_key=v_context AND r.schema_key=v_key;
        IF v_current<>v_expected
        THEN RAISE EXCEPTION 'Knowledge schema revision conflict' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.knowledge_schema_revisions_v1(context_key,schema_key,revision,schema_doc)
            VALUES(v_context,v_key,v_revision,v_schema);
        INSERT INTO pipeline.knowledge_schema_commit_receipts_v1(
            run_id,instance,dispatch_key,input_sha256,context_key,schema_key,revision)
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_key,v_revision);
    END IF;
    SELECT r.schema_doc INTO v_stored FROM kb.knowledge_schema_revisions_v1 r
        WHERE r.context_key=v_context AND r.schema_key=v_key AND r.revision=v_revision;
    IF v_stored IS DISTINCT FROM v_schema
    THEN RAISE EXCEPTION 'Knowledge schema receipt readback mismatch' USING ERRCODE='AV003'; END IF;
    RETURN jsonb_build_object('schema',v_stored,'dispatch_key',p_dispatch,
        'previous_revision',v_expected);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_knowledge_schema_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.read_knowledge_schema_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_kind TEXT;v_revision BIGINT;v_schema JSONB;
BEGIN
    v_req:=pipeline.knowledge_schema_request_v2(
        p_run,p_parent_run,p_parent,p_input,'knowledge.schema.read',p_instance);
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'schema_key';v_kind:=v_req#>>'{version,kind}';
    IF coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_kind,'') NOT IN ('current','exact')
    THEN RAISE EXCEPTION 'Knowledge schema lookup denied' USING ERRCODE='AV003'; END IF;
    IF v_kind='exact' THEN
        IF coalesce(v_req#>>'{version,revision}','') !~ '^[0-9]+$'
           OR jsonb_typeof(v_req#>'{version,revision}') IS DISTINCT FROM 'number'
           OR (v_req#>>'{version,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Knowledge schema lookup revision invalid' USING ERRCODE='AV003'; END IF;
        v_revision:=(v_req#>>'{version,revision}')::bigint;
    END IF;
    SELECT r.schema_doc INTO v_schema FROM kb.knowledge_schema_revisions_v1 r
        WHERE r.context_key=v_context AND r.schema_key=v_key
          AND (v_revision IS NULL OR r.revision=v_revision)
        ORDER BY r.revision DESC LIMIT 1;
    IF NOT FOUND THEN RETURN jsonb_build_object('kind','not_found'); END IF;
    RETURN jsonb_build_object('kind','found','schema',v_schema);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_knowledge_schema_v2(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

-- Retire the superseded run-wide function interfaces.
DROP FUNCTION pipeline.commit_knowledge_schema_v1(UUID,TEXT,BYTEA,BYTEA,TEXT);
DROP FUNCTION pipeline.read_knowledge_schema_v1(UUID,TEXT,BYTEA,BYTEA);
DROP FUNCTION pipeline.knowledge_schema_request_v1(UUID,TEXT,BYTEA,BYTEA,TEXT);
COMMIT;
