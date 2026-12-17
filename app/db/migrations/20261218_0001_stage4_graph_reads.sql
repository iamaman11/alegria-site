-- Stage 4 graph-specific admissions. Keep existing grants, receipt bodies
-- and V1 node/port identities. Only the three explicitly listed operations
-- accept revision 2 under the same signed native policy.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.graph_operation_revision_v2(p_parent bytea,p_instance text,p_operation text)
RETURNS integer LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN EXISTS (
        SELECT 1 FROM jsonb_array_elements(convert_from(p_parent,'UTF8')::jsonb#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance
          AND n->'operation'=jsonb_build_object('id',p_operation,'revision',2)
    ) THEN 2 ELSE 1 END
$$;
REVOKE ALL ON FUNCTION pipeline.graph_operation_revision_v2(bytea,text,text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.admit_graph_source_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,p_operation TEXT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_effect TEXT;v_schema TEXT;
    v_operation_revision integer:=1;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    CASE p_operation
      WHEN 'graph.knowledge_history.prepare' THEN
        v_effect:='postgres.graph.knowledge_history.prepare';v_schema:='graph.knowledge_history_query';
      WHEN 'graph.page_inventory.prepare' THEN
        v_effect:='postgres.graph.page_inventory.prepare';v_schema:='graph.page_inventory_query';
      WHEN 'graph.topic.prepare' THEN
        v_effect:='postgres.graph.topic.prepare';v_schema:='graph.topic_query';
      WHEN 'graph.site.prepare' THEN
        v_effect:='postgres.graph.site.prepare';v_schema:='graph.site_query';
      ELSE RAISE EXCEPTION 'Graph source operation denied' USING ERRCODE='AV001';
    END CASE;
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 8192
    THEN RAISE EXCEPTION 'Knowledge graph input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    IF p_operation='graph.site.prepare' THEN
        v_context:='site|'||(v_req#>>'{scope,site_key}');
        IF coalesce(v_context,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
           OR (v_req->'scope') ? 'topic_key'
        THEN RAISE EXCEPTION 'Graph site scope denied' USING ERRCODE='AV001'; END IF;
    ELSE
        v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
        IF coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
        THEN RAISE EXCEPTION 'Graph topic scope denied' USING ERRCODE='AV001'; END IF;
    END IF;
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR jsonb_typeof(v_req) IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_req->'scope') IS DISTINCT FROM 'object'
       OR (v_req-ARRAY['scope']::text[])<>'{}'::jsonb
       OR ((v_req->'scope')-ARRAY['tenant_id','site_key','topic_key']::text[])<>'{}'::jsonb
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
            WHERE context_key=v_context AND tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Knowledge graph topic scope denied' USING ERRCODE='AV001'; END IF;
    IF p_operation='graph.site.prepare' AND octet_length(p_parent) BETWEEN 1 AND 8388608 THEN
        v_operation_revision:=pipeline.graph_operation_revision_v2(p_parent,p_instance,p_operation);
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        p_operation,'postgres_store',v_effect,v_schema,v_operation_revision,1);
    RETURN v_context;
END;
$$;

-- Extract only exact persisted bindings from authored CMS revisions. The
-- rest of the block body, including text, stays with the CMS owner.
CREATE FUNCTION pipeline.cms_dependency_blocks_v2(p_page text,p_revision text)
RETURNS jsonb LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'block_key',b->>'key',
        'citations',coalesce((
            SELECT jsonb_agg(DISTINCT value ORDER BY value)
            FROM (
                SELECT value FROM jsonb_array_elements(coalesce(b->'evidence','[]'::jsonb))
                UNION ALL SELECT b#>'{body,source}' WHERE b#>>'{body,kind}'='quote'
            ) refs WHERE value->>'kind'='knowledge'
        ),'[]'::jsonb),
        'media',coalesce((
            SELECT jsonb_agg(DISTINCT binding ORDER BY binding)
            FROM jsonb_array_elements(r.media_bindings) binding
            WHERE EXISTS (
                SELECT 1 FROM (
                    SELECT b#>'{body,media}' AS media WHERE b#>>'{body,kind}'='media'
                    UNION ALL
                    SELECT c->'media' FROM jsonb_array_elements(
                        CASE WHEN b#>>'{body,kind}'='cards' THEN b#>'{body,cards}' ELSE '[]'::jsonb END
                    ) c
                ) refs WHERE media->>'storage_key'=binding->>'storage_key'
                  AND media->>'content_hash'=binding->>'content_hash'
            )
        ),'[]'::jsonb),
        'link_targets',coalesce((
            SELECT jsonb_agg(DISTINCT link->>'page_key' ORDER BY link->>'page_key')
            FROM jsonb_path_query(b,'$.body.**.target ? (@.kind == "page")') link
        ),'[]'::jsonb)
    ) ORDER BY b->>'key'),'[]'::jsonb)
    FROM site.cms_page_revisions r
    CROSS JOIN LATERAL jsonb_array_elements(
        CASE WHEN r.authored_dispatch_key IS NOT NULL THEN r.body_payload->'blocks' ELSE '[]'::jsonb END
    ) b
    WHERE r.page_node_key=p_page AND r.revision_id=p_revision;
$$;
REVOKE ALL ON FUNCTION pipeline.cms_dependency_blocks_v2(text,text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.prepare_site_graph_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT; v_dependencies_v2 boolean;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    v_context:=pipeline.admit_graph_source_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'graph.site.prepare');
    v_dependencies_v2:=pipeline.graph_operation_revision_v2(p_parent,p_instance,'graph.site.prepare')=2;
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
                    pipeline.resolve_verified_knowledge_read_v2(
                        t.context_key,v_tenant,k.claim_key,'exact',k.revision,k.edition_key)
                        ||jsonb_build_object('policy_edition',nullif(k.edition_key,'{}'::jsonb)))
            FROM topics t JOIN kb.verified_knowledge_revisions_v1 k USING(context_key)
            UNION ALL
            SELECT t.topic_key,2,p.value->>'key',0::bigint,
                jsonb_build_object('kind','page','value',
                    CASE WHEN v_dependencies_v2 THEN
                        (CASE WHEN p.value->'published'<>'null'::jsonb THEN
                            jsonb_set(p.value,'{published,observed_path}',coalesce(observed.path,'null'::jsonb))
                        ELSE p.value END)
                        ||jsonb_build_object(
                            'market',nullif(s.market,''),
                            'current_blocks',pipeline.cms_dependency_blocks_v2(p.value->>'key',p.value->>'current_revision_id'),
                            'published_blocks',pipeline.cms_dependency_blocks_v2(p.value->>'key',p.value#>>'{published,revision_id}'))
                    ELSE p.value END)
            FROM pipeline.read_topic_graph_pages_v1(v_context,v_tenant) p(value)
            LEFT JOIN LATERAL (
                SELECT item->'canonical_url_path' AS path
                FROM pipeline.publishing_finalizations_v1 f
                CROSS JOIN LATERAL jsonb_array_elements(f.published_links_v1->'pages') item
                WHERE v_dependencies_v2 AND f.delivery_key=p.value#>>'{published,delivery_key}'
                  AND f.published_links_v1->>'verification_key'=p.value#>>'{published,verification_key}'
                  AND item->>'page_node_key'=p.value->>'key'
                  AND item->>'revision_id'=p.value#>>'{published,revision_id}'
            ) observed ON TRUE
            JOIN site.page_nodes n ON n.page_node_key=p.value->>'key'
            JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
            JOIN topics t ON t.context_key=s.context_key
        )
        SELECT jsonb_build_object('topic_key',q.topic_key,'row',q.doc)
        FROM rows q ORDER BY q.topic_key COLLATE "C",q.kind,q.item_key COLLATE "C",q.doc#>'{value,policy_edition}',q.revision;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.read_graph_revision_pair_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS TABLE(baseline BYTEA,observed BYTEA) LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_before JSONB;v_after JSONB;v_context TEXT;
    v_operation_revision integer:=1;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 8192
    THEN RAISE EXCEPTION 'Graph comparison input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_before:=v_req->'baseline';v_after:=v_req->'observed';
    IF jsonb_typeof(v_req) IS DISTINCT FROM 'object'
       OR (v_req-ARRAY['baseline','observed']::text[])<>'{}'::jsonb
       OR jsonb_typeof(v_before) IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_after) IS DISTINCT FROM 'object'
       OR v_before#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_before->'scope' IS DISTINCT FROM v_after->'scope'
       OR v_before->'corpus' IS DISTINCT FROM v_after->'corpus'
    THEN RAISE EXCEPTION 'Graph comparison scope denied' USING ERRCODE='AV001'; END IF;
    IF v_before#>>'{corpus,kind}'='site_revision' THEN
        v_context:='site|'||(v_before#>>'{scope,site_key}');
        IF coalesce(v_context,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
        THEN RAISE EXCEPTION 'Graph comparison site denied' USING ERRCODE='AV001'; END IF;
    ELSE
        v_context:='topic|'||(v_before#>>'{scope,site_key}')||'|'||(v_before#>>'{corpus,topic_key}');
        IF coalesce(v_before#>>'{corpus,kind}','') NOT IN
            ('topic_knowledge_history','topic_page_inventory','topic_graph')
           OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
        THEN RAISE EXCEPTION 'Graph comparison topic denied' USING ERRCODE='AV001'; END IF;
    END IF;
    IF octet_length(p_parent) BETWEEN 1 AND 8388608 THEN
        v_operation_revision:=pipeline.graph_operation_revision_v2(p_parent,p_instance,'graph.revisions.compare');
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'graph.revisions.compare','postgres_store','postgres.graph.revisions.compare','graph.revision_pair',
        v_operation_revision,1);
    SELECT r.snapshot_bytes INTO baseline
        FROM pipeline.knowledge_graph_receipts_v1 r
        WHERE r.tenant_id=v_tenant AND r.context_key=v_context
            AND r.revision=v_before->>'revision' AND r.projection=v_before
            AND r.snapshot_sha256=encode(public.digest(r.snapshot_bytes,'sha256'),'hex')
        ORDER BY r.run_id,r.instance LIMIT 1;
    SELECT r.snapshot_bytes INTO observed
        FROM pipeline.knowledge_graph_receipts_v1 r
        WHERE r.tenant_id=v_tenant AND r.context_key=v_context
            AND r.revision=v_after->>'revision' AND r.projection=v_after
            AND r.snapshot_sha256=encode(public.digest(r.snapshot_bytes,'sha256'),'hex')
        ORDER BY r.run_id,r.instance LIMIT 1;
    IF baseline IS NULL OR observed IS NULL
    THEN RAISE EXCEPTION 'Graph comparison receipt unavailable' USING ERRCODE='AV001'; END IF;
    RETURN NEXT;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.authorize_graph_selected_revision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_revision BYTEA,p_selection BYTEA,p_operation TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_projection JSONB;v_context TEXT;v_parent JSONB;v_node JSONB;
    v_binding JSONB;v_artifact TEXT;v_bytes JSONB;v_effect TEXT;v_schema TEXT;
    v_port TEXT:='projection';v_input_schema TEXT:='graph.revision';v_limit INTEGER:=8192;
    v_operation_revision integer:=1;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    CASE p_operation
      WHEN 'graph.neighborhood.read' THEN
        v_effect:='neo4j.graph.neighborhood.read';v_schema:='graph.neighborhood_selection';
      WHEN 'graph.pagerank.analyze' THEN
        v_effect:='neo4j.graph.pagerank.analyze';v_schema:='graph.pagerank_selection';
      WHEN 'graph.communities.analyze' THEN
        v_effect:='neo4j.graph.communities.analyze';v_schema:='graph.community_selection';
      WHEN 'graph.similarity.analyze' THEN
        v_effect:='neo4j.graph.similarity.analyze';v_schema:='graph.similarity_selection';
      WHEN 'graph.impact.analyze' THEN
        v_effect:='neo4j.graph.impact.analyze';v_schema:='graph.impact_selection';
        v_port:='snapshot';v_input_schema:='graph.snapshot';v_limit:=458752;
      WHEN 'graph.links.discover' THEN
        v_effect:='neo4j.graph.links.discover';v_schema:='graph.link_candidate_selection';
      ELSE RAISE EXCEPTION 'Graph selected operation denied' USING ERRCODE='AV001';
    END CASE;
    IF v_tenant IS NULL OR p_run IS NULL OR coalesce(octet_length(p_instance),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
       OR coalesce(octet_length(p_revision),0) NOT BETWEEN 1 AND v_limit
       OR coalesce(octet_length(p_selection),0) NOT BETWEEN 1 AND 8192
    THEN RAISE EXCEPTION 'Graph selected revision input denied' USING ERRCODE='AV001'; END IF;
    v_projection:=convert_from(p_revision,'UTF8')::jsonb;
    IF v_port='snapshot' THEN v_projection:=v_projection->'projection'; END IF;
    v_context:=pipeline.require_knowledge_graph_projection_v1(v_projection,NULL);
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Graph selected revision parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    IF p_operation='graph.neighborhood.read' AND v_node->'operation'->'revision'='2'::jsonb THEN
        v_operation_revision:=2;
    END IF;
    IF v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',v_operation_revision)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'graph_neo4j'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR ((v_node->'inputs')-ARRAY[v_port,'selection']::text[]) IS DISTINCT FROM '{}'::jsonb
    THEN RAISE EXCEPTION 'Graph selected revision exact node denied' USING ERRCODE='AV001'; END IF;
    v_artifact:=v_node#>>'{inputs,selection,artifact}';
    SELECT jsonb_agg(get_byte(p_selection,idx) ORDER BY idx) INTO v_bytes
        FROM generate_series(0,octet_length(p_selection)-1) AS bytes(idx);
    IF v_artifact IS NULL
       OR v_node#>'{inputs,selection}' IS DISTINCT FROM jsonb_build_object('source','external','artifact',v_artifact)
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',v_schema,'revision',1)
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_bytes
    THEN RAISE EXCEPTION 'Graph selected revision selection binding denied' USING ERRCODE='AV001'; END IF;
    v_binding:=v_node->'inputs'->v_port;v_artifact:=v_binding->>'artifact';
    IF v_binding->>'source'='external' THEN
        SELECT jsonb_agg(get_byte(p_revision,idx) ORDER BY idx) INTO v_bytes
            FROM generate_series(0,octet_length(p_revision)-1) AS bytes(idx);
        IF v_artifact IS NULL
           OR v_binding IS DISTINCT FROM jsonb_build_object('source','external','artifact',v_artifact)
           OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',v_input_schema,'revision',1)
           OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent#>'{plan,scope}'
           OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM v_bytes
        THEN RAISE EXCEPTION 'Graph selected revision external revision denied' USING ERRCODE='AV001'; END IF;
    ELSIF v_binding->>'source'='produced' THEN
        IF has_function_privilege(session_user,'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)','EXECUTE')
           OR NOT EXISTS(SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 a
               WHERE a.run_id=p_run AND a.instance=p_instance AND a.port=v_port
                 AND a.tenant_id=v_tenant AND a.context_key=v_context AND a.parent_run=p_parent_run
                 AND a.parent_sha256=encode(public.digest(p_parent,'sha256'),'hex')
                 AND a.schema_id=v_input_schema AND a.schema_revision=1
                 AND a.input_sha256=encode(public.digest(p_revision,'sha256'),'hex')
                 AND a.recorded_by<>session_user
                 AND v_binding=jsonb_build_object('source','produced',
                     'producer',a.producer_evidence->>'producer','port',a.producer_evidence->>'port',
                     'artifact',a.producer_evidence->>'artifact_id'))
        THEN RAISE EXCEPTION 'Graph selected revision produced revision denied' USING ERRCODE='AV001'; END IF;
    ELSE RAISE EXCEPTION 'Graph selected revision revision binding denied' USING ERRCODE='AV001';
    END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,v_context,v_effect);
END;
$$;

COMMIT;
