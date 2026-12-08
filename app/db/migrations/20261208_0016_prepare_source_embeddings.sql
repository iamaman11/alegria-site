-- Resolve exact saved sections on the existing PostgreSQL owner. The
-- caller supplies references only, never text or fabricated source metadata.
BEGIN;
SET LOCAL lock_timeout='5s';

-- Private common exact-section read used by both preparations. Neither
-- public subject entrypoint can substitute a caller-authored text.
CREATE FUNCTION pipeline.prepared_source_sections_v1(
    p_context TEXT,p_tenant TEXT,p_scope JSONB,p_references JSONB,p_limit INTEGER)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_reference JSONB;v_rows JSONB;v_material JSONB;v_out JSONB:='[]'::jsonb;
    v_source TEXT;v_snapshot TEXT;
    v_assessed_at BIGINT:=floor(extract(epoch FROM statement_timestamp()))::bigint;
BEGIN
    IF p_limit NOT BETWEEN 1 AND 32
       OR jsonb_typeof(p_references) IS DISTINCT FROM 'array'
       OR jsonb_array_length(p_references) NOT BETWEEN 1 AND p_limit
    THEN RAISE EXCEPTION 'Source preparation section bound exceeded' USING ERRCODE='AV001'; END IF;
    FOR v_reference IN SELECT value FROM jsonb_array_elements(p_references) LOOP
        v_source:=v_reference->>'source_key';v_snapshot:=v_reference->>'snapshot_ref';
        IF coalesce(octet_length(v_source),0) NOT BETWEEN 1 AND 4096
           OR coalesce(octet_length(v_snapshot),0) NOT BETWEEN 1 AND 512
           OR coalesce(octet_length(v_reference->>'section_id'),0) NOT BETWEEN 1 AND 512
        THEN RAISE EXCEPTION 'Source preparation reference denied' USING ERRCODE='AV001'; END IF;
        v_rows:=pipeline.source_catalog_rows_v1(p_context,p_tenant,v_source,v_snapshot,NULL,NULL,2);
        IF jsonb_array_length(v_rows)<>1
        THEN RAISE EXCEPTION 'Source preparation exact snapshot unavailable' USING ERRCODE='AV001'; END IF;
        v_rows:=pipeline.source_catalog_with_policies_v1(p_context,v_rows);
        v_material:=pipeline.resolve_knowledge_source_section_v1(p_context,p_tenant,p_scope,v_reference);
        v_out:=v_out||jsonb_build_array(jsonb_build_object(
            'rows',v_rows,'material',v_material,'observations',NULL,
            'assessed_at_utc_seconds',v_assessed_at));
    END LOOP;
    RETURN v_out;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepared_source_sections_v1(TEXT,TEXT,JSONB,JSONB,INTEGER) FROM PUBLIC;

CREATE FUNCTION pipeline.prepare_source_embeddings_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_document JSONB;
    v_references JSONB:='[]'::jsonb;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 131072
    THEN RAISE EXCEPTION 'Source preparation input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    IF v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR v_req#>>'{profile,mode}' IS DISTINCT FROM 'document'
       OR coalesce(v_req#>>'{profile,model}','') NOT IN
           ('voyage-4-large','voyage-4','voyage-4-lite','voyage-context-4','voyage-code-4')
       OR coalesce(v_req#>>'{profile,dimension}','') NOT IN ('256','512','1024','2048')
       OR jsonb_typeof(v_req->'documents') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_req->'documents') NOT BETWEEN 1 AND 16
    THEN RAISE EXCEPTION 'Source preparation scope or profile denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'evidence.sources.prepare_embeddings','postgres_store',
        'postgres.evidence.sources.prepare_embeddings','evidence.source_embedding_preparation');
    FOR v_document IN SELECT value FROM jsonb_array_elements(v_req->'documents') LOOP
        IF jsonb_typeof(v_document->'sections') IS DISTINCT FROM 'array'
           OR jsonb_array_length(v_document->'sections') NOT BETWEEN 1 AND 16
        THEN RAISE EXCEPTION 'Source preparation document denied' USING ERRCODE='AV001'; END IF;
        v_references:=v_references||(v_document->'sections');
    END LOOP;
    RETURN pipeline.prepared_source_sections_v1(v_context,v_tenant,v_req->'scope',v_references,16);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_source_embeddings_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
CREATE FUNCTION pipeline.prepare_source_rerank_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Rerank preparation input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    IF v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_req->>'model','') NOT IN ('rerank-3','rerank-3-lite')
       OR coalesce(v_req->>'freshness','') NOT IN ('current_only','include_historical')
       OR coalesce(octet_length(v_req->>'query'),0) NOT BETWEEN 1 AND 131072
    THEN RAISE EXCEPTION 'Rerank preparation scope or profile denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'evidence.sources.prepare_rerank','postgres_store',
        'postgres.evidence.sources.prepare_rerank','evidence.source_rerank_preparation');
    RETURN pipeline.prepared_source_sections_v1(v_context,v_tenant,v_req->'scope',v_req->'sections',32);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_source_rerank_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
