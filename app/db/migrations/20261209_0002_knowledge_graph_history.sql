-- Authoritative graph source: read the actual immutable verified-knowledge
-- ledger and its original basis under the existing topic policy. No new
-- table, arbitrary caller graph, site-wide grant or second source of truth.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.prepare_knowledge_graph_history_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 8192
    THEN RAISE EXCEPTION 'Knowledge graph input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR jsonb_typeof(v_req) IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_req->'scope') IS DISTINCT FROM 'object'
       OR (v_req-ARRAY['scope']::text[])<>'{}'::jsonb
       OR ((v_req->'scope')-ARRAY['tenant_id','site_key','topic_key']::text[])<>'{}'::jsonb
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
            WHERE context_key=v_context AND tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Knowledge graph topic scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'graph.knowledge_history.prepare','postgres_store',
        'postgres.graph.knowledge_history.prepare','graph.knowledge_history_query');
    RETURN QUERY
        SELECT pipeline.resolve_verified_knowledge_read_v1(
            v_context,v_tenant,k.claim_key,'exact',k.revision)
        FROM kb.verified_knowledge_revisions_v1 k
        WHERE k.context_key=v_context
        ORDER BY k.claim_key COLLATE "C",k.revision;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_knowledge_graph_history_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
