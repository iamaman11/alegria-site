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
-- One scoped observation relation shared by chronological catalog paging
-- and latest-revision verification. No duplicated source state.
CREATE FUNCTION pipeline.source_observation_rows_v1(
    v_context TEXT,v_tenant TEXT,v_source TEXT)
RETURNS TABLE(snapshot_ref TEXT,observed_at BIGINT,recorded_at BIGINT)
LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
            SELECT r.snapshot_key AS snapshot_ref,r.observed_at_utc_seconds AS observed_at,
                floor(extract(epoch FROM min(r.recorded_at)))::bigint AS recorded_at
            FROM pipeline.authored_source_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            JOIN kb.authored_source_snapshots_v1 a ON a.context_key=r.context_key
                AND a.source_key=r.source_key AND a.snapshot_key=r.snapshot_key
            WHERE r.context_key=v_context AND b.context_key=v_context AND b.tenant_id=v_tenant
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

CREATE OR REPLACE FUNCTION pipeline.source_observations_v1(
    v_context TEXT,v_tenant TEXT,v_source TEXT,v_after_time BIGINT,
    v_after_snapshot TEXT,v_limit INTEGER)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'reference',jsonb_build_object('source_key',v_source,'snapshot_ref',q.snapshot_ref),
        'observed_at_utc_seconds',q.observed_at,
        'recorded_at_utc_seconds',q.recorded_at)
        ORDER BY q.observed_at,q.snapshot_ref COLLATE "C"),'[]'::jsonb)
    FROM (
        SELECT x.* FROM pipeline.source_observation_rows_v1(v_context,v_tenant,v_source) x
        WHERE v_after_time IS NULL OR
            (x.observed_at,x.snapshot_ref COLLATE "C")>
            (v_after_time,v_after_snapshot COLLATE "C")
        ORDER BY x.observed_at,x.snapshot_ref COLLATE "C"
        LIMIT v_limit
    ) q
$$;

CREATE FUNCTION pipeline.latest_source_observations_v1(
    v_context TEXT,v_tenant TEXT,v_source TEXT)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'reference',jsonb_build_object('source_key',v_source,'snapshot_ref',q.snapshot_ref),
        'observed_at_utc_seconds',q.observed_at,
        'recorded_at_utc_seconds',q.recorded_at)
        ORDER BY q.observed_at DESC,q.snapshot_ref COLLATE "C" DESC),'[]'::jsonb)
    FROM (
        SELECT x.snapshot_ref,max(x.observed_at) AS observed_at,min(x.recorded_at) AS recorded_at
        FROM pipeline.source_observation_rows_v1(v_context,v_tenant,v_source) x
        GROUP BY x.snapshot_ref
        ORDER BY max(x.observed_at) DESC,x.snapshot_ref COLLATE "C" DESC
        LIMIT 2
    ) q
$$;
REVOKE ALL ON FUNCTION pipeline.latest_source_observations_v1(TEXT,TEXT,TEXT) FROM PUBLIC;

-- Admission may record parent governance, so keep it separate from
-- the read-only STABLE snapshot assessment. One snapshot for all sections,
-- latest observations and source policy revisions in this bounded batch.
CREATE FUNCTION pipeline.assess_source_sections_v1(
    v_context TEXT,v_tenant TEXT,v_scope JSONB,v_references JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_ref JSONB;v_rows JSONB;
    v_material JSONB;v_source TEXT;v_snapshot TEXT;v_latest JSONB;
    v_out JSONB:='[]'::jsonb;v_cache JSONB:='{}'::jsonb;
    v_assessed BIGINT:=floor(extract(epoch FROM statement_timestamp()))::bigint;
BEGIN
    IF jsonb_typeof(v_references) IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_references)>48
    THEN RAISE EXCEPTION 'Source assessment section bound exceeded' USING ERRCODE='AV001'; END IF;
    FOR v_ref IN SELECT value FROM jsonb_array_elements(v_references) LOOP
        v_source:=v_ref->>'source_key';v_snapshot:=v_ref->>'snapshot_ref';
        IF coalesce(octet_length(v_source),0) NOT BETWEEN 1 AND 4096
           OR coalesce(octet_length(v_snapshot),0) NOT BETWEEN 1 AND 512
           OR coalesce(octet_length(v_ref->>'section_id'),0) NOT BETWEEN 1 AND 512
        THEN RAISE EXCEPTION 'Source search review reference denied' USING ERRCODE='AV001'; END IF;
        v_rows:=pipeline.source_catalog_rows_v1(v_context,v_tenant,v_source,v_snapshot,NULL,NULL,2);
        v_material:=NULL;
        IF jsonb_array_length(v_rows)=1 THEN
            v_rows:=pipeline.source_catalog_with_policies_v1(v_context,v_rows);
            v_material:=pipeline.resolve_knowledge_source_section_v1(v_context,v_tenant,v_scope,v_ref);
        END IF;
        v_latest:=v_cache->v_source;
        IF v_latest IS NULL THEN
            v_latest:=pipeline.latest_source_observations_v1(v_context,v_tenant,v_source);
            v_cache:=v_cache||jsonb_build_object(v_source,v_latest);
        END IF;
        v_out:=v_out||jsonb_build_array(jsonb_build_object('catalog',jsonb_build_object(
            'rows',v_rows,'material',v_material,'observations',NULL,
            'assessed_at_utc_seconds',v_assessed),'newest',v_latest));
    END LOOP;
    RETURN jsonb_build_object('assessed_at_utc_seconds',v_assessed,'items',v_out);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.assess_source_sections_v1(TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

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
    IF jsonb_typeof(v_req->'sections') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_req->'sections') NOT BETWEEN 1 AND 32
    THEN RAISE EXCEPTION 'Rerank preparation section bound exceeded' USING ERRCODE='AV001'; END IF;
    RETURN pipeline.assess_source_sections_v1(v_context,v_tenant,v_req->'scope',v_req->'sections');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_source_rerank_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
CREATE FUNCTION pipeline.review_source_search_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Source search review input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    IF v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_req->>'freshness','') NOT IN ('current_latest','include_historical')
       OR jsonb_typeof(v_req->'hits') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_req->'hits')>32
       OR (v_req->'index_observation' IS NOT NULL AND v_req->'index_observation'<>'null'::jsonb
           AND (jsonb_typeof(v_req#>'{index_observation,sections}') IS DISTINCT FROM 'array'
               OR jsonb_array_length(v_req#>'{index_observation,sections}')>16))
    THEN RAISE EXCEPTION 'Source search review scope or bound denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'evidence.sources.review_search','postgres_store',
        'postgres.evidence.sources.review_search','knowledge.source_search_candidates');
    RETURN pipeline.assess_source_sections_v1(v_context,v_tenant,v_req->'scope',
        (SELECT coalesce(jsonb_agg(hit.value#>'{identity,source}' ORDER BY hit.ordinality),'[]'::jsonb)
         FROM jsonb_array_elements(v_req->'hits') WITH ORDINALITY AS hit(value,ordinality))
        || (SELECT coalesce(jsonb_agg(section.value#>'{expected,source}' ORDER BY section.ordinality),'[]'::jsonb)
         FROM jsonb_array_elements(coalesce(v_req#>'{index_observation,sections}','[]'::jsonb))
              WITH ORDINALITY AS section(value,ordinality)));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.review_source_search_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
