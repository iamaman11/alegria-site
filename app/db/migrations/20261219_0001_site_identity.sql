-- Keep the existing immutable revision log, advisory lock and v1 list projection.
BEGIN;
SET LOCAL lock_timeout='5s';
ALTER TABLE site.site_project_revisions_v1 ADD COLUMN brief jsonb;

-- A v1 writer does not know how to preserve the extended editorial settings.
CREATE FUNCTION pipeline.check_site_brief_v1() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE k text; v jsonb; settings jsonb;
BEGIN
    IF NEW.brief IS NULL THEN
        IF NEW.revision>1 AND EXISTS(SELECT FROM site.site_project_revisions_v1
            WHERE site_context=NEW.site_context AND revision=NEW.revision-1 AND brief IS NOT NULL)
        THEN RAISE EXCEPTION 'Use versioned site settings' USING ERRCODE='AV005'; END IF;
        RETURN NEW;
    END IF;
    settings:=(NEW.project-ARRAY['site_key','revision']) || NEW.brief;
    IF jsonb_typeof(NEW.brief) IS DISTINCT FROM 'object'
       OR NEW.brief-ARRAY['audience','visitor_tasks','markets'] <> '{}'::jsonb
    THEN RAISE EXCEPTION 'Invalid site brief' USING ERRCODE='AV001'; END IF;
    FOREACH k IN ARRAY ARRAY['title','purpose','audience'] LOOP
        IF jsonb_typeof(settings->k) IS DISTINCT FROM 'string'
           OR octet_length(settings->>k) NOT BETWEEN 1 AND (CASE k WHEN 'title' THEN 256 ELSE 2048 END)
           OR (settings->>k) ~ '(^[[:space:]]|[[:space:]]$|[[:cntrl:]])'
        THEN RAISE EXCEPTION 'Invalid site description' USING ERRCODE='AV001'; END IF;
    END LOOP;
    FOREACH k IN ARRAY ARRAY['visitor_tasks','locales','markets'] LOOP
        v:=settings->k;
        IF jsonb_typeof(v) IS DISTINCT FROM 'array'
        THEN RAISE EXCEPTION 'Invalid site list' USING ERRCODE='AV001'; END IF;
        IF jsonb_array_length(v) NOT BETWEEN 1 AND 16
           OR jsonb_array_length(v)<>(SELECT count(DISTINCT x) FROM jsonb_array_elements(v) x)
           OR EXISTS(SELECT FROM jsonb_array_elements(v) x
               WHERE jsonb_typeof(x)<>'string'
                 OR octet_length(x#>>'{}') NOT BETWEEN 1 AND
                     (CASE k WHEN 'locales' THEN 64 WHEN 'markets' THEN 128 ELSE 512 END)
                 OR (x#>>'{}') ~ '(^[[:space:]]|[[:space:]]$|[[:cntrl:]])'
                 OR (k='locales' AND (x#>>'{}') COLLATE "C" !~ '^[a-z0-9]+(-[a-z0-9]+)*$'))
        THEN RAISE EXCEPTION 'Invalid site values' USING ERRCODE='AV001'; END IF;
    END LOOP;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.check_site_brief_v1() FROM PUBLIC;
CREATE TRIGGER check_site_brief_v1 BEFORE INSERT ON site.site_project_revisions_v1
    FOR EACH ROW EXECUTE FUNCTION pipeline.check_site_brief_v1();

CREATE FUNCTION pipeline.site_identity_snapshot_v1(r site.site_project_revisions_v1, tenant text)
RETURNS jsonb LANGUAGE sql IMMUTABLE SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('tenant_id',tenant,'site_key',r.project->'site_key',
        'revision',r.revision,'settings',(r.project-ARRAY['site_key','revision']) || r.brief)
$$;
REVOKE ALL ON FUNCTION pipeline.site_identity_snapshot_v1(site.site_project_revisions_v1,text) FROM PUBLIC;

CREATE FUNCTION pipeline.write_site_identity_v1(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_dispatch text,p_instance text,p_create boolean)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    tenant text:=pipeline.current_session_tenant_v1();
    workspace text; ctx text; body jsonb; settings jsonb; delta jsonb;
    expected bigint; digest text; r site.site_project_revisions_v1%ROWTYPE;
BEGIN
    IF octet_length(p_input)>65536 OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Invalid site input' USING ERRCODE='AV001'; END IF;
    body:=convert_from(p_input,'UTF8')::jsonb;
    SELECT context_key INTO workspace FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=tenant;
    IF tenant IS NULL OR body->>'tenant_id' IS DISTINCT FROM tenant
       OR coalesce(workspace,'') COLLATE "C" !~ '^workspace[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR jsonb_typeof(body->'site_key') IS DISTINCT FROM 'string'
       OR coalesce(body->>'site_key','') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
    THEN RAISE EXCEPTION 'Invalid site workspace' USING ERRCODE='AV001'; END IF;
    ctx:='site|'||(body->>'site_key');
    IF p_create THEN
        PERFORM pipeline.require_site_architect_single_external_v2(
            p_run,p_parent_run,p_parent,p_input,p_instance,workspace,
            'site.project.create','postgres_store','postgres.site.project.create','site.identity_spec',1,1);
        settings:=body->'settings';
        IF body-ARRAY['tenant_id','site_key','settings']<>'{}'::jsonb
           OR jsonb_typeof(settings) IS DISTINCT FROM 'object'
        THEN RAISE EXCEPTION 'Invalid site specification' USING ERRCODE='AV001'; END IF;
        expected:=0;
    ELSE
        PERFORM pipeline.require_site_architect_single_external_v2(
            p_run,p_parent_run,p_parent,p_input,p_instance,workspace,
            'site.project.commit','postgres_store','postgres.site.project.edit','site.settings_patch',2,1);
        delta:=body-ARRAY['tenant_id','site_key','expected_revision'];
        IF jsonb_typeof(body->'expected_revision') IS DISTINCT FROM 'number'
           OR (body->>'expected_revision') !~ '^[1-9][0-9]{0,18}$'
           OR (body->>'expected_revision')::numeric>=9223372036854775807
           OR delta-ARRAY['title','purpose','audience','visitor_tasks','locales','markets']<>'{}'::jsonb
           OR jsonb_strip_nulls(delta)='{}'::jsonb
        THEN RAISE EXCEPTION 'Invalid site patch' USING ERRCODE='AV001'; END IF;
        expected:=(body->>'expected_revision')::bigint;
    END IF;
    digest:=encode(public.digest(p_input,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('site-project|'||ctx,0));
    SELECT * INTO r FROM site.site_project_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF r.site_context<>ctx OR r.workspace_context<>workspace OR r.input_sha256<>digest
           OR r.dispatch_key<>p_dispatch OR r.revision<>expected+1 OR r.brief IS NULL
        THEN RAISE EXCEPTION 'Site receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN pipeline.site_identity_snapshot_v1(r,tenant);
    END IF;
    SELECT * INTO r FROM site.site_project_revisions_v1 WHERE site_context=ctx
        ORDER BY revision DESC LIMIT 1;
    IF FOUND THEN
        IF r.workspace_context<>workspace OR NOT EXISTS(SELECT FROM pipeline.tenant_context_ownership
            WHERE context_key=ctx AND tenant_id=tenant)
        THEN RAISE EXCEPTION 'Site scope denied' USING ERRCODE='AV001'; END IF;
        IF p_create THEN
            SELECT * INTO STRICT r FROM site.site_project_revisions_v1
                WHERE site_context=ctx AND revision=1 AND workspace_context=workspace;
            IF r.brief IS NULL OR pipeline.site_identity_snapshot_v1(r,tenant)->'settings' IS DISTINCT FROM settings
            THEN RAISE EXCEPTION 'Creation key conflict' USING ERRCODE='AV005'; END IF;
            RETURN pipeline.site_identity_snapshot_v1(r,tenant);
        END IF;
        IF r.revision<>expected THEN RAISE EXCEPTION 'Stale site revision' USING ERRCODE='AV005'; END IF;
        -- A legacy site supplies all three missing brief fields on its first edit.
        settings:=(r.project-ARRAY['site_key','revision']) || coalesce(r.brief,'{}') || jsonb_strip_nulls(delta);
    ELSIF p_create THEN
        INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES(ctx,tenant);
    ELSE
        RAISE EXCEPTION 'Unregistered site' USING ERRCODE='AV001';
    END IF;
    INSERT INTO site.site_project_revisions_v1
        (site_context,workspace_context,revision,project,brief,run_id,instance,dispatch_key,input_sha256)
    VALUES(ctx,workspace,expected+1,
        jsonb_build_object('site_key',body->'site_key','revision',expected+1,'title',settings->'title',
            'purpose',settings->'purpose','locales',settings->'locales'),
        settings-ARRAY['title','purpose','locales'],p_run,p_instance,p_dispatch,digest)
    RETURNING * INTO r;
    RETURN pipeline.site_identity_snapshot_v1(r,tenant);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.write_site_identity_v1(uuid,text,bytea,bytea,text,text,boolean) FROM PUBLIC;

CREATE FUNCTION pipeline.create_site_project_v1(uuid,text,bytea,bytea,text,text)
RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT pipeline.write_site_identity_v1($1,$2,$3,$4,$5,$6,true)
$$;
CREATE FUNCTION pipeline.commit_site_project_v2(uuid,text,bytea,bytea,text,text)
RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT pipeline.write_site_identity_v1($1,$2,$3,$4,$5,$6,false)
$$;
REVOKE ALL ON FUNCTION pipeline.create_site_project_v1(uuid,text,bytea,bytea,text,text),
    pipeline.commit_site_project_v2(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

-- The site view has no topic-level evidence or history. Never select a topic implicitly.
CREATE FUNCTION pipeline.read_site_identity_for_run_v1(
    p_run uuid,p_instance text,p_tenant text,p_context text,p_parent_run text,
    p_plan_hash text,p_parent bytea,p_input bytea)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE body jsonb; r site.site_project_revisions_v1%ROWTYPE;
BEGIN
    IF p_tenant IS NULL OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_context IS NULL OR p_context COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR octet_length(p_input)>524288 OR octet_length(p_parent)>8388608
    THEN RAISE EXCEPTION 'Invalid site scope' USING ERRCODE='AV001'; END IF;
    body:=convert_from(p_input,'UTF8')::jsonb;
    IF body->>'tenant_id' IS DISTINCT FROM p_tenant
       OR 'site|'||(body->>'site_key') IS DISTINCT FROM p_context
       OR jsonb_strip_nulls(body)-ARRAY['tenant_id','site_key','page'] <> '{}'::jsonb
       OR body#>>'{page,after}' IS NOT NULL
       OR convert_from(p_parent,'UTF8')::jsonb#>>'{plan,hash}' IS DISTINCT FROM p_plan_hash
    THEN RAISE EXCEPTION 'Invalid site overview' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,p_context,
        'site.state.read','postgres_store','postgres.site_state.read','site.state.read.request',2,2);
    SELECT s.* INTO r FROM site.site_project_revisions_v1 s
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.site_context AND o.tenant_id=p_tenant
        WHERE s.site_context=p_context ORDER BY s.revision DESC LIMIT 1;
    IF NOT FOUND THEN RAISE EXCEPTION 'Unknown site' USING ERRCODE='AV001'; END IF;
    RETURN jsonb_build_object('request',body,'observed_at',statement_timestamp(),
        'project_revision',r.revision,'project',CASE WHEN r.brief IS NOT NULL
            THEN pipeline.site_identity_snapshot_v1(r,p_tenant) END,
        'attempts','[]'::jsonb,'history_required',true,'historical_coverage_complete',false);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_site_identity_for_run_v1(uuid,text,text,text,text,text,bytea,bytea) FROM PUBLIC;
COMMIT;
