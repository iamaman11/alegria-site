-- Subject identity and workspace admission. No per-site grant or new owner.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE site.site_topic_revisions_v1 (
    topic_context TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    site_context TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    revision BIGINT NOT NULL CHECK(revision>0),
    topic JSONB NOT NULL CHECK(jsonb_typeof(topic)='object'),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL,
    dispatch_key TEXT NOT NULL CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(topic_context,revision),
    UNIQUE(run_id,instance)
);
CREATE INDEX site_topic_parent_v1
    ON site.site_topic_revisions_v1(site_context,topic_context,revision DESC);
ALTER TABLE site.site_topic_revisions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON site.site_topic_revisions_v1 FROM PUBLIC;
CREATE TRIGGER site_topic_revision_immutable_v1
    BEFORE UPDATE OR DELETE OR TRUNCATE ON site.site_topic_revisions_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.deny_tenant_ownership_mutation_v1();

-- Match the installed workspace against an actual registered site or topic.
-- A key prefix alone grants nothing. Legacy exact-context starts retain
-- their existing scope; a workspace cannot claim a different workspace's rows.
CREATE FUNCTION pipeline.site_architect_policy_context_matches_v1(
    p_installed TEXT,p_target TEXT,p_tenant TEXT)
RETURNS BOOLEAN LANGUAGE sql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
    SELECT coalesce(p_installed=p_target OR (
        p_installed COLLATE "C" ~ '^workspace[|][a-z0-9][a-z0-9_-]{0,63}$'
        AND EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
            WHERE o.context_key=p_target AND o.tenant_id=p_tenant)
        AND (
            EXISTS(SELECT 1 FROM site.site_project_revisions_v1 s
                WHERE s.site_context=p_target AND s.workspace_context=p_installed)
            OR EXISTS(SELECT 1 FROM site.site_topic_revisions_v1 t
                JOIN site.site_project_revisions_v1 s ON s.site_context=t.site_context
                WHERE t.topic_context=p_target AND s.workspace_context=p_installed)
        )
    ),FALSE)
$$;
REVOKE ALL ON FUNCTION pipeline.site_architect_policy_context_matches_v1(text,text,text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.require_site_architect_policy_start_v1(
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
    IF NOT FOUND OR b.tenant_id IS DISTINCT FROM v_tenant OR NOT pipeline.site_architect_policy_context_matches_v1(b.context_key,p_context,v_tenant)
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
        VALUES(p_parent_run,p_run,v_tenant,b.context_key,b.parent_workflow_id,
            'AlegriaOperationDagV2Workflow','alegria-operation-dag-v2',b.plan_hash,v_sha,b.expires_at);
    END IF;
    IF NOT pipeline.operation_dag_governance_matches_v2(p_run,v_tenant,b.context_key,
        b.parent_workflow_id,p_parent_run,b.plan_hash,v_sha,TRUE)
    THEN RAISE EXCEPTION 'Installed policy parent Run ID denied' USING ERRCODE='AV001'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_site_architect_policy_start_v1(UUID,TEXT,BYTEA,TEXT,TEXT) FROM PUBLIC;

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
                 AND a.tenant_id=v_tenant
                 AND a.context_key=(SELECT context_key FROM pipeline.operation_dag_business_runs_v1
                                    WHERE run_id=p_run AND tenant_id=v_tenant)
                 AND a.parent_run=p_parent_run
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

CREATE FUNCTION pipeline.commit_site_topic_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_workspace TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_topic JSONB;v_site TEXT;v_key TEXT;v_context TEXT;
    v_revision BIGINT;v_expected BIGINT;v_current BIGINT;
    v_old site.site_topic_revisions_v1%ROWTYPE;v_hash TEXT;
BEGIN
    v_workspace:=pipeline.require_site_project_workspace_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'site.topic.commit',
        'postgres.site.topic.commit','site.topic.commit_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_topic:=v_input->'topic';v_site:='site|'||(v_topic->>'site_key');
    v_key:=v_topic->>'topic_key';
    IF coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT pipeline.site_architect_policy_context_matches_v1(v_workspace,v_site,v_tenant)
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_input->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_topic->'revision') IS DISTINCT FROM 'number'
       OR coalesce(v_input->>'expected_revision','') !~ '^[0-9]{1,19}$'
       OR coalesce(v_topic->>'revision','') !~ '^[0-9]{1,19}$'
       OR (v_input->>'expected_revision')::numeric>=9223372036854775807
       OR (v_topic->>'revision')::numeric>9223372036854775807
       OR jsonb_typeof(v_topic->'title') IS DISTINCT FROM 'string'
       OR octet_length(v_topic->>'title') NOT BETWEEN 1 AND 256
       OR btrim(v_topic->>'title') IS DISTINCT FROM v_topic->>'title'
       OR (v_topic->>'title') ~ '[[:cntrl:]]'
       OR jsonb_typeof(v_topic->'purpose') IS DISTINCT FROM 'string'
       OR octet_length(v_topic->>'purpose') NOT BETWEEN 1 AND 2048
       OR btrim(v_topic->>'purpose') IS DISTINCT FROM v_topic->>'purpose'
       OR (v_topic->>'purpose') ~ '[[:cntrl:]]'
    THEN RAISE EXCEPTION 'site topic identity or shape denied' USING ERRCODE='AV001'; END IF;
    v_revision:=(v_topic->>'revision')::bigint;
    v_expected:=(v_input->>'expected_revision')::bigint;
    IF v_revision<1 OR v_revision-1<>v_expected THEN
        RAISE EXCEPTION 'site topic revision denied' USING ERRCODE='AV005';
    END IF;
    v_context:='topic|'||(v_topic->>'site_key')||'|'||v_key;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('site-topic|'||v_context,0));
    SELECT * INTO v_old FROM site.site_topic_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.topic_context<>v_context OR v_old.site_context<>v_site
           OR v_old.input_sha256<>v_hash OR v_old.dispatch_key<>p_dispatch
        THEN RAISE EXCEPTION 'site topic receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN jsonb_build_object('topic',v_old.topic,'dispatch_key',p_dispatch,
            'previous_revision',v_old.revision-1);
    END IF;
    SELECT coalesce(max(revision),0) INTO v_current FROM site.site_topic_revisions_v1
        WHERE topic_context=v_context AND site_context=v_site;
    IF v_current<>v_expected THEN RAISE EXCEPTION 'site topic stale revision' USING ERRCODE='AV005'; END IF;
    IF v_current=0 THEN
        INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
            VALUES(v_context,v_tenant);
    ELSIF NOT pipeline.site_architect_policy_context_matches_v1(v_workspace,v_context,v_tenant)
    THEN RAISE EXCEPTION 'site topic owner denied' USING ERRCODE='AV001'; END IF;
    INSERT INTO site.site_topic_revisions_v1(
        topic_context,site_context,revision,topic,run_id,instance,dispatch_key,input_sha256)
    VALUES(v_context,v_site,v_revision,v_topic,p_run,p_instance,p_dispatch,v_hash);
    RETURN jsonb_build_object('topic',v_topic,'dispatch_key',p_dispatch,'previous_revision',v_expected);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_site_topic_v1(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

-- The previous trigger required a DBA even inside a checked subject owner.
-- Keep administrative provisioning for old data, and allow the exact trusted
-- definer path for new topics. Untrusted logins cannot mutate ownership.
CREATE OR REPLACE FUNCTION pipeline.guard_topic_context_provision_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY INVOKER SET search_path=pg_catalog AS $$
BEGIN
    IF NEW.context_key NOT LIKE 'topic|%' THEN RETURN NEW; END IF;
    IF NEW.context_key COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NEW.provisioned_by IS DISTINCT FROM session_user
    THEN RAISE EXCEPTION 'topic context identity denied' USING ERRCODE='AV001'; END IF;
    IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname=session_user AND (rolsuper OR rolcreaterole))
    THEN RETURN NEW; END IF;
    IF current_user=session_user
       OR current_user IS DISTINCT FROM (SELECT pg_get_userbyid(proowner) FROM pg_proc
           WHERE oid='pipeline.commit_site_topic_v1(uuid,text,bytea,bytea,text,text)'::regprocedure)
       OR NOT has_function_privilege(session_user,
           'pipeline.commit_site_topic_v1(uuid,text,bytea,bytea,text,text)','EXECUTE')
       OR has_any_column_privilege(session_user,'pipeline.tenant_context_ownership','INSERT')
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM NEW.tenant_id
       OR NOT EXISTS(SELECT 1 FROM site.site_project_revisions_v1 s
           JOIN pipeline.tenant_context_ownership o ON o.context_key=s.site_context
           WHERE s.site_context='site|'||split_part(NEW.context_key,'|',2)
             AND o.tenant_id=NEW.tenant_id)
    THEN RAISE EXCEPTION 'topic context provisioning denied' USING ERRCODE='AV001'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_topic_context_provision_v1() FROM PUBLIC;

CREATE FUNCTION pipeline.list_site_topics_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_workspace TEXT;v_input JSONB;v_limit INTEGER;v_site TEXT;v_key TEXT;v_after TEXT;
    v_revision BIGINT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();v_result JSONB;
BEGIN
    v_workspace:=pipeline.require_site_project_workspace_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'site.topic.list',
        'postgres.site.topic.list','site.topic.list_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_site:='site|'||(v_input->>'site_key');
    v_key:=v_input->>'topic_key';v_after:=v_input->>'after';
    IF coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT pipeline.site_architect_policy_context_matches_v1(v_workspace,v_site,v_tenant)
       OR coalesce(v_input->>'limit','') !~ '^[0-9]{1,2}$'
       OR (v_input->>'limit')::integer NOT BETWEEN 1 AND 50
       OR (v_key IS NOT NULL AND v_key COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR (v_after IS NOT NULL AND v_after COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR (v_key IS NOT NULL AND v_after IS NOT NULL)
    THEN RAISE EXCEPTION 'site topic list denied' USING ERRCODE='AV001'; END IF;
    IF v_input->>'revision' IS NOT NULL THEN
        IF v_key IS NULL
           OR jsonb_typeof(v_input->'revision') IS DISTINCT FROM 'number'
           OR (v_input->>'revision') !~ '^[0-9]{1,19}$'
           OR (v_input->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'exact metadata revision denied' USING ERRCODE='AV003'; END IF;
        v_revision:=(v_input->>'revision')::bigint;
    END IF;
    v_limit:=(v_input->>'limit')::integer;
    WITH current_topics AS (
        SELECT DISTINCT ON (r.topic_context COLLATE "C") r.topic_context,r.topic
        FROM site.site_topic_revisions_v1 r
        JOIN pipeline.tenant_context_ownership o ON o.context_key=r.topic_context AND o.tenant_id=v_tenant
        WHERE r.site_context=v_site
          AND (v_key IS NULL OR r.topic->>'topic_key'=v_key)
          AND (v_revision IS NULL OR r.revision=v_revision)
          AND (v_after IS NULL OR (r.topic->>'topic_key') COLLATE "C">v_after COLLATE "C")
        ORDER BY r.topic_context COLLATE "C",r.revision DESC
        LIMIT v_limit+1
    ), visible AS (
        SELECT * FROM current_topics ORDER BY topic_context COLLATE "C" LIMIT v_limit
    )
    SELECT jsonb_build_object('site_key',v_input->>'site_key','topics',coalesce(
        (SELECT jsonb_agg(topic ORDER BY topic_context COLLATE "C") FROM visible),'[]'::jsonb),
        'next_after',CASE WHEN (SELECT count(*) FROM current_topics)>v_limit
            THEN (SELECT max((topic->>'topic_key') COLLATE "C") FROM visible) ELSE NULL END)
    INTO v_result;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.list_site_topics_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;
-- Authored sources have their own exact immutable topic receipt. A workspace
-- Start must not hide that source from later independent reads. Captured raw
-- source receipts do not yet have equivalent target lineage; keep their
-- existing exact-context predicate unchanged until their own migration.
CREATE OR REPLACE FUNCTION pipeline.source_catalog_rows_v1(
    v_context TEXT,v_tenant TEXT,v_source TEXT,v_snapshot TEXT,
    v_after_source TEXT,v_after_snapshot TEXT,v_limit INTEGER,v_filter JSONB DEFAULT '{}'::jsonb)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(q.doc ORDER BY q.source_key COLLATE "C",q.snapshot_ref COLLATE "C"),'[]'::jsonb)
    FROM (
        SELECT all_sources.source_key,all_sources.snapshot_ref,all_sources.doc
        FROM (
            SELECT 'authored:'||a.source_key AS source_key,a.snapshot_key AS snapshot_ref,
                jsonb_build_object('kind','authored','summary',a.summary,
                    'latest_observed_at_utc_seconds',observations.latest_observed,
                    'observation_count',observations.observation_count,
                    'recorded_at_utc_seconds',floor(extract(epoch FROM a.recorded_at))::bigint) AS doc
            FROM kb.authored_source_snapshots_v1 a
            JOIN LATERAL (
                SELECT max(r.observed_at_utc_seconds) AS latest_observed,
                    count(DISTINCT r.observed_at_utc_seconds) AS observation_count
                FROM pipeline.authored_source_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE r.context_key=a.context_key AND r.source_key=a.source_key
                    AND r.snapshot_key=a.snapshot_key AND b.tenant_id=v_tenant
                    AND pipeline.site_architect_policy_context_matches_v1(
                        b.context_key,r.context_key,v_tenant)
            ) observations ON observations.observation_count>0
            WHERE a.context_key=v_context AND a.summary#>>'{scope,tenant_id}'=v_tenant
              AND (v_filter->>'origin' IS NULL OR a.summary->>'origin'=v_filter->>'origin')
              AND (v_filter->>'observed_from_utc_seconds' IS NULL OR
                  (a.summary->>'observed_at_utc_seconds')::numeric >= (v_filter->>'observed_from_utc_seconds')::numeric)
              AND (v_filter->>'observed_to_utc_seconds' IS NULL OR
                  (a.summary->>'observed_at_utc_seconds')::numeric <= (v_filter->>'observed_to_utc_seconds')::numeric)
              AND (v_filter->>'query' IS NULL OR
                  strpos(lower(a.material->>'text'),lower(v_filter->>'query'))>0 OR
                  strpos(lower(a.summary->>'origin_reference'),lower(v_filter->>'query'))>0)
            UNION ALL
            SELECT p.final_url,format('pg-page:%s:%s',p.id,p.content_hash),
                jsonb_build_object('kind','captured','source_key',p.final_url,
                    'snapshot_ref',format('pg-page:%s:%s',p.id,p.content_hash),
                    'requested_url',p.url,'redirect_chain',p.redirect_chain,
                    'content_type',p.content_type,'content_hash',p.content_hash,
                    'observed_at_utc_seconds',floor(extract(epoch FROM p.snapshot_at))::bigint,
                    'recorded_at_utc_seconds',floor(extract(epoch FROM r.recorded_at))::bigint,
                    'section_ids',to_jsonb(r.section_ids))
            FROM raw.pages p
            JOIN pipeline.raw_source_registration_receipts_v1 r ON r.page_id=p.id
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE p.tenant_id=v_tenant AND r.tenant_id=v_tenant
              AND b.tenant_id=v_tenant AND b.context_key=v_context
              AND (v_filter->>'origin' IS NULL OR v_filter->>'origin'='captured')
              AND (v_filter->>'observed_from_utc_seconds' IS NULL OR
                  floor(extract(epoch FROM p.snapshot_at)) >= (v_filter->>'observed_from_utc_seconds')::numeric)
              AND (v_filter->>'observed_to_utc_seconds' IS NULL OR
                  floor(extract(epoch FROM p.snapshot_at)) <= (v_filter->>'observed_to_utc_seconds')::numeric)
              AND (v_filter->>'query' IS NULL OR
                  strpos(lower(p.final_url),lower(v_filter->>'query'))>0 OR
                  strpos(lower(p.url),lower(v_filter->>'query'))>0 OR
                  EXISTS(SELECT 1 FROM raw.sections s WHERE s.page_id=p.id
                      AND s.tenant_id=v_tenant AND s.id=ANY(r.section_ids)
                      AND strpos(lower(s.content_md),lower(v_filter->>'query'))>0))
              AND r.final_url=p.final_url AND p.final_url LIKE 'https://%'
              AND p.source_observation->>'capture_dispatch_key'=r.capture_dispatch_key
              AND p.source_observation->>'capture_sha256'=r.capture_sha256
              AND p.source_observation->>'registration_dispatch_key'=r.dispatch_key
        ) all_sources
        WHERE (v_source IS NULL OR all_sources.source_key=v_source)
          AND (v_snapshot IS NULL OR all_sources.snapshot_ref=v_snapshot)
          AND (v_after_source IS NULL OR
              (all_sources.source_key COLLATE "C",all_sources.snapshot_ref COLLATE "C")>
              (v_after_source COLLATE "C",v_after_snapshot COLLATE "C"))
        ORDER BY all_sources.source_key COLLATE "C",all_sources.snapshot_ref COLLATE "C"
        LIMIT v_limit
    ) q
$$;
REVOKE ALL ON FUNCTION pipeline.source_catalog_rows_v1(TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,INTEGER,JSONB) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.source_observation_rows_v1(
    v_context TEXT,v_tenant TEXT,v_source TEXT)
RETURNS TABLE(snapshot_ref TEXT,observed_at BIGINT,recorded_at BIGINT)
LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
            SELECT r.snapshot_key AS snapshot_ref,r.observed_at_utc_seconds AS observed_at,
                floor(extract(epoch FROM min(r.recorded_at)))::bigint AS recorded_at
            FROM pipeline.authored_source_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            JOIN kb.authored_source_snapshots_v1 a ON a.context_key=r.context_key
                AND a.source_key=r.source_key AND a.snapshot_key=r.snapshot_key
            WHERE r.context_key=v_context AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(
                  b.context_key,r.context_key,v_tenant)
              AND a.summary#>>'{scope,tenant_id}'=v_tenant AND 'authored:'||r.source_key=v_source
            GROUP BY r.snapshot_key,r.observed_at_utc_seconds
            UNION ALL
            SELECT format('pg-page:%s:%s',p.id,p.content_hash),
                floor(extract(epoch FROM p.snapshot_at))::bigint,
                floor(extract(epoch FROM r.recorded_at))::bigint
            FROM raw.pages p
            JOIN pipeline.raw_source_registration_receipts_v1 r ON r.page_id=p.id
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE p.tenant_id=v_tenant AND r.tenant_id=v_tenant
              AND b.tenant_id=v_tenant AND b.context_key=v_context
              AND r.final_url=p.final_url AND p.final_url=v_source AND p.final_url LIKE 'https://%'
              AND p.source_observation->>'capture_dispatch_key'=r.capture_dispatch_key
              AND p.source_observation->>'capture_sha256'=r.capture_sha256
              AND p.source_observation->>'registration_dispatch_key'=r.dispatch_key

$$;
REVOKE ALL ON FUNCTION pipeline.source_observation_rows_v1(TEXT,TEXT,TEXT) FROM PUBLIC;

COMMIT;
