-- Stage 3 versioned retrieval owner entry points.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.review_source_search_v2(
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
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'evidence.sources.review_search','postgres_store',
        'postgres.evidence.sources.review_search','knowledge.source_search_candidates',2,1);
    RETURN pipeline.assess_source_sections_v1(v_context,v_tenant,v_req->'scope',
        (SELECT coalesce(jsonb_agg(hit.value#>'{identity,source}' ORDER BY hit.ordinality),'[]'::jsonb)
         FROM jsonb_array_elements(v_req->'hits') WITH ORDINALITY AS hit(value,ordinality))
        || (SELECT coalesce(jsonb_agg(section.value#>'{expected,source}' ORDER BY section.ordinality),'[]'::jsonb)
         FROM jsonb_array_elements(coalesce(v_req#>'{index_observation,sections}','[]'::jsonb))
              WITH ORDINALITY AS section(value,ordinality)));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.review_source_search_v2(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_scoped_entity_vectors_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_query JSONB;v_context TEXT;
BEGIN
    IF coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
       OR NOT pipeline.knowledge_vector_worker_identity_v1()
    THEN RAISE EXCEPTION 'Scoped entity vector input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_query:=v_req->'query';
    v_context:='topic|'||(v_query#>>'{scope,site_key}')||'|'||(v_query#>>'{scope,topic_key}');
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.vector_candidates.search','knowledge_vector',
        'qdrant.knowledge.vector_candidates.search','knowledge.scoped_entity_vector_query',2,1);
    PERFORM pipeline.require_knowledge_embedding_reference_v1(
        convert_to(v_query::text,'UTF8'),v_context,FALSE);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_scoped_entity_vectors_v2(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_scoped_multimodal_search_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_query JSONB;v_context TEXT;v_document JSONB;
BEGIN
    IF coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
       OR NOT pipeline.knowledge_vector_worker_identity_v1()
    THEN RAISE EXCEPTION 'Scoped multimodal search input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_query:=v_req#>'{corpus,query}';
    v_context:='topic|'||(v_query#>>'{scope,site_key}')||'|'||(v_query#>>'{scope,topic_key}');
    IF jsonb_typeof(v_req#>'{corpus,documents}') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_req#>'{corpus,documents}')>16
    THEN RAISE EXCEPTION 'Scoped multimodal document bound denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.multimodal.search','knowledge_vector',
        'qdrant.knowledge.multimodal.search','knowledge.scoped_multimodal_search',2,1);
    PERFORM pipeline.require_knowledge_multimodal_reference_v1(v_query,v_context);
    FOR v_document IN SELECT value FROM jsonb_array_elements(v_req#>'{corpus,documents}') LOOP
        PERFORM pipeline.require_knowledge_multimodal_reference_v1(v_document,v_context);
    END LOOP;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_scoped_multimodal_search_v2(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.authorize_source_matrix_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_first JSONB;v_reference JSONB;v_context TEXT;v_count INTEGER:=0;
    v_revision INTEGER;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.knowledge_vector_worker_identity_v1()
       OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Source matrix identity denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    IF jsonb_typeof(v_req->'references') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_req->'references') NOT BETWEEN 1 AND 32
       OR coalesce(v_req#>>'{policy,threshold_bps}','') !~ '^(0|[1-9][0-9]{0,3}|10000)$'
    THEN RAISE EXCEPTION 'Source matrix bounds denied' USING ERRCODE='AV001'; END IF;
    v_first:=v_req#>'{references,0}';
    v_context:='topic|'||(v_first#>>'{scope,site_key}')||'|'||(v_first#>>'{scope,topic_key}');
    IF v_first#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_first#>>'{profile,mode}','') NOT IN ('document','peer')
    THEN RAISE EXCEPTION 'Source matrix scope denied' USING ERRCODE='AV001'; END IF;
    SELECT CASE n#>>'{operation,revision}' WHEN '1' THEN 1 WHEN '2' THEN 2 END
        INTO v_revision
        FROM jsonb_array_elements(convert_from(p_parent,'UTF8')::jsonb#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.source_vectors.analyze','knowledge_vector',
        'qdrant.knowledge.source_vectors.analyze','knowledge.source_matrix_request',v_revision,1);
    FOR v_reference IN SELECT value FROM jsonb_array_elements(v_req->'references') LOOP
        IF v_reference->'scope' IS DISTINCT FROM v_first->'scope'
           OR v_reference->'profile' IS DISTINCT FROM v_first->'profile'
           OR jsonb_typeof(v_reference->'items') IS DISTINCT FROM 'array'
        THEN RAISE EXCEPTION 'Source matrix profile denied' USING ERRCODE='AV001'; END IF;
        v_count:=v_count+jsonb_array_length(v_reference->'items');
        IF v_count>32 THEN RAISE EXCEPTION 'Source matrix item bound exceeded' USING ERRCODE='AV001'; END IF;
        PERFORM pipeline.require_knowledge_embedding_reference_v1(
            convert_to(v_reference::text,'UTF8'),v_context,v_first#>>'{profile,mode}'='document');
    END LOOP;
    IF v_count<2 THEN RAISE EXCEPTION 'Source matrix requires two sections' USING ERRCODE='AV001'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_source_matrix_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
