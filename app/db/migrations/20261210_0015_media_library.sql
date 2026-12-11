-- Site media library: metadata and rights only. Publication owns the file.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE site.media_library_revisions_v1 (
    site_context TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    asset_key TEXT NOT NULL CHECK(asset_key COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    revision BIGINT NOT NULL CHECK(revision>0),
    receipt JSONB NOT NULL CHECK(jsonb_typeof(receipt)='object'),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL,
    dispatch_key TEXT NOT NULL CHECK(dispatch_key COLLATE "C" ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 COLLATE "C" ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(site_context,asset_key,revision),
    UNIQUE(run_id,instance)
);
ALTER TABLE site.media_library_revisions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON site.media_library_revisions_v1 FROM PUBLIC;
CREATE TRIGGER media_library_revision_immutable_v1
    BEFORE UPDATE OR DELETE OR TRUNCATE ON site.media_library_revisions_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.deny_tenant_ownership_mutation_v1();

CREATE FUNCTION pipeline.require_media_library_scope_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_operation TEXT,p_effect TEXT,p_schema TEXT)
RETURNS TEXT LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();v_input JSONB;v_site TEXT;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Media library input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_site:='site|'||(v_input#>>'{site,site_key}');
    IF v_input#>>'{site,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM site.site_project_revisions_v1 r
           JOIN pipeline.tenant_context_ownership o ON o.context_key=r.site_context
           WHERE r.site_context=v_site AND o.tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Media library site scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,p_operation,'postgres_store',p_effect,p_schema);
    RETURN v_site;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_media_library_scope_v1(uuid,text,bytea,bytea,text,text,text,text) FROM PUBLIC;

-- Read exactly one already confirmed publication receipt. No caller path,
-- caller manifest or direct filesystem read is allowed in this owner.
CREATE FUNCTION pipeline.resolve_media_library_material_v1(p_ref JSONB,p_site TEXT,p_tenant TEXT)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_run UUID;v_dispatch TEXT;v_result JSONB;v_output JSONB;v_payload BYTEA;v_manifest JSONB;
BEGIN
    IF jsonb_typeof(p_ref) IS DISTINCT FROM 'object'
       OR coalesce(p_ref->>'run_id','') COLLATE "C" !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       OR coalesce(p_ref->>'dispatch_key','') COLLATE "C" !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Media materialization reference denied' USING ERRCODE='AV006'; END IF;
    v_run:=(p_ref->>'run_id')::uuid;v_dispatch:=p_ref->>'dispatch_key';
    SELECT convert_from(r.result_bytes,'UTF8')::jsonb INTO v_result
    FROM pipeline.publishing_owner_attempts_v1 a
    JOIN pipeline.publishing_owner_results_v1 r ON r.run_id=a.run_id
    WHERE a.run_id=v_run AND a.dispatch_key=v_dispatch
      AND a.authority->>'tenant_id'=p_tenant AND a.authority->>'context_key'=p_site
      AND a.authority->>'operation_id'='media.asset.materialize'
      AND a.authority->>'run_id'=v_run::text
      AND r.confirmed_by=a.started_by;
    IF NOT FOUND THEN RAISE EXCEPTION 'Confirmed scoped media materialization unavailable' USING ERRCODE='AV006'; END IF;
    v_output:=v_result#>'{outputs,output}';
    IF v_result->>'dispatch_execution_key' IS DISTINCT FROM v_dispatch
       OR v_output#>>'{schema,id}' IS DISTINCT FROM 'media.asset.manifest'
       OR v_output#>>'{schema,revision}' IS DISTINCT FROM '1'
       OR v_output#>>'{scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_output#>>'{scope,run_id}' IS DISTINCT FROM v_run::text
       OR jsonb_typeof(v_result->'outputs') IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_result->'outputs'))<>1
       OR jsonb_typeof(v_result->'receipt_bytes') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_result->'receipt_bytes')=0
       OR jsonb_typeof(v_output->'payload') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_output->'payload') NOT BETWEEN 1 AND 16384
    THEN RAISE EXCEPTION 'Media owner receipt invalid' USING ERRCODE='AV003'; END IF;
    IF EXISTS(SELECT 1 FROM jsonb_array_elements(v_output->'payload') b
         WHERE jsonb_typeof(b) IS DISTINCT FROM 'number'
            OR b::text !~ '^[0-9]{1,3}$' OR b::text::integer>255)
    THEN RAISE EXCEPTION 'Media owner receipt bytes invalid' USING ERRCODE='AV003'; END IF;
    SELECT decode(string_agg(lpad(to_hex(b::text::integer),2,'0'),'' ORDER BY ord),'hex')
        INTO v_payload FROM jsonb_array_elements(v_output->'payload') WITH ORDINALITY AS x(b,ord);
    v_manifest:=convert_from(v_payload,'UTF8')::jsonb;
    RETURN jsonb_build_object('reference',p_ref,'manifest',v_manifest);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_media_library_material_v1(jsonb,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.commit_media_library_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();v_input JSONB;
    v_key TEXT;v_expected BIGINT;v_current BIGINT;v_hash TEXT;v_actor TEXT;
    v_original JSONB;v_variants JSONB;v_receipt JSONB;v_row site.media_library_revisions_v1%ROWTYPE;
BEGIN
    v_site:=pipeline.require_media_library_scope_v1(p_run,p_parent_run,p_parent,p_input,p_instance,
        'media.library.commit','postgres.media.library.commit','media.library.commit_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;v_key:=v_input->>'asset_key';
    IF coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(p_dispatch,'') COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR coalesce(v_input->>'expected_revision','') !~ '^[0-9]{1,19}$'
       OR (v_input->>'expected_revision')::numeric>=9223372036854775807
       OR jsonb_typeof(v_input->'variants') IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input->'variants'))>16
       OR jsonb_typeof(v_input->'rights') IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Media library commit shape denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_input->>'expected_revision')::bigint;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('site-media-admission|'||v_site,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('site-media|'||v_site||'|'||v_key,0));
    SELECT * INTO v_row FROM site.media_library_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.site_context<>v_site OR v_row.asset_key<>v_key
           OR v_row.dispatch_key<>p_dispatch OR v_row.input_sha256<>v_hash
        THEN RAISE EXCEPTION 'Media library receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN v_row.receipt;
    END IF;
    SELECT coalesce(max(revision),0) INTO v_current FROM site.media_library_revisions_v1
        WHERE site_context=v_site AND asset_key=v_key;
    IF v_current<>v_expected THEN RAISE EXCEPTION 'Media library stale revision' USING ERRCODE='AV005'; END IF;
    v_original:=pipeline.resolve_media_library_material_v1(v_input->'original',v_site,v_tenant);
    SELECT coalesce(jsonb_object_agg(k,pipeline.resolve_media_library_material_v1(ref,v_site,v_tenant)),'{}'::jsonb)
        INTO v_variants FROM jsonb_each(v_input->'variants') AS x(k,ref);
    SELECT policy_principal_id INTO STRICT v_actor FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    v_receipt:=jsonb_build_object('asset',jsonb_build_object('draft',v_input,'revision',v_current+1,
        'original',v_original,'variants',v_variants),'principal',v_actor,'dispatch_key',p_dispatch,'input_sha256',v_hash);
    IF octet_length(v_receipt::text)>262144 THEN RAISE EXCEPTION 'Media library receipt too large' USING ERRCODE='AV004'; END IF;
    INSERT INTO site.media_library_revisions_v1(site_context,asset_key,revision,receipt,run_id,instance,dispatch_key,input_sha256)
        VALUES(v_site,v_key,v_current+1,v_receipt,p_run,p_instance,p_dispatch,v_hash);
    RETURN v_receipt;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_media_library_v1(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.read_media_library_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site TEXT;v_input JSONB;v_key TEXT;v_exact BIGINT;v_latest BIGINT;v_receipt JSONB;
BEGIN
    v_site:=pipeline.require_media_library_scope_v1(p_run,p_parent_run,p_parent,p_input,p_instance,
        'media.library.read','postgres.media.library.read','media.library.read_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;v_key:=v_input->>'asset_key';
    IF coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR (v_input->>'revision' IS NOT NULL AND (
           v_input->>'revision' !~ '^[1-9][0-9]{0,18}$'
           OR (v_input->>'revision')::numeric>9223372036854775807))
    THEN RAISE EXCEPTION 'Media library selector denied' USING ERRCODE='AV001'; END IF;
    v_exact:=(v_input->>'revision')::bigint;
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('site-media|'||v_site||'|'||v_key,0));
    SELECT max(revision) INTO v_latest FROM site.media_library_revisions_v1 WHERE site_context=v_site AND asset_key=v_key;
    SELECT receipt INTO v_receipt FROM site.media_library_revisions_v1
        WHERE site_context=v_site AND asset_key=v_key AND revision=coalesce(v_exact,v_latest);
    RETURN jsonb_build_object('site',v_input->'site','asset_key',v_key,'latest_revision',v_latest,'selected',v_receipt);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_media_library_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

CREATE FUNCTION pipeline.media_library_summary_v1(p_key TEXT,p_revision BIGINT,p_receipt JSONB)
RETURNS JSONB LANGUAGE sql IMMUTABLE SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('asset_key',p_key,'revision',p_revision,
        'title',p_receipt#>'{asset,draft,title}','reason',p_receipt#>'{asset,draft,reason}',
        'rights',p_receipt#>'{asset,draft,rights}',
        'format',p_receipt#>'{asset,original,manifest,inspection,format}',
        'content_hash',p_receipt#>'{asset,original,manifest,inspection,content_hash}')
$$;
REVOKE ALL ON FUNCTION pipeline.media_library_summary_v1(text,bigint,jsonb) FROM PUBLIC;

CREATE FUNCTION pipeline.list_media_library_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site TEXT;v_input JSONB;v_selector JSONB;v_limit INTEGER;
    v_after TEXT;v_query TEXT;v_key TEXT;v_before BIGINT;v_entries JSONB;v_next JSONB;
BEGIN
    v_site:=pipeline.require_media_library_scope_v1(p_run,p_parent_run,p_parent,p_input,p_instance,
        'media.library.list','postgres.media.library.list','media.library.list_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;v_selector:=v_input->'selection';
    IF coalesce(v_input->>'limit','') !~ '^[0-9]{1,2}$'
       OR (v_input->>'limit')::integer NOT BETWEEN 1 AND 50
    THEN RAISE EXCEPTION 'Media library list limit denied' USING ERRCODE='AV001'; END IF;
    v_limit:=(v_input->>'limit')::integer;
    IF v_selector->>'kind'='current' THEN
        v_after:=v_selector->>'after';v_query:=v_selector->>'query';
        IF (v_after IS NOT NULL AND v_after COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
           OR (v_query IS NOT NULL AND octet_length(v_query) NOT BETWEEN 1 AND 128)
        THEN RAISE EXCEPTION 'Media library current selector denied' USING ERRCODE='AV001'; END IF;
        WITH latest AS (
            SELECT DISTINCT ON (asset_key) r.* FROM site.media_library_revisions_v1 r
            WHERE r.site_context=v_site AND (v_after IS NULL OR r.asset_key COLLATE "C">v_after COLLATE "C")
            ORDER BY asset_key,revision DESC
        ), selected AS (
            SELECT * FROM latest WHERE v_query IS NULL
                OR strpos(lower(asset_key),lower(v_query))>0
                OR strpos(lower(receipt#>>'{asset,draft,title}'),lower(v_query))>0
            ORDER BY asset_key COLLATE "C" LIMIT v_limit+1
        ), visible AS (SELECT * FROM selected ORDER BY asset_key COLLATE "C" LIMIT v_limit)
        SELECT coalesce((SELECT jsonb_agg(pipeline.media_library_summary_v1(r.asset_key,r.revision,r.receipt) ORDER BY asset_key COLLATE "C") FROM visible r),'[]'::jsonb),
            CASE WHEN (SELECT count(*) FROM selected)>v_limit THEN
                jsonb_build_object('kind','after','asset_key',(SELECT max(asset_key COLLATE "C") FROM visible)) END
        INTO v_entries,v_next;
    ELSIF v_selector->>'kind'='history' THEN
        v_key:=v_selector->>'asset_key';
        IF coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
           OR (v_selector->>'before_revision' IS NOT NULL AND (
               v_selector->>'before_revision' !~ '^[1-9][0-9]{0,18}$'
               OR (v_selector->>'before_revision')::numeric>9223372036854775807))
        THEN RAISE EXCEPTION 'Media library history selector denied' USING ERRCODE='AV001'; END IF;
        v_before:=(v_selector->>'before_revision')::bigint;
        WITH selected AS (
            SELECT * FROM site.media_library_revisions_v1 r
            WHERE r.site_context=v_site AND r.asset_key=v_key AND (v_before IS NULL OR r.revision<v_before)
            ORDER BY revision DESC LIMIT v_limit+1
        ), visible AS (SELECT * FROM selected ORDER BY revision DESC LIMIT v_limit)
        SELECT coalesce((SELECT jsonb_agg(pipeline.media_library_summary_v1(r.asset_key,r.revision,r.receipt) ORDER BY revision DESC) FROM visible r),'[]'::jsonb),
            CASE WHEN (SELECT count(*) FROM selected)>v_limit THEN
                jsonb_build_object('kind','before','revision',(SELECT min(revision) FROM visible)) END
        INTO v_entries,v_next;
    ELSE RAISE EXCEPTION 'Media library selection denied' USING ERRCODE='AV001'; END IF;
    IF octet_length(v_entries::text)>262144 THEN RAISE EXCEPTION 'Media library page too large' USING ERRCODE='AV004'; END IF;
    RETURN jsonb_build_object('site',v_input->'site','entries',v_entries,'next',v_next);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.list_media_library_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;
COMMIT;
