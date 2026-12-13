-- Supplied PDF is authored evidence, not a public HTTP capture or verified fact.
-- Both import actions share one immutable authored material/receipt transaction.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.persist_authored_source_material_v1(
    p_run UUID,p_instance TEXT,p_dispatch TEXT,p_input BYTEA,
    v_context TEXT,v_req JSONB,p_content_hash TEXT,p_section_count INTEGER)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_source TEXT;v_snapshot TEXT;v_material JSONB;v_sha TEXT;
    v_summary JSONB;v_stored_summary JSONB;
    v_old pipeline.authored_source_receipts_v1%ROWTYPE;
BEGIN
    v_source:=encode(public.digest(convert_to((v_req->>'origin')||':'||(v_req->>'origin_reference'),'UTF8'),'sha256'),'hex');
    v_snapshot:=encode(public.digest(convert_to((v_req->>'permission')||':'||(v_req->>'text'),'UTF8'),'sha256'),'hex');
    v_summary:=(v_req-'text')||jsonb_build_object('source_key',v_source,'snapshot_key',v_snapshot,
        'content_hash',p_content_hash,'section_count',p_section_count);
    PERFORM pg_advisory_xact_lock(hashtextextended('authored-source|'||v_context||'|'||v_source||'|'||v_snapshot,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.authored_source_receipts_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND AND (v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
        OR v_old.context_key IS DISTINCT FROM v_context OR v_old.source_key IS DISTINCT FROM v_source
        OR v_old.snapshot_key IS DISTINCT FROM v_snapshot)
    THEN RAISE EXCEPTION 'Authored source receipt conflict' USING ERRCODE='AV005'; END IF;
    SELECT material,summary INTO v_material,v_stored_summary FROM kb.authored_source_snapshots_v1
        WHERE context_key=v_context AND source_key=v_source AND snapshot_key=v_snapshot;
    IF FOUND THEN
        IF (v_material-'observed_at_utc_seconds') IS DISTINCT FROM (v_req-'observed_at_utc_seconds')
        THEN RAISE EXCEPTION 'Authored source snapshot conflict' USING ERRCODE='AV005'; END IF;
        IF (v_stored_summary-'observed_at_utc_seconds') IS DISTINCT FROM (v_summary-'observed_at_utc_seconds')
        THEN RAISE EXCEPTION 'Authored source summary conflict' USING ERRCODE='AV003'; END IF;
    ELSE
        IF v_old.run_id IS NOT NULL
        THEN RAISE EXCEPTION 'Authored source receipt invalid' USING ERRCODE='AV003'; END IF;
        INSERT INTO kb.authored_source_snapshots_v1(context_key,source_key,snapshot_key,material,summary)
            VALUES(v_context,v_source,v_snapshot,v_req,v_summary);
    END IF;
    IF v_old.run_id IS NULL THEN
        INSERT INTO pipeline.authored_source_receipts_v1
            (run_id,instance,dispatch_key,input_sha256,context_key,source_key,snapshot_key,observed_at_utc_seconds)
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_source,v_snapshot,
                (v_req->>'observed_at_utc_seconds')::bigint);
    END IF;
    RETURN v_summary;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.persist_authored_source_material_v1(uuid,text,text,bytea,text,jsonb,text,integer) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.import_authored_source_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,
    p_content_hash TEXT,p_section_count INTEGER)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_content_hash IS NULL OR p_content_hash COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR p_section_count IS NULL OR p_section_count NOT BETWEEN 1 AND 65
    THEN RAISE EXCEPTION 'Authored source input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR v_req ? 'source_key' OR v_req ? 'snapshot_key'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_req->>'origin','') NOT IN ('author_statement','customer_question','supplied_document')
       OR coalesce(v_req->>'permission','') NOT IN ('internal_research','reproduction_permitted')
       OR jsonb_typeof(v_req->'origin_reference') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'origin_reference') NOT BETWEEN 1 AND 512
       OR left(v_req->>'origin_reference',10)='media-pdf:'
       OR jsonb_typeof(v_req->'text') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'text') NOT BETWEEN 1 AND 262144
       OR btrim(v_req->>'text')=''
       OR jsonb_typeof(v_req->'observed_at_utc_seconds') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'observed_at_utc_seconds','') !~ '^[0-9]+$'
       OR (v_req->>'observed_at_utc_seconds')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Authored source scope or material denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'evidence.authored_source.import',
        'postgres_store','postgres.evidence.authored_source.import','evidence.authored_source_import');
    RETURN pipeline.persist_authored_source_material_v1(
        p_run,p_instance,p_dispatch,p_input,v_context,v_req,p_content_hash,p_section_count);
END;
$$;

CREATE FUNCTION pipeline.import_supplied_pdf_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,
    p_material JSONB,p_content_hash TEXT,p_section_count INTEGER)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_input JSONB;v_context TEXT;v_site TEXT;v_original JSONB;v_reference TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Supplied PDF input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_input#>>'{scope,site_key}')||'|'||(v_input#>>'{scope,topic_key}');
    v_site:='site|'||(v_input#>>'{scope,site_key}');
    IF v_tenant IS NULL OR v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
            WHERE context_key=v_context AND tenant_id=v_tenant)
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
            WHERE context_key=v_site AND tenant_id=v_tenant)
       OR jsonb_typeof(v_input) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input))<>4
       OR coalesce(v_input->>'permission','') NOT IN ('internal_research','reproduction_permitted')
       OR jsonb_typeof(v_input->'observed_at_utc_seconds') IS DISTINCT FROM 'number'
       OR coalesce(v_input->>'observed_at_utc_seconds','') !~ '^[0-9]+$'
       OR (v_input->>'observed_at_utc_seconds')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Supplied PDF scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'evidence.supplied_pdf.import',
        'postgres_store','postgres.evidence.authored_source.import','evidence.supplied_pdf_import');
    v_original:=pipeline.resolve_media_library_material_v1(v_input->'original',v_site,v_tenant);
    IF v_original->'reference' IS DISTINCT FROM v_input->'original'
       OR v_original#>>'{manifest,inspection,format}' IS DISTINCT FROM 'pdf'
       OR coalesce(v_original#>>'{manifest,inspection,content_hash}','') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_original#>>'{manifest,inspection,byte_length}','') !~ '^[0-9]+$'
       OR (v_original#>>'{manifest,inspection,byte_length}')::numeric NOT BETWEEN 1 AND 2097152
    THEN RAISE EXCEPTION 'Supplied PDF materialization denied' USING ERRCODE='AV003'; END IF;
    -- The same authorized function resolves the manifest before extraction.
    -- No state is written by this read phase and no arbitrary path is returned.
    IF p_material IS NULL THEN
        IF p_content_hash IS NOT NULL OR p_section_count IS NOT NULL
        THEN RAISE EXCEPTION 'Supplied PDF resolution arguments denied' USING ERRCODE='AV001'; END IF;
        RETURN v_original;
    END IF;
    v_reference:='media-pdf:'||(v_original#>>'{reference,run_id}')||':'||
        (v_original#>>'{reference,dispatch_key}')||':'||(v_original#>>'{manifest,inspection,content_hash}');
    IF p_material IS DISTINCT FROM jsonb_build_object(
            'scope',v_input->'scope','origin','supplied_document','origin_reference',v_reference,
            'permission',v_input->'permission','observed_at_utc_seconds',v_input->'observed_at_utc_seconds',
            'text',p_material->'text')
       OR jsonb_typeof(p_material->'text') IS DISTINCT FROM 'string'
       OR octet_length(p_material->>'text') NOT BETWEEN 1 AND 262144
       OR btrim(p_material->>'text')=''
       OR p_content_hash IS NULL OR p_content_hash COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR p_section_count IS NULL OR p_section_count NOT BETWEEN 1 AND 65
    THEN RAISE EXCEPTION 'Supplied PDF extraction receipt differs from original' USING ERRCODE='AV003'; END IF;
    RETURN pipeline.persist_authored_source_material_v1(
        p_run,p_instance,p_dispatch,p_input,v_context,p_material,p_content_hash,p_section_count);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.import_supplied_pdf_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer) FROM PUBLIC;

COMMIT;
