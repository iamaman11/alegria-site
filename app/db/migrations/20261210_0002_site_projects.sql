-- Site metadata shares the existing immutable context ownership and exact
-- installed policy. The installation provisions one workspace, not each site.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE site.site_project_revisions_v1 (
    site_context TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    workspace_context TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    revision BIGINT NOT NULL CHECK(revision>0),
    project JSONB NOT NULL CHECK(jsonb_typeof(project)='object'),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL,
    dispatch_key TEXT NOT NULL CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(site_context,revision),
    UNIQUE(run_id,instance)
);
CREATE INDEX site_project_workspace_v1
    ON site.site_project_revisions_v1(workspace_context,site_context,revision DESC);
ALTER TABLE site.site_project_revisions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON site.site_project_revisions_v1 FROM PUBLIC;
CREATE TRIGGER site_project_revision_immutable_v1
    BEFORE UPDATE OR DELETE OR TRUNCATE ON site.site_project_revisions_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.deny_tenant_ownership_mutation_v1();

CREATE FUNCTION pipeline.require_site_project_workspace_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_operation TEXT,p_effect TEXT,p_schema TEXT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_workspace TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    SELECT context_key INTO v_workspace FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant;
    IF v_tenant IS NULL OR coalesce(v_workspace,'') COLLATE "C" !~ '^workspace[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR convert_from(p_input,'UTF8')::jsonb->>'tenant_id' IS DISTINCT FROM v_tenant
    THEN RAISE EXCEPTION 'site project workspace denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_workspace,p_operation,
        'postgres_store',p_effect,p_schema);
    RETURN v_workspace;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_site_project_workspace_v1(uuid,text,bytea,bytea,text,text,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.commit_site_project_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_workspace TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_project JSONB;v_key TEXT;v_context TEXT;
    v_revision BIGINT;v_expected BIGINT;v_current BIGINT;
    v_old site.site_project_revisions_v1%ROWTYPE;
    v_hash TEXT;
BEGIN
    v_workspace:=pipeline.require_site_project_workspace_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'site.project.commit',
        'postgres.site.project.commit','site.project.commit_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_project:=v_input->'project';v_key:=v_project->>'site_key';
    IF coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_input->>'expected_revision','') !~ '^[0-9]{1,19}$'
       OR coalesce(v_project->>'revision','') !~ '^[0-9]{1,19}$'
       OR jsonb_typeof(v_project->'title') IS DISTINCT FROM 'string'
       OR octet_length(v_project->>'title') NOT BETWEEN 1 AND 256
       OR btrim(v_project->>'title') IS DISTINCT FROM v_project->>'title'
       OR (v_project->>'title') ~ '[[:cntrl:]]'
       OR jsonb_typeof(v_project->'purpose') IS DISTINCT FROM 'string'
       OR octet_length(v_project->>'purpose') NOT BETWEEN 1 AND 2048
       OR btrim(v_project->>'purpose') IS DISTINCT FROM v_project->>'purpose'
       OR (v_project->>'purpose') ~ '[[:cntrl:]]'
       OR jsonb_typeof(v_project->'locales') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'site project shape denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(v_project->'locales') NOT BETWEEN 1 AND 16
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_project->'locales') l
         WHERE jsonb_typeof(l) IS DISTINCT FROM 'string'
           OR octet_length(l#>>'{}') NOT BETWEEN 1 AND 64
           OR (l#>>'{}') COLLATE "C" !~ '^[a-z0-9]+(-[a-z0-9]+)*$')
       OR jsonb_array_length(v_project->'locales')<>
         (SELECT count(DISTINCT l) FROM jsonb_array_elements(v_project->'locales') l)
    THEN RAISE EXCEPTION 'site project locales denied' USING ERRCODE='AV001'; END IF;
    v_revision:=(v_project->>'revision')::bigint;
    v_expected:=(v_input->>'expected_revision')::bigint;
    IF v_revision<1 OR v_revision-1<>v_expected THEN
        RAISE EXCEPTION 'site project revision denied' USING ERRCODE='AV005';
    END IF;
    v_context:='site|'||v_key;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('site-project|'||v_context,0));
    SELECT * INTO v_old FROM site.site_project_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.site_context<>v_context OR v_old.workspace_context<>v_workspace
           OR v_old.input_sha256<>v_hash OR v_old.dispatch_key<>p_dispatch
        THEN RAISE EXCEPTION 'site project receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN jsonb_build_object('project',v_old.project,'dispatch_key',p_dispatch,
            'previous_revision',v_old.revision-1);
    END IF;
    IF EXISTS(SELECT 1 FROM site.site_project_revisions_v1
        WHERE site_context=v_context AND workspace_context<>v_workspace)
    THEN RAISE EXCEPTION 'site project scope denied' USING ERRCODE='AV001'; END IF;
    SELECT coalesce(max(revision),0) INTO v_current FROM site.site_project_revisions_v1
        WHERE site_context=v_context AND workspace_context=v_workspace;
    IF v_current<>v_expected THEN RAISE EXCEPTION 'site project stale revision' USING ERRCODE='AV005'; END IF;
    IF v_current=0 THEN
        -- Do not claim a previously provisioned site (even of this tenant).
        INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
            VALUES(v_context,v_tenant);
    ELSIF NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
        WHERE context_key=v_context AND tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'site project owner denied' USING ERRCODE='AV001'; END IF;
    INSERT INTO site.site_project_revisions_v1(
        site_context,workspace_context,revision,project,run_id,instance,dispatch_key,input_sha256)
    VALUES(v_context,v_workspace,v_revision,v_project,p_run,p_instance,p_dispatch,v_hash);
    RETURN jsonb_build_object('project',v_project,'dispatch_key',p_dispatch,'previous_revision',v_expected);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_site_project_v1(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

-- The graph stage reserved site identities for DBA provisioning. Site
-- Architect now creates them in its own exact policy-admitted transaction.
-- Retain canonical identities, the restricted definer path, and the ban on
-- direct table writes. No permission is conferred by a site-key prefix.
CREATE OR REPLACE FUNCTION pipeline.guard_site_graph_context_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY INVOKER SET search_path=pg_catalog AS $$
BEGIN
    IF NEW.context_key NOT LIKE 'site|%' THEN RETURN NEW; END IF;
    IF NEW.context_key COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NEW.provisioned_by IS DISTINCT FROM session_user
    THEN RAISE EXCEPTION 'site context identity denied' USING ERRCODE='AV001'; END IF;
    IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname=session_user AND (rolsuper OR rolcreaterole))
    THEN RETURN NEW; END IF;
    IF current_user=session_user
       OR current_user IS DISTINCT FROM (SELECT pg_get_userbyid(proowner) FROM pg_proc
           WHERE oid='pipeline.commit_site_project_v1(uuid,text,bytea,bytea,text,text)'::regprocedure)
       OR NOT has_function_privilege(session_user,
           'pipeline.commit_site_project_v1(uuid,text,bytea,bytea,text,text)','EXECUTE')
       OR has_any_column_privilege(session_user,'pipeline.tenant_context_ownership','INSERT')
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM NEW.tenant_id
    THEN RAISE EXCEPTION 'site context provisioning denied' USING ERRCODE='AV001'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_site_graph_context_v1() FROM PUBLIC;

CREATE FUNCTION pipeline.list_site_projects_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_workspace TEXT;v_input JSONB;v_limit INTEGER;v_key TEXT;v_after TEXT;
    v_revision BIGINT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();v_result JSONB;
BEGIN
    v_workspace:=pipeline.require_site_project_workspace_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'site.project.list',
        'postgres.site.project.list','site.project.list_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_key:=v_input->>'site_key';v_after:=v_input->>'after';
    IF coalesce(v_input->>'limit','') !~ '^[0-9]{1,2}$'
       OR (v_input->>'limit')::integer NOT BETWEEN 1 AND 50
       OR (v_key IS NOT NULL AND v_key COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR (v_after IS NOT NULL AND v_after COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR (v_key IS NOT NULL AND v_after IS NOT NULL)
    THEN RAISE EXCEPTION 'site project list denied' USING ERRCODE='AV001'; END IF;
    IF v_input->>'revision' IS NOT NULL THEN
        IF v_key IS NULL
           OR jsonb_typeof(v_input->'revision') IS DISTINCT FROM 'number'
           OR (v_input->>'revision') !~ '^[0-9]{1,19}$'
           OR (v_input->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'exact metadata revision denied' USING ERRCODE='AV003'; END IF;
        v_revision:=(v_input->>'revision')::bigint;
    END IF;
    v_limit:=(v_input->>'limit')::integer;
    WITH current_projects AS (
        SELECT DISTINCT ON (r.site_context COLLATE "C") r.site_context,r.project
        FROM site.site_project_revisions_v1 r
        JOIN pipeline.tenant_context_ownership o ON o.context_key=r.site_context AND o.tenant_id=v_tenant
        WHERE r.workspace_context=v_workspace
          AND (v_key IS NULL OR r.site_context='site|'||v_key)
          AND (v_revision IS NULL OR r.revision=v_revision)
          AND (v_after IS NULL OR r.site_context COLLATE "C">('site|'||v_after) COLLATE "C")
        ORDER BY r.site_context COLLATE "C",r.revision DESC
        LIMIT v_limit+1
    ), visible AS (
        SELECT * FROM current_projects ORDER BY site_context COLLATE "C" LIMIT v_limit
    )
    SELECT jsonb_build_object('sites',coalesce(
        (SELECT jsonb_agg(project ORDER BY site_context COLLATE "C") FROM visible),'[]'::jsonb),
        'next_after',CASE WHEN (SELECT count(*) FROM current_projects)>v_limit
            THEN (SELECT max((project->>'site_key') COLLATE "C") FROM visible) ELSE NULL END)
    INTO v_result;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.list_site_projects_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;
COMMIT;
