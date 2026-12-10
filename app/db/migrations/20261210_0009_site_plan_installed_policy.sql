-- Installed workspace policy for the existing atomic planning writer.
BEGIN;
SET LOCAL lock_timeout='5s';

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
           AND ((has_any_column_privilege(session_user,t.oid,'INSERT')
               AND NOT (p_effect='evidence.raw_source.register'
                 AND n.nspname='raw' AND t.relname IN ('pages','sections'))
               AND NOT (p_effect='postgres.site_plan.commit'
                 AND has_function_privilege(session_user,
                   'pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text)','EXECUTE') AND (n.nspname||'.'||t.relname) IN (
                  'site.site_scopes','site.keyword_clusters','site.page_blueprints','site.page_nodes',
                  'site.link_recommendations','site.cannibalization_conflicts',
                  'site.navigation_trees','site.silo_groups','site.navigation_items',
                  'monitoring.seo_rebuild_dependencies','system.sync_outbox')))
             OR (has_any_column_privilege(session_user,t.oid,'UPDATE')
               AND NOT (p_effect='postgres.site_plan.commit'
                 AND has_function_privilege(session_user,
                   'pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text)','EXECUTE') AND (n.nspname||'.'||t.relname) IN (
                  'site.site_scopes','site.keyword_clusters','site.page_blueprints','site.page_nodes',
                  'site.link_recommendations','site.cannibalization_conflicts',
                  'site.navigation_trees','site.silo_groups','site.navigation_items',
                  'monitoring.seo_rebuild_dependencies','system.sync_outbox')))
             OR (has_table_privilege(session_user,t.oid,'DELETE')
               AND NOT (p_effect='postgres.site_plan.commit'
                 AND has_function_privilege(session_user,
                   'pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text)','EXECUTE') AND n.nspname='site' AND t.relname='navigation_items'))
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

CREATE OR REPLACE FUNCTION pipeline.require_site_architect_single_external_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_context TEXT,p_operation TEXT,p_owner TEXT,p_effect TEXT,p_schema TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_parent JSONB;v_node JSONB;v_artifact TEXT;v_source JSONB;v_binding JSONB;
    v_port TEXT:=CASE WHEN p_operation='planning.site_plan.commit' THEN 'changes' ELSE 'input' END;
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
    v_binding:=v_node->'inputs'->v_port;
    v_artifact:=v_binding->>'artifact';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',1)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(p_effect)
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object(v_port,v_binding)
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
               WHERE a.run_id=p_run AND a.instance=p_instance AND a.port=v_port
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

-- Replace the former grant-only admission, retaining the canonical write
-- transaction and immutable receipt. Existing historical receipts are data,
-- not permission to start new effects.
DROP FUNCTION pipeline.prepare_site_plan_commit_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA,TEXT);
CREATE FUNCTION pipeline.prepare_site_plan_commit_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_parent BYTEA,p_changes BYTEA,p_scope TEXT)
RETURNS TABLE(receipt_id UUID,changes_sha256 TEXT,page_count INTEGER,
    link_count INTEGER,retired_page_count INTEGER,diagnostic_conflict_keys TEXT[])
LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE b RECORD;g RECORD;r RECORD;
    v_changes JSONB;v_scope JSONB;v_context TEXT;v_hash TEXT;v_parent_sha TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_changes IS NULL OR octet_length(p_changes) NOT BETWEEN 1 AND 524288
       OR coalesce(p_scope,'') COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['context_key','subject_kind','site_key','topic_key']) c
          WHERE has_column_privilege(session_user,'site.site_scopes',c,'INSERT')
             OR has_column_privilege(session_user,'site.site_scopes',c,'UPDATE'))
       OR has_column_privilege(session_user,'site.site_scopes','scope_signature','UPDATE')
    THEN RAISE EXCEPTION 'site plan owner identity denied' USING ERRCODE='AV001'; END IF;
    v_changes:=convert_from(p_changes,'UTF8')::jsonb;
    v_scope:=v_changes#>'{source,current,scope}';
    IF jsonb_typeof(v_scope) IS DISTINCT FROM 'object'
       OR (v_scope->>'scope_signature' IS NOT NULL AND v_scope->>'scope_signature'<>p_scope)
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_changes#>'{tree,page_nodes}') n
            WHERE n->>'scope_signature' IS DISTINCT FROM p_scope)
    THEN RAISE EXCEPTION 'site plan scope bytes denied' USING ERRCODE='AV001'; END IF;
    IF v_scope ? 'site_key' THEN
        v_context:='topic|'||(v_scope->>'site_key')||'|'||(v_scope->>'topic_key');
        IF coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
           OR v_scope ?| ARRAY['country_code','visa_type','applicant_profile']
           OR coalesce(lower(btrim(v_scope->>'market')),'') COLLATE "C" !~ '^[a-z0-9_-]{1,64}$'
           OR coalesce(lower(btrim(v_scope->>'locale')),'') COLLATE "C" !~ '^[a-z0-9_-]{1,64}$'
        THEN RAISE EXCEPTION 'site plan topic selector denied' USING ERRCODE='AV001'; END IF;
    ELSE
        SELECT s.context_key INTO v_context FROM site.site_scopes s
            WHERE s.scope_signature=p_scope AND s.subject_kind='visa';
        IF v_context IS NULL THEN RAISE EXCEPTION 'site plan scope unavailable' USING ERRCODE='AV001'; END IF;
    END IF;
    v_hash:=encode(public.digest(p_changes,'sha256'),'hex');
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    IF NOT FOUND OR b.tenant_id IS DISTINCT FROM p_tenant
       OR b.policy_revision IS NULL OR b.policy_start_sha256 IS DISTINCT FROM v_parent_sha
       OR b.issued_by=session_user
       OR NOT pipeline.site_architect_policy_context_matches_v1(b.context_key,v_context,p_tenant)
    THEN RAISE EXCEPTION 'site plan installed Start denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO r FROM pipeline.site_plan_commit_receipts_v1 rr
        WHERE rr.run_id=p_run AND rr.instance_id=p_instance;
    IF r.receipt_id IS NOT NULL THEN
        SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2 h
            WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=p_run;
        IF NOT FOUND OR r.recorded_by<>session_user OR r.tenant_id<>p_tenant
           OR r.context_key<>v_context OR r.parent_run<>p_parent_run
           OR r.scope_signature<>p_scope OR r.changes_sha256<>v_hash OR r.page_count IS NULL
           OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,b.context_key,
                b.parent_workflow_id,p_parent_run,b.plan_hash,v_parent_sha,FALSE)
        THEN RAISE EXCEPTION 'site plan receipt replay mismatch' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT r.receipt_id,r.changes_sha256,r.page_count,r.link_count,
            r.retired_page_count,r.diagnostic_conflict_keys;
        RETURN;
    END IF;

    -- The shared technical gate proves the exact External or Produced input,
    -- immutable Start and installed effect rights. No per-plan approval.
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_changes,p_instance,v_context,
        'planning.site_plan.commit','postgres_store','postgres.site_plan.commit','planning.site_changes');
    LOCK TABLE site.site_scopes,site.page_blueprints,site.keyword_clusters,
        site.page_nodes,site.cms_pages,site.link_recommendations,
        site.cannibalization_conflicts IN SHARE ROW EXCLUSIVE MODE;

    -- First real plan: establish its exact registered topic and locale in
    -- this transaction. A stale snapshot or failed write rolls this back.
    IF v_scope ? 'site_key' AND NOT EXISTS(
        SELECT 1 FROM site.site_scopes s WHERE s.scope_signature=p_scope) THEN
        IF jsonb_array_length(v_changes#>'{tree,page_nodes}') IS NULL
           OR jsonb_array_length(v_changes#>'{tree,page_nodes}')=0
           OR NOT EXISTS(SELECT 1 FROM site.site_topic_revisions_v1 t
                JOIN LATERAL (SELECT s.project FROM site.site_project_revisions_v1 s
                    WHERE s.site_context=t.site_context ORDER BY s.revision DESC LIMIT 1) p ON TRUE
                WHERE t.topic_context=v_context AND p.project->'locales' ? lower(btrim(v_scope->>'locale')))
           OR EXISTS(SELECT 1 FROM site.site_scopes s WHERE s.subject_kind='topic'
                AND s.site_key=v_scope->>'site_key' AND s.topic_key=v_scope->>'topic_key'
                AND s.market=lower(btrim(v_scope->>'market')) AND s.locale=lower(btrim(v_scope->>'locale')))
        THEN RAISE EXCEPTION 'first site plan identity or locale denied' USING ERRCODE='AV001'; END IF;
        INSERT INTO site.site_scopes(scope_signature,market,locale,subject_kind,site_key,topic_key,context_key)
        VALUES(p_scope,lower(btrim(v_scope->>'market')),lower(btrim(v_scope->>'locale')),
            'topic',v_scope->>'site_key',v_scope->>'topic_key',v_context);
    END IF;
    IF NOT EXISTS(
        SELECT 1 FROM site.site_scopes s
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
        LEFT JOIN kb.visa_contexts c ON c.context_key=s.visa_context_key
        WHERE s.scope_signature=p_scope AND s.context_key=v_context
          AND o.tenant_id=p_tenant AND s.status='active'
          AND (
            (s.subject_kind='visa' AND c.status='active'
             AND NOT (v_scope ? 'site_key' OR v_scope ? 'topic_key')
             AND s.market=v_scope->>'market' AND s.locale=v_scope->>'locale'
             AND s.country_code=v_scope->>'country_code' AND s.visa_type=v_scope->>'visa_type'
             AND s.applicant_profile=v_scope->>'applicant_profile'
             AND c.country_code=s.country_code AND c.visa_family=s.visa_type)
            OR
            (s.subject_kind='topic'
             AND NOT (v_scope ?| ARRAY['country_code','visa_type','applicant_profile'])
             AND s.market=lower(btrim(v_scope->>'market'))
             AND s.locale=lower(btrim(v_scope->>'locale'))
             AND s.site_key=v_scope->>'site_key' AND s.topic_key=v_scope->>'topic_key'
             AND s.context_key='topic|'||s.site_key||'|'||s.topic_key)
          )
    ) THEN RAISE EXCEPTION 'site plan context/scope ownership denied' USING ERRCODE='AV001'; END IF;
    RETURN QUERY INSERT INTO pipeline.site_plan_commit_receipts_v1 AS staged(
        run_id,instance_id,tenant_id,context_key,parent_run,scope_signature,changes_sha256)
    VALUES(p_run,p_instance,p_tenant,v_context,p_parent_run,p_scope,v_hash)
    RETURNING staged.receipt_id,staged.changes_sha256,staged.page_count,staged.link_count,
        staged.retired_page_count,staged.diagnostic_conflict_keys;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_site_plan_commit_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE OR REPLACE FUNCTION site.guard_topic_scope_identity_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='UPDATE' AND (OLD.subject_kind='topic' OR NEW.subject_kind='topic') THEN
        IF (OLD.scope_signature,OLD.subject_kind,OLD.context_key,OLD.market,OLD.locale,
            OLD.site_key,OLD.topic_key,OLD.country_code,OLD.visa_type,OLD.applicant_profile)
           IS DISTINCT FROM
           (NEW.scope_signature,NEW.subject_kind,NEW.context_key,NEW.market,NEW.locale,
            NEW.site_key,NEW.topic_key,NEW.country_code,NEW.visa_type,NEW.applicant_profile)
        THEN RAISE EXCEPTION 'topic site scope identity is immutable' USING ERRCODE='AV001'; END IF;
    ELSIF TG_OP='INSERT' AND NEW.subject_kind='topic' THEN
        IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname=session_user AND (rolsuper OR rolcreaterole))
        THEN RETURN NEW; END IF;
        IF current_user=session_user
           OR current_user IS DISTINCT FROM (SELECT pg_get_userbyid(proowner) FROM pg_proc
              WHERE oid='pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text)'::regprocedure)
           OR NOT has_function_privilege(session_user,
               'pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text)','EXECUTE')
           OR has_column_privilege(session_user,'site.site_scopes','context_key','INSERT')
           OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
              WHERE o.context_key=NEW.context_key AND o.tenant_id=pipeline.current_session_tenant_v1())
           OR NOT EXISTS(SELECT 1 FROM site.site_topic_revisions_v1 t
              JOIN LATERAL (SELECT s.project FROM site.site_project_revisions_v1 s
                  WHERE s.site_context=t.site_context ORDER BY s.revision DESC LIMIT 1) p ON TRUE
              WHERE t.topic_context=NEW.context_key AND p.project->'locales' ? NEW.locale)
        THEN RAISE EXCEPTION 'topic site scope provisioning denied' USING ERRCODE='AV001'; END IF;
    END IF;
    RETURN NEW;
END;
$$;

COMMIT;
