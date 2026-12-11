-- Immutable authored site design, on the same canonical PostgreSQL store.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE site.site_design_revisions_v1 (
    site_context TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    revision BIGINT NOT NULL CHECK(revision>0),
    design JSONB NOT NULL CHECK(jsonb_typeof(design)='object'),
    reason TEXT NOT NULL CHECK(octet_length(reason) BETWEEN 1 AND 2048),
    principal TEXT NOT NULL CHECK(octet_length(principal) BETWEEN 1 AND 256),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL,
    dispatch_key TEXT NOT NULL CHECK(dispatch_key COLLATE "C" ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 COLLATE "C" ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(site_context,revision),
    UNIQUE(run_id,instance)
);
ALTER TABLE site.site_design_revisions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON site.site_design_revisions_v1 FROM PUBLIC;
CREATE TRIGGER site_design_revision_immutable_v1
    BEFORE UPDATE OR DELETE OR TRUNCATE ON site.site_design_revisions_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.deny_tenant_ownership_mutation_v1();

CREATE FUNCTION pipeline.require_site_design_scope_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_operation TEXT,p_effect TEXT,p_schema TEXT)
RETURNS TEXT LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_site TEXT;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Design input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_site:='site|'||(v_input#>>'{scope,site_key}');
    IF v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM site.site_project_revisions_v1 r
           JOIN pipeline.tenant_context_ownership o ON o.context_key=r.site_context
           WHERE r.site_context=v_site AND o.tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Design site scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,p_operation,
        'postgres_store',p_effect,p_schema);
    RETURN v_site;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_site_design_scope_v1(uuid,text,bytea,bytea,text,text,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.site_design_summary_v1(r site.site_design_revisions_v1)
RETURNS JSONB LANGUAGE sql IMMUTABLE SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('revision',r.revision,'reason',r.reason,'principal',r.principal,
        'dispatch_key',r.dispatch_key,'input_sha256',r.input_sha256)
$$;
REVOKE ALL ON FUNCTION pipeline.site_design_summary_v1(site.site_design_revisions_v1) FROM PUBLIC;

CREATE FUNCTION pipeline.commit_site_design_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site TEXT;v_input JSONB;v_expected BIGINT;v_current BIGINT;
    v_actor TEXT;v_hash TEXT;v_row site.site_design_revisions_v1%ROWTYPE;
BEGIN
    v_site:=pipeline.require_site_design_scope_v1(p_run,p_parent_run,p_parent,p_input,p_instance,
        'design.site_spec.commit','postgres.design.site_spec.commit','design.site_spec.commit_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    IF coalesce(p_dispatch,'') COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR coalesce(v_input->>'expected_revision','') !~ '^[0-9]{1,19}$'
       OR (v_input->>'expected_revision')::numeric>=9223372036854775807
       OR jsonb_typeof(v_input->'reason') IS DISTINCT FROM 'string'
       OR coalesce(octet_length(v_input->>'reason'),0) NOT BETWEEN 1 AND 2048
       OR btrim(v_input->>'reason')=''
       OR (v_input->>'reason') ~ '[[:cntrl:]]'
       OR jsonb_typeof(v_input->'design') IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_input#>'{design,fonts}') IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Design commit shape denied' USING ERRCODE='AV001'; END IF;
    IF EXISTS(SELECT 1 FROM jsonb_each(v_input#>'{design,fonts}') f
              WHERE f.value->>'kind' IS DISTINCT FROM 'system')
    THEN RAISE EXCEPTION 'Design font asset not admitted' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_input->>'expected_revision')::bigint;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT policy_principal_id INTO STRICT v_actor FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run;
    PERFORM pg_advisory_xact_lock(hashtextextended('site-design|'||v_site,0));
    SELECT * INTO v_row FROM site.site_design_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.site_context<>v_site OR v_row.dispatch_key<>p_dispatch OR v_row.input_sha256<>v_hash
        THEN RAISE EXCEPTION 'Design receipt conflict' USING ERRCODE='AV003'; END IF;
    ELSE
        SELECT coalesce(max(revision),0) INTO v_current FROM site.site_design_revisions_v1 WHERE site_context=v_site;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Design stale revision' USING ERRCODE='AV005'; END IF;
        INSERT INTO site.site_design_revisions_v1(
            site_context,revision,design,reason,principal,run_id,instance,dispatch_key,input_sha256)
        VALUES(v_site,v_current+1,v_input->'design',v_input->>'reason',v_actor,p_run,p_instance,p_dispatch,v_hash)
        RETURNING * INTO v_row;
    END IF;
    RETURN jsonb_build_object('scope',v_input->'scope','summary',pipeline.site_design_summary_v1(v_row),
        'design',v_row.design);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_site_design_v1(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.read_site_design_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site TEXT;v_input JSONB;v_exact BIGINT;v_latest BIGINT;v_selected JSONB;
    v_row site.site_design_revisions_v1%ROWTYPE;
BEGIN
    v_site:=pipeline.require_site_design_scope_v1(p_run,p_parent_run,p_parent,p_input,p_instance,
        'design.site_spec.read','postgres.design.site_spec.read','design.site_spec.read_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    IF v_input->>'revision' IS NOT NULL AND (
        v_input->>'revision' !~ '^[1-9][0-9]{0,18}$'
        OR (v_input->>'revision')::numeric>9223372036854775807)
    THEN RAISE EXCEPTION 'Design revision selector denied' USING ERRCODE='AV001'; END IF;
    v_exact:=(v_input->>'revision')::bigint;
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('site-design|'||v_site,0));
    SELECT max(revision) INTO v_latest FROM site.site_design_revisions_v1 WHERE site_context=v_site;
    SELECT * INTO v_row FROM site.site_design_revisions_v1
        WHERE site_context=v_site AND revision=coalesce(v_exact,v_latest);
    IF FOUND THEN
        v_selected:=jsonb_build_object('scope',v_input->'scope',
            'summary',pipeline.site_design_summary_v1(v_row),'design',v_row.design);
    END IF;
    RETURN jsonb_build_object('scope',v_input->'scope','latest_revision',v_latest,'selected',v_selected);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_site_design_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

CREATE FUNCTION pipeline.list_site_design_history_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site TEXT;v_input JSONB;v_before BIGINT;v_limit INTEGER;v_entries JSONB;v_next BIGINT;
BEGIN
    v_site:=pipeline.require_site_design_scope_v1(p_run,p_parent_run,p_parent,p_input,p_instance,
        'design.site_spec.history','postgres.design.site_spec.history','design.site_spec.history_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    IF coalesce(v_input->>'limit','') !~ '^[0-9]{1,2}$'
       OR (v_input->>'limit')::integer NOT BETWEEN 1 AND 50
       OR (v_input->>'before_revision' IS NOT NULL AND (
           v_input->>'before_revision' !~ '^[1-9][0-9]{0,18}$'
           OR (v_input->>'before_revision')::numeric>9223372036854775807))
    THEN RAISE EXCEPTION 'Design history selector denied' USING ERRCODE='AV001'; END IF;
    v_limit:=(v_input->>'limit')::integer;v_before:=(v_input->>'before_revision')::bigint;
    WITH selected AS (
        SELECT r.revision,pipeline.site_design_summary_v1(r) AS summary
        FROM site.site_design_revisions_v1 r
        WHERE r.site_context=v_site AND (v_before IS NULL OR r.revision<v_before)
        ORDER BY r.revision DESC LIMIT v_limit+1
    ), visible AS (SELECT * FROM selected ORDER BY revision DESC LIMIT v_limit)
    SELECT coalesce((SELECT jsonb_agg(summary ORDER BY revision DESC) FROM visible),'[]'::jsonb),
        CASE WHEN (SELECT count(*) FROM selected)>v_limit THEN (SELECT min(revision) FROM visible) END
    INTO v_entries,v_next;
    RETURN jsonb_build_object('scope',v_input->'scope','entries',v_entries,'next_before_revision',v_next);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.list_site_design_history_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;
COMMIT;
