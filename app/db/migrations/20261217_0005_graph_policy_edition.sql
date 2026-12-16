-- Only the graph readers need the edition discriminator. Keep the
-- historical verified record and legacy graph IDs stable for unlabelled rows.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.prepare_knowledge_graph_history_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    v_context:=pipeline.admit_graph_source_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'graph.knowledge_history.prepare');
    RETURN QUERY
        SELECT pipeline.resolve_verified_knowledge_read_v1(
            v_context,v_tenant,k.claim_key,'exact',k.revision)
            ||jsonb_build_object('policy_edition',nullif(k.policy_edition_key,'{}'::jsonb))
        FROM kb.verified_knowledge_revisions_v1 k
        WHERE k.context_key=v_context
        ORDER BY k.claim_key COLLATE "C",k.revision;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.prepare_topic_graph_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    v_context:=pipeline.admit_graph_source_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'graph.topic.prepare');
    RETURN QUERY
        SELECT q.doc FROM (
            SELECT 0 AS kind,k.claim_key AS item_key,k.revision AS revision,
                jsonb_build_object('kind','knowledge','value',
                    pipeline.resolve_verified_knowledge_read_v1(
                        v_context,v_tenant,k.claim_key,'exact',k.revision)
                        ||jsonb_build_object('policy_edition',nullif(k.policy_edition_key,'{}'::jsonb))) AS doc
            FROM kb.verified_knowledge_revisions_v1 k WHERE k.context_key=v_context
            UNION ALL
            SELECT 1,p.value->>'key',0::bigint,
                jsonb_build_object('kind','page','value',p.value)
            FROM pipeline.read_topic_graph_pages_v1(v_context,v_tenant) p(value)
        ) q ORDER BY q.kind,q.item_key COLLATE "C",q.revision;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.prepare_site_graph_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    v_context:=pipeline.admit_graph_source_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'graph.site.prepare');
    RETURN QUERY
        WITH topics AS MATERIALIZED (
            SELECT o.context_key,split_part(o.context_key,'|',3) AS topic_key
            FROM pipeline.tenant_context_ownership o
            WHERE o.tenant_id=v_tenant AND split_part(o.context_key,'|',1)='topic'
                AND split_part(o.context_key,'|',2)=split_part(v_context,'|',2)
                AND o.context_key COLLATE "C" ~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
        ), rows AS (
            SELECT t.topic_key,0 AS kind,''::text AS item_key,0::bigint AS revision,NULL::jsonb AS doc
            FROM topics t
            UNION ALL
            SELECT t.topic_key,1,k.claim_key,k.revision,
                jsonb_build_object('kind','knowledge','value',
                    pipeline.resolve_verified_knowledge_read_v1(
                        t.context_key,v_tenant,k.claim_key,'exact',k.revision)
                        ||jsonb_build_object('policy_edition',nullif(k.policy_edition_key,'{}'::jsonb)))
            FROM topics t JOIN kb.verified_knowledge_revisions_v1 k USING(context_key)
            UNION ALL
            SELECT t.topic_key,2,p.value->>'key',0::bigint,
                jsonb_build_object('kind','page','value',p.value)
            FROM pipeline.read_topic_graph_pages_v1(v_context,v_tenant) p(value)
            JOIN site.page_nodes n ON n.page_node_key=p.value->>'key'
            JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
            JOIN topics t ON t.context_key=s.context_key
        )
        SELECT jsonb_build_object('topic_key',q.topic_key,'row',q.doc)
        FROM rows q ORDER BY q.topic_key COLLATE "C",q.kind,q.item_key COLLATE "C",q.revision;
END;
$$;

COMMIT;
