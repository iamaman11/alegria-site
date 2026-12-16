-- A receipt may exceed a Temporal payload. Keep the existing inline wire
-- budget and all policy/history checks. Only the admission function can
-- resolve a reference. Use JSON for the large arrays (JSONB size limit).
BEGIN;
SET LOCAL lock_timeout='5s';
ALTER TABLE pipeline.knowledge_graph_receipts_v1
    DROP CONSTRAINT knowledge_graph_receipts_v1_snapshot_bytes_check,
    ADD CONSTRAINT knowledge_graph_receipts_v1_snapshot_bytes_check
        CHECK (octet_length(snapshot_bytes) BETWEEN 1 AND 805306368);

CREATE OR REPLACE FUNCTION pipeline.knowledge_graph_receipt_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_dispatch TEXT,p_snapshot BYTEA)
RETURNS BYTEA LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_req JSONB;v_doc JSON;v_projection JSONB;v_revision TEXT;
    v_operation TEXT;v_kind TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_old pipeline.knowledge_graph_receipts_v1%ROWTYPE;
BEGIN
    IF coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
    THEN RAISE EXCEPTION 'Graph receipt parent denied' USING ERRCODE='AV001'; END IF;
    SELECT n#>>'{operation,id}' INTO v_operation
      FROM jsonb_array_elements(convert_from(p_parent,'UTF8')::jsonb#>'{plan,nodes}') n
      WHERE n->>'instance'=p_instance;
    v_context:=pipeline.admit_graph_source_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_operation);
    v_kind:=CASE v_operation WHEN 'graph.knowledge_history.prepare'
        THEN 'topic_knowledge_history' WHEN 'graph.page_inventory.prepare'
        THEN 'topic_page_inventory' WHEN 'graph.topic.prepare'
        THEN 'topic_graph' ELSE 'site_revision' END;
    IF coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR has_any_column_privilege(session_user,'pipeline.knowledge_graph_receipts_v1','SELECT')
       OR has_any_column_privilege(session_user,'pipeline.knowledge_graph_receipts_v1','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.knowledge_graph_receipts_v1','UPDATE')
       OR has_table_privilege(session_user,'pipeline.knowledge_graph_receipts_v1','DELETE')
       OR has_table_privilege(session_user,'pipeline.knowledge_graph_receipts_v1','TRUNCATE')
    THEN RAISE EXCEPTION 'Knowledge graph receipt identity denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_old FROM pipeline.knowledge_graph_receipts_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.tenant_id IS DISTINCT FROM v_tenant OR v_old.context_key IS DISTINCT FROM v_context
           OR v_old.parent_run IS DISTINCT FROM p_parent_run
           OR v_old.parent_sha256 IS DISTINCT FROM encode(public.digest(p_parent,'sha256'),'hex')
           OR v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_bytes IS DISTINCT FROM p_input
           OR v_old.snapshot_sha256 IS DISTINCT FROM encode(public.digest(v_old.snapshot_bytes,'sha256'),'hex')
           OR (p_snapshot IS NOT NULL AND p_snapshot IS DISTINCT FROM v_old.snapshot_bytes)
        THEN RAISE EXCEPTION 'Knowledge graph exact receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN v_old.snapshot_bytes;
    END IF;
    IF p_snapshot IS NULL THEN RETURN NULL; END IF;
    IF octet_length(p_snapshot) NOT BETWEEN 1 AND 805306368
    THEN RAISE EXCEPTION 'Knowledge graph receipt size denied' USING ERRCODE='AV004'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_doc:=convert_from(p_snapshot,'UTF8')::json;v_projection:=(v_doc->'projection')::jsonb;
    v_revision:=v_projection->>'revision';
    IF v_projection->'scope' IS DISTINCT FROM ((v_req->'scope')-'topic_key'::text)
       OR v_projection->'corpus' IS DISTINCT FROM (CASE WHEN v_kind='site_revision'
           THEN jsonb_build_object('kind',v_kind)
           ELSE jsonb_build_object('kind',v_kind,'topic_key',v_req#>>'{scope,topic_key}') END)
       OR v_projection#>>'{source,owner}' IS DISTINCT FROM 'postgres_store'
       OR v_projection#>>'{source,artifact_key}' IS DISTINCT FROM v_context
       OR v_projection#>>'{source,revision}' IS DISTINCT FROM v_revision
       OR coalesce(v_revision,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_projection->>'content_hash','') !~ '^[0-9a-f]{64}$'
       OR v_projection#>>'{source,content_hash}' IS DISTINCT FROM v_projection->>'content_hash'
       OR coalesce(v_doc->>'snapshot_hash','') !~ '^[0-9a-f]{64}$'
       OR (v_doc->'coverage')::jsonb IS DISTINCT FROM '{"kind":"whole_revision"}'::jsonb
       OR json_typeof(v_doc->'nodes') IS DISTINCT FROM 'array'
       OR json_typeof(v_doc->'edges') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Knowledge graph receipt manifest denied' USING ERRCODE='AV003'; END IF;
    IF v_projection->>'node_count' IS DISTINCT FROM json_array_length(v_doc->'nodes')::text
       OR v_projection->>'edge_count' IS DISTINCT FROM json_array_length(v_doc->'edges')::text
    THEN RAISE EXCEPTION 'Knowledge graph receipt coverage denied' USING ERRCODE='AV003'; END IF;
    -- Serialize only identical projection identities, not all topic reads.
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-graph|'||v_tenant||'|'||v_context||'|'||v_revision,0));
    IF EXISTS(SELECT 1 FROM pipeline.knowledge_graph_receipts_v1 r
              WHERE r.tenant_id=v_tenant AND r.context_key=v_context AND r.revision=v_revision
                AND (r.projection IS DISTINCT FROM v_projection OR r.snapshot_bytes IS DISTINCT FROM p_snapshot))
    THEN RAISE EXCEPTION 'Knowledge graph revision content conflict' USING ERRCODE='AV003'; END IF;
    INSERT INTO pipeline.knowledge_graph_receipts_v1(
        run_id,instance,tenant_id,context_key,parent_run,parent_sha256,dispatch_key,input_bytes,
        projection,revision,snapshot_bytes,snapshot_sha256)
    VALUES(p_run,p_instance,v_tenant,v_context,p_parent_run,encode(public.digest(p_parent,'sha256'),'hex'),
        p_dispatch,p_input,v_projection,v_revision,p_snapshot,encode(public.digest(p_snapshot,'sha256'),'hex'));
    RETURN p_snapshot;
END;
$$;

-- PostgreSQL cannot change a function return type in place. Preserve
-- existing explicit role grants and never expose the new function publicly.
CREATE TEMP TABLE graph_execute_roles ON COMMIT DROP AS
SELECT pg_catalog.pg_get_userbyid(a.grantee) AS role_name,a.is_grantable
FROM pg_catalog.pg_proc p CROSS JOIN LATERAL pg_catalog.aclexplode(p.proacl) a
WHERE p.oid='pipeline.authorize_graph_materialize_v1(uuid,text,bytea,bytea,text)'::regprocedure
  AND a.grantee NOT IN (0,p.proowner) AND a.privilege_type='EXECUTE';
DROP FUNCTION pipeline.authorize_graph_materialize_v1(UUID,TEXT,BYTEA,BYTEA,TEXT);
CREATE FUNCTION pipeline.authorize_graph_materialize_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS BYTEA LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_stored BOOLEAN;v_bytes BYTEA;v_req JSONB;v_context TEXT;v_parent JSONB;v_node JSONB;v_binding JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 458752
       OR coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
    THEN RAISE EXCEPTION 'Graph materialization input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_stored:=coalesce(v_req->'coverage'='{"kind":"stored_revision"}'::jsonb,false);
    IF v_stored AND (v_req->'nodes' IS DISTINCT FROM '[]'::jsonb
                  OR v_req->'edges' IS DISTINCT FROM '[]'::jsonb)
    THEN RAISE EXCEPTION 'Nonempty graph reference' USING ERRCODE='AV001'; END IF;
    v_context:=pipeline.require_knowledge_graph_projection_v1(v_req->'projection',
        CASE WHEN v_stored THEN NULL ELSE p_input END);
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Graph materialization node denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_binding:=v_node#>'{inputs,input}';
    IF v_binding->>'source'='external' THEN
        PERFORM pipeline.require_site_architect_single_external_v1(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
            'graph.projection.materialize','graph_neo4j','neo4j.graph.projection.materialize','graph.snapshot');
        IF v_stored THEN
            SELECT r.snapshot_bytes INTO STRICT v_bytes
              FROM pipeline.knowledge_graph_receipts_v1 r
              WHERE r.tenant_id=v_tenant AND r.context_key=v_context AND r.projection=v_req->'projection'
                AND r.snapshot_sha256=encode(public.digest(r.snapshot_bytes,'sha256'),'hex')
              LIMIT 1;
        END IF;
        RETURN v_bytes;
    END IF;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent#>>'{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent#>>'{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_node->'operation' IS DISTINCT FROM '{"id":"graph.projection.materialize","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["neo4j.graph.projection.materialize"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('input',v_binding)
       OR v_binding->>'source' IS DISTINCT FROM 'produced'
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'graph_neo4j'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR has_function_privilege(session_user,'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)','EXECUTE')
       OR NOT EXISTS(SELECT 1 FROM pipeline.site_architect_produced_inputs_v1 a
            JOIN pipeline.knowledge_graph_receipts_v1 r ON r.run_id=a.run_id
                AND r.instance=a.producer_evidence->>'producer'
                AND r.dispatch_key=a.producer_evidence->>'dispatch_execution_key'
                AND ((NOT v_stored AND r.snapshot_bytes=p_input) OR (v_stored AND r.projection=v_req->'projection'))
                AND r.tenant_id=v_tenant AND r.context_key=v_context
            WHERE a.run_id=p_run AND a.instance=p_instance AND a.port='input'
              AND a.tenant_id=v_tenant AND a.context_key=v_context AND a.parent_run=p_parent_run
              AND a.parent_sha256=encode(public.digest(p_parent,'sha256'),'hex')
              AND a.schema_id='graph.snapshot' AND a.schema_revision=1
              AND a.input_sha256=encode(public.digest(p_input,'sha256'),'hex')
              AND a.recorded_by<>session_user
              AND v_binding=jsonb_build_object('source','produced',
                  'producer',a.producer_evidence->>'producer','port',a.producer_evidence->>'port',
                  'artifact',a.producer_evidence->>'artifact_id'))
    THEN RAISE EXCEPTION 'Graph materialization produced input denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_policy_start_v1(
        p_run,p_parent_run,p_parent,v_context,'neo4j.graph.projection.materialize');
    IF v_stored THEN
        SELECT r.snapshot_bytes INTO STRICT v_bytes
          FROM pipeline.site_architect_produced_inputs_v1 a
          JOIN pipeline.knowledge_graph_receipts_v1 r ON r.run_id=a.run_id
            AND r.instance=a.producer_evidence->>'producer'
            AND r.dispatch_key=a.producer_evidence->>'dispatch_execution_key'
          WHERE a.run_id=p_run AND a.instance=p_instance AND a.port='input'
            AND a.input_sha256=encode(public.digest(p_input,'sha256'),'hex')
            AND r.tenant_id=v_tenant AND r.context_key=v_context AND r.projection=v_req->'projection'
            AND r.snapshot_sha256=encode(public.digest(r.snapshot_bytes,'sha256'),'hex');
    END IF;
    RETURN v_bytes;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_graph_materialize_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
DO $$
DECLARE r RECORD;
BEGIN
    FOR r IN SELECT * FROM pg_temp.graph_execute_roles LOOP
        EXECUTE format('GRANT EXECUTE ON FUNCTION pipeline.authorize_graph_materialize_v1(uuid,text,bytea,bytea,text) TO %I%s',
            r.role_name,CASE WHEN r.is_grantable THEN ' WITH GRANT OPTION' ELSE '' END);
    END LOOP;
END;
$$;
COMMIT;
