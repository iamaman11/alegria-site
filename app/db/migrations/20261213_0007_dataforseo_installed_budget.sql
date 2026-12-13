-- DataForSEO installed execution authority uses the existing paid ledger.
-- Zero budget disables paid sends until an administrator configures ceilings.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE pipeline.site_architect_execution_policies_v1
    ADD COLUMN dataforseo_max_run_cost_usd_micros BIGINT NOT NULL DEFAULT 0
        CHECK(dataforseo_max_run_cost_usd_micros BETWEEN 0 AND 1000000000000),
    ADD COLUMN dataforseo_max_day_cost_usd_micros BIGINT NOT NULL DEFAULT 0
        CHECK(dataforseo_max_day_cost_usd_micros BETWEEN 0 AND 1000000000000),
    ADD CONSTRAINT dataforseo_installed_cost_order
        CHECK(dataforseo_max_run_cost_usd_micros<=dataforseo_max_day_cost_usd_micros);
ALTER TABLE pipeline.dataforseo_paid_owner_admissions_v2
    ALTER COLUMN grant_request_id DROP NOT NULL,
    DROP CONSTRAINT dataforseo_paid_owner_admissions_v2_operation_id_check,
    ADD CONSTRAINT dataforseo_paid_owner_admissions_v2_operation_id_check
        CHECK(operation_id IN ('dataforseo.google_organic.search@2',
           'dataforseo.keyword_ideas.discover@1','dataforseo.keyword_metrics.query@1',
           'dataforseo.competitor_domains.discover@1','dataforseo.backlinks_summary.read@1'));

-- The immutable attempt is the conservative cost reservation. Never refund
-- an unknown POST or reuse its budget. Count across policy revisions and
-- all start roles within the same tenant/context. An administrator may
-- explicitly revise a ceiling, but the history is not reset.
CREATE FUNCTION pipeline.require_dataforseo_installed_budget_v1(
    p_run UUID,p_tenant TEXT,p_context TEXT,p_effect TEXT,p_cost BIGINT,p_now TIMESTAMPTZ)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $budget$
DECLARE b RECORD;p RECORD;v_run NUMERIC;v_day NUMERIC;v_day_start TIMESTAMPTZ;
BEGIN
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=p_tenant AND context_key=p_context FOR SHARE;
    IF NOT FOUND OR b.policy_revision IS NULL OR b.revoked_at IS NOT NULL
       OR b.expires_at<=p_now OR b.issued_by=session_user
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_cost NOT BETWEEN 1 AND 1000000000
       OR p_effect IS NULL OR p_cost IS NULL
       OR p_effect NOT IN ('dataforseo.google_organic.paid_task_post',
           'dataforseo.keyword_ideas.paid_task_post','dataforseo.keyword_metrics.paid_task_post',
           'dataforseo.competitor_domains.paid_task_post','dataforseo.backlinks_summary.paid_task_post')
    THEN RAISE EXCEPTION 'DataForSEO installed budget scope denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO p FROM pipeline.site_architect_execution_policies_v1
      WHERE start_role=b.issued_by AND tenant_id=b.tenant_id AND context_key=b.context_key
        AND principal_id=b.policy_principal_id AND revision=b.policy_revision AND enabled FOR SHARE;
    IF NOT FOUND OR NOT (p_effect=ANY(p.allowed_effects))
    THEN RAISE EXCEPTION 'DataForSEO installed budget policy revoked' USING ERRCODE='AV001'; END IF;
    v_day_start:=date_trunc('day',p_now AT TIME ZONE 'UTC') AT TIME ZONE 'UTC';
    SELECT coalesce(sum(a.max_cost_usd_micros) FILTER (WHERE a.run_id=p_run),0),
           coalesce(sum(a.max_cost_usd_micros) FILTER (
              WHERE at.started_at>=v_day_start AND at.started_at<v_day_start+interval '24 hours'),0)
      INTO v_run,v_day
      FROM pipeline.dataforseo_paid_owner_admissions_v2 a
      JOIN pipeline.dataforseo_paid_owner_attempts_v2 at USING(admission_id)
      WHERE a.tenant_id=p_tenant AND a.context_key=p_context
        AND at.tenant_id=p_tenant
        AND (a.run_id=p_run OR at.started_at>=v_day_start);
    IF p_cost+v_run>p.dataforseo_max_run_cost_usd_micros
       OR p_cost+v_day>p.dataforseo_max_day_cost_usd_micros
    THEN RAISE EXCEPTION 'DataForSEO installed spend ceiling exceeded' USING ERRCODE='AV006'; END IF;
END;
$budget$;
REVOKE ALL ON FUNCTION pipeline.require_dataforseo_installed_budget_v1(UUID,TEXT,TEXT,TEXT,BIGINT,TIMESTAMPTZ) FROM PUBLIC;

-- The installed owner supplies exact server History bytes after independent
-- attestation, not caller-authored admission or a user Signal.
CREATE FUNCTION pipeline.admit_dataforseo_installed_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_child_run TEXT,p_child BYTEA,
    p_child_started BIGINT,p_command BYTEA,p_command_hash TEXT)
RETURNS UUID LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $admit$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    b RECORD;prior RECORD;v_parent JSONB;v_child JSONB;v_dispatch JSONB;v_cmd JSONB;
    v_node JSONB;v_input JSONB;v_source JSONB;v_bytes JSONB;v_artifact TEXT;
    v_op TEXT;v_effect TEXT;v_schema TEXT;v_port TEXT;v_instance TEXT;
    v_key TEXT;v_hash TEXT;v_parent_sha TEXT;v_child_sha TEXT;v_cost BIGINT;
    v_id UUID;v_now TIMESTAMPTZ;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_child IS NULL OR octet_length(p_child) NOT BETWEEN 1 AND 2097152
       OR p_command IS NULL OR octet_length(p_command) NOT BETWEEN 1 AND 524288
       OR p_child_started IS NULL OR p_child_started<=0
       OR coalesce(p_command_hash,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(p_parent_run,'') !~ '^[0-9a-f-]{36}$'
       OR coalesce(p_child_run,'') !~ '^[0-9a-f-]{36}$'
       OR EXISTS(SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
           AND t.relkind IN ('r','p','v','m','f')
           AND (has_any_column_privilege(session_user,t.oid,'INSERT')
             OR has_any_column_privilege(session_user,t.oid,'UPDATE')
             OR has_table_privilege(session_user,t.oid,'DELETE')
             OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'DataForSEO installed owner identity denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;v_child:=convert_from(p_child,'UTF8')::jsonb;
    v_cmd:=convert_from(p_command,'UTF8')::jsonb;v_dispatch:=v_child->'checked_dispatch';
    v_op:=v_dispatch#>>'{operation,id}';v_instance:=v_dispatch->>'instance';
    v_key:=v_dispatch->>'execution_key';v_hash:=v_dispatch->>'input_hash';
    CASE v_op
      WHEN 'dataforseo.google_organic.search' THEN
        v_effect:='dataforseo.google_organic.paid_task_post';
        v_schema:='dataforseo.google_organic.query';v_port:='query';
        v_cost:=(v_cmd->>'max_cost_usd_micros')::bigint;
      WHEN 'dataforseo.keyword_ideas.discover' THEN
        v_effect:='dataforseo.keyword_ideas.paid_task_post';
        v_schema:='dataforseo.keyword_ideas.request';v_port:='input';
        v_cost:=(v_cmd#>>'{target,max_cost_usd_micros}')::bigint;
      WHEN 'dataforseo.keyword_metrics.query' THEN
        v_effect:='dataforseo.keyword_metrics.paid_task_post';
        v_schema:='dataforseo.keyword_metrics.request';v_port:='input';
        v_cost:=(v_cmd#>>'{target,max_cost_usd_micros}')::bigint;
      WHEN 'dataforseo.competitor_domains.discover' THEN
        v_effect:='dataforseo.competitor_domains.paid_task_post';
        v_schema:='dataforseo.competitor_domains.request';v_port:='input';
        v_cost:=(v_cmd->>'max_cost_usd_micros')::bigint;
      WHEN 'dataforseo.backlinks_summary.read' THEN
        v_effect:='dataforseo.backlinks_summary.paid_task_post';
        v_schema:='dataforseo.backlinks_summary.request';v_port:='input';
        v_cost:=(v_cmd->>'max_cost_usd_micros')::bigint;
      ELSE RAISE EXCEPTION 'DataForSEO installed operation denied' USING ERRCODE='AV001';
    END CASE;
    IF v_cost IS NULL OR v_cost NOT BETWEEN 1 AND 1000000000
       OR v_cmd->>'schema_revision' IS DISTINCT FROM
            (CASE WHEN v_op='dataforseo.google_organic.search' THEN '2' ELSE '1' END)
       OR (v_op='dataforseo.google_organic.search'
            AND NOT pipeline.dataforseo_serp_target_valid_v2(v_cmd->'target'))
       OR (CASE WHEN v_op IN ('dataforseo.keyword_ideas.discover','dataforseo.keyword_metrics.query')
            THEN v_cmd#>'{target,scope}' ELSE v_cmd->'scope' END)
            IS DISTINCT FROM v_parent#>'{plan,scope}'
       OR coalesce(v_key,'') !~ '^[0-9a-f]{64}$' OR coalesce(v_hash,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(octet_length(v_instance),0) NOT BETWEEN 1 AND 128
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_child->>'schema_revision' IS DISTINCT FROM '1'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_dispatch->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
       OR v_dispatch->>'plan_hash' IS DISTINCT FROM v_parent#>>'{plan,hash}'
       OR v_dispatch->>'owner' IS DISTINCT FROM 'dataforseo'
       OR v_dispatch->'operation' IS DISTINCT FROM jsonb_build_object('id',v_op,'revision',
            CASE WHEN v_op='dataforseo.google_organic.search' THEN 2 ELSE 1 END)
       OR v_dispatch->'effects' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR v_child#>>'{parent,run_id}' IS DISTINCT FROM p_parent_run
       OR v_child#>>'{parent,workflow_id}' IS DISTINCT FROM ('alegria-operation-dag-v2-'||p_run::text)
       OR jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'DataForSEO installed exact History identity denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=v_instance;
    IF NOT FOUND OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=v_instance)<>1
    THEN RAISE EXCEPTION 'DataForSEO installed node absent or ambiguous' USING ERRCODE='AV001'; END IF;
    v_input:=v_node->'inputs'->v_port;v_artifact:=v_input->>'artifact';
    v_source:=v_parent->'admitted'->v_artifact;
    SELECT jsonb_agg(get_byte(p_command,n) ORDER BY n) INTO v_bytes
        FROM generate_series(0,octet_length(p_command)-1) AS bytes(n);
    IF v_artifact IS NULL OR v_input IS DISTINCT FROM jsonb_build_object('source','external','artifact',v_artifact)
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object(v_port,v_input)
       OR v_node->'operation' IS DISTINCT FROM v_dispatch->'operation'
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR v_parent->'owner_commands'->v_instance->>'owner' IS DISTINCT FROM 'dataforseo'
       OR v_parent->'owner_commands'->v_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->v_instance->'command_bytes' IS DISTINCT FROM v_bytes
       OR v_source->'schema' IS DISTINCT FROM jsonb_build_object('id',v_schema,'revision',
            CASE WHEN v_op='dataforseo.google_organic.search' THEN 2 ELSE 1 END)
       OR v_source->'scope' IS DISTINCT FROM v_dispatch->'scope'
       OR v_source->'payload' IS DISTINCT FROM v_bytes
       OR v_child->'command_bytes' IS DISTINCT FROM v_bytes
       OR v_child->'bound_inputs' IS DISTINCT FROM jsonb_build_object(v_port,
           jsonb_build_object('artifact_id',v_artifact,'source',v_input,'artifact',v_source,'produced_evidence',NULL))
    THEN RAISE EXCEPTION 'DataForSEO installed exact external query denied' USING ERRCODE='AV001'; END IF;
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    v_child_sha:=encode(public.digest(p_child,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run FOR SHARE;
    IF NOT FOUND OR b.tenant_id IS DISTINCT FROM v_tenant OR b.policy_revision IS NULL
       OR b.policy_start_sha256 IS DISTINCT FROM v_parent_sha OR b.issued_by=session_user
    THEN RAISE EXCEPTION 'DataForSEO installed Start absent' USING ERRCODE='AV001'; END IF;
    SELECT * INTO prior FROM pipeline.dataforseo_paid_owner_admissions_v2
      WHERE run_id=p_run AND plan_hash=b.plan_hash AND operation_instance=v_instance;
    IF FOUND THEN
        IF prior.grant_request_id IS NOT NULL OR prior.tenant_id IS DISTINCT FROM v_tenant
           OR prior.context_key IS DISTINCT FROM b.context_key OR prior.operation_id IS DISTINCT FROM v_op||
               (CASE WHEN v_op='dataforseo.google_organic.search' THEN '@2' ELSE '@1' END)
           OR prior.parent_workflow_run_id IS DISTINCT FROM p_parent_run OR prior.parent_sha256 IS DISTINCT FROM v_parent_sha
           OR prior.child_workflow_run_id IS DISTINCT FROM p_child_run OR prior.child_sha256 IS DISTINCT FROM v_child_sha
           OR prior.child_started_event_id IS DISTINCT FROM p_child_started
           OR prior.dispatch_execution_key IS DISTINCT FROM v_key
           OR prior.command_bytes IS DISTINCT FROM p_command OR prior.command_hash IS DISTINCT FROM p_command_hash
           OR prior.input_hash IS DISTINCT FROM v_hash OR prior.max_cost_usd_micros IS DISTINCT FROM v_cost
        THEN RAISE EXCEPTION 'DataForSEO installed immutable admission conflict' USING ERRCODE='AV001'; END IF;
        RETURN prior.admission_id; -- readback only; begin rechecks fresh authority before a first send
    END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(p_run,p_parent_run,p_parent,b.context_key,v_effect);
    PERFORM pg_advisory_xact_lock(hashtextextended(
        jsonb_build_array('dataforseo-paid-budget',v_tenant,b.context_key)::text,0));
    v_now:=clock_timestamp();
    PERFORM pipeline.require_dataforseo_installed_budget_v1(p_run,v_tenant,b.context_key,v_effect,v_cost,v_now);
    v_id:=gen_random_uuid();
    INSERT INTO pipeline.dataforseo_paid_owner_admissions_v2(
        admission_id,grant_request_id,run_id,tenant_id,context_key,operation_id,operation_instance,
        plan_hash,dispatch_execution_key,parent_workflow_id,parent_workflow_run_id,
        child_workflow_id,child_workflow_run_id,child_started_event_id,parent_sha256,child_sha256,
        command_sha256,command_hash,input_hash,command_bytes,max_cost_usd_micros,issued_by,issued_at,expires_at)
    VALUES(v_id,NULL,p_run,v_tenant,b.context_key,v_op||
        (CASE WHEN v_op='dataforseo.google_organic.search' THEN '@2' ELSE '@1' END),
        v_instance,b.plan_hash,v_key,
        b.parent_workflow_id,p_parent_run,'alegria-owner-operation-v2-'||v_key,p_child_run,p_child_started,
        v_parent_sha,v_child_sha,encode(public.digest(p_command,'sha256'),'hex'),p_command_hash,v_hash,
        p_command,v_cost,b.issued_by,v_now,least(b.expires_at,v_now+interval '10 minutes'));
    RETURN v_id;
END;
$admit$;
REVOKE ALL ON FUNCTION pipeline.admit_dataforseo_installed_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BIGINT,BYTEA,TEXT) FROM PUBLIC;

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
    IF NEW.grant_request_id IS NULL THEN
        -- Only the function-only paid owner may create this installed
        -- admission. Its authority is the independent exact Start row.
        IF NOT pipeline.one_step_is_separate_login_v1()
           OR pipeline.current_session_tenant_v1() IS DISTINCT FROM NEW.tenant_id
           OR NEW.issued_by=session_user OR NEW.revoked_at IS NOT NULL
           OR has_table_privilege(session_user,'pipeline.dataforseo_paid_owner_admissions_v2','INSERT')
           OR NOT EXISTS (
               SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
               WHERE b.run_id=NEW.run_id AND b.tenant_id=NEW.tenant_id
                 AND b.context_key=NEW.context_key AND b.issued_by=NEW.issued_by
                 AND b.policy_revision IS NOT NULL AND b.policy_start_sha256=NEW.parent_sha256
                 AND b.plan_hash=NEW.plan_hash AND b.parent_workflow_id=NEW.parent_workflow_id
                 AND b.revoked_at IS NULL AND NEW.expires_at<=b.expires_at
                 AND NEW.expires_at>clock_timestamp()
           )
           OR NOT pipeline.operation_dag_governance_matches_v2(
                NEW.run_id,NEW.tenant_id,NEW.context_key,NEW.parent_workflow_id,
                NEW.parent_workflow_run_id,NEW.plan_hash,NEW.parent_sha256,TRUE)
        THEN RAISE EXCEPTION 'DataForSEO installed admission identity denied' USING ERRCODE='AV001'; END IF;
        RETURN NEW;
    END IF;
    -- Historical independently granted runs retain their readback path;
    -- an installed-policy run cannot be issued through this branch.
    IF EXISTS (SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
        WHERE b.run_id=NEW.run_id AND b.policy_revision IS NOT NULL)
    THEN RAISE EXCEPTION 'DataForSEO installed run cannot use legacy grant' USING ERRCODE='AV001'; END IF;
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
       OR g.operation_revision IS DISTINCT FROM
            (CASE WHEN g.operation_id='dataforseo.google_organic.search' THEN 2 ELSE 1 END)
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
    v_now TIMESTAMPTZ;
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
    IF a.grant_request_id IS NULL THEN
        IF a.revoked_at IS NOT NULL OR a.expires_at<=clock_timestamp()
           OR NOT pipeline.operation_dag_governance_matches_v2(
                a.run_id,a.tenant_id,a.context_key,a.parent_workflow_id,
                a.parent_workflow_run_id,a.plan_hash,a.parent_sha256,TRUE)
        THEN RAISE EXCEPTION 'DataForSEO installed first POST lacks active History' USING ERRCODE='AV001'; END IF;
        -- The same timestamp is used for the UTC-day budget and its
        -- immutable reservation. Lock the whole context before counting.
        PERFORM pg_advisory_xact_lock(hashtextextended(
            jsonb_build_array('dataforseo-paid-budget',a.tenant_id,a.context_key)::text,0));
        v_now:=clock_timestamp();
        PERFORM pipeline.require_dataforseo_installed_budget_v1(
            a.run_id,a.tenant_id,a.context_key,CASE a.operation_id
                WHEN 'dataforseo.google_organic.search@2' THEN 'dataforseo.google_organic.paid_task_post'
                WHEN 'dataforseo.keyword_ideas.discover@1' THEN 'dataforseo.keyword_ideas.paid_task_post'
                WHEN 'dataforseo.keyword_metrics.query@1' THEN 'dataforseo.keyword_metrics.paid_task_post'
                WHEN 'dataforseo.competitor_domains.discover@1' THEN 'dataforseo.competitor_domains.paid_task_post'
                WHEN 'dataforseo.backlinks_summary.read@1' THEN 'dataforseo.backlinks_summary.paid_task_post'
                END,
            a.max_cost_usd_micros,v_now);
        INSERT INTO pipeline.dataforseo_paid_owner_attempts_v2(admission_id,tenant_id,started_at)
            VALUES(a.admission_id,a.tenant_id,v_now);
        RETURN 'started'; -- commit before POST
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

COMMIT;
