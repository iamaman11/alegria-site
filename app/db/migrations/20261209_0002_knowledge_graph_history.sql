-- Authoritative graph source: read the actual immutable verified-knowledge
-- ledger and its original basis under the existing topic policy. No new
-- arbitrary caller graph, site-wide grant or second source of truth.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.guard_site_graph_context_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF NEW.context_key LIKE 'site|%' AND (
        NEW.context_key COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
        OR NEW.provisioned_by IS DISTINCT FROM session_user
        OR NOT EXISTS(SELECT 1 FROM pg_roles WHERE rolname=session_user AND (rolsuper OR rolcreaterole))
    ) THEN RAISE EXCEPTION 'Site context requires canonical administrative ownership' USING ERRCODE='AV001'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_site_graph_context_v1() FROM PUBLIC;
CREATE TRIGGER guard_site_graph_context_v1 BEFORE INSERT ON pipeline.tenant_context_ownership
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_site_graph_context_v1();

CREATE FUNCTION pipeline.admit_graph_source_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,p_operation TEXT)
RETURNS TEXT LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_effect TEXT;v_schema TEXT;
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
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        p_operation,'postgres_store',v_effect,v_schema);
    RETURN v_context;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.admit_graph_source_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.prepare_knowledge_graph_history_v1(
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
        FROM kb.verified_knowledge_revisions_v1 k
        WHERE k.context_key=v_context
        ORDER BY k.claim_key COLLATE "C",k.revision;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_knowledge_graph_history_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

-- Authoritative current page inventory; recommendations remain candidate
-- evidence. Read all matching owned topic scopes in a single MVCC statement.
CREATE FUNCTION pipeline.read_topic_graph_pages_v1(v_context TEXT,v_tenant TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql STABLE
SET search_path=pg_catalog AS $$
BEGIN
    RETURN QUERY
        SELECT jsonb_build_object(
            'key',p.page_node_key,'scope_signature',s.scope_signature,
            'canonical_path',p.canonical_url_path,'locale',s.locale,
            'lifecycle_state',p.lifecycle_state,
            'parent_key',NULLIF(p.parent_page_node_key,''),
            'cluster_key',NULLIF(p.keyword_cluster_key,''),
            'blueprint_key',NULLIF(p.blueprint_key,''),
            'cms_status',c.current_status,'current_revision_id',c.current_revision_id,
            'current_revision',CASE WHEN r.revision_id IS NULL THEN NULL ELSE
                pipeline.cms_graph_revision_v1(r)
                END,
            'published',pub.evidence,
            'planned_targets',COALESCE((
                SELECT jsonb_agg(q.target_page_key ORDER BY q.target_page_key COLLATE "C")
                FROM (SELECT DISTINCT l.target_page_key FROM site.link_recommendations l
                    JOIN site.page_nodes t ON t.page_node_key=l.target_page_key
                    JOIN site.site_scopes ts ON ts.scope_signature=t.scope_signature
                    WHERE l.source_page_key=p.page_node_key
                      AND l.scope_signature=s.scope_signature
                      AND l.status IN ('candidate','accepted','applied')
                      AND (ts.context_key=v_context OR 'site|'||ts.site_key=v_context)
                      AND ts.subject_kind='topic'
                      AND EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership own
                          WHERE own.context_key=ts.context_key AND own.tenant_id=v_tenant)) q
                ),'[]'::jsonb))
        FROM site.page_nodes p
        JOIN site.site_scopes s ON s.scope_signature=p.scope_signature
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
        LEFT JOIN site.cms_pages c ON c.page_node_key=p.page_node_key
            AND c.scope_signature=s.scope_signature
        LEFT JOIN site.cms_page_revisions r ON r.revision_id=c.current_revision_id
            AND r.page_node_key=p.page_node_key
        LEFT JOIN pipeline.current_verified_topic_links_v1(v_tenant,v_context) AS pub(evidence)
            ON pub.evidence->>'page_key'=p.page_node_key
        WHERE (s.context_key=v_context OR 'site|'||s.site_key=v_context)
            AND s.subject_kind='topic' AND o.tenant_id=v_tenant
        ORDER BY p.page_node_key COLLATE "C";
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_topic_graph_pages_v1(TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.prepare_page_inventory_graph_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS SETOF JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    v_context:=pipeline.admit_graph_source_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,'graph.page_inventory.prepare');
    RETURN QUERY SELECT * FROM pipeline.read_topic_graph_pages_v1(v_context,v_tenant);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_page_inventory_graph_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

-- One statement snapshot, not a combination of separately observed revisions.
CREATE FUNCTION pipeline.prepare_topic_graph_v1(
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
                        v_context,v_tenant,k.claim_key,'exact',k.revision)) AS doc
            FROM kb.verified_knowledge_revisions_v1 k WHERE k.context_key=v_context
            UNION ALL
            SELECT 1,p.value->>'key',0::bigint,
                jsonb_build_object('kind','page','value',p.value)
            FROM pipeline.read_topic_graph_pages_v1(v_context,v_tenant) p(value)
        ) q ORDER BY q.kind,q.item_key COLLATE "C",q.revision;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_topic_graph_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

-- Enumerate every administratively owned topic of this site, including
-- empty topics, and read all authoritative rows in one statement snapshot.
CREATE FUNCTION pipeline.prepare_site_graph_v1(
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
                        t.context_key,v_tenant,k.claim_key,'exact',k.revision))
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
REVOKE ALL ON FUNCTION pipeline.prepare_site_graph_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

-- Exact output of an admitted producer. Not a second source of knowledge.
-- The bytes let a retry reproduce its original result even after more
-- authoritative knowledge revisions have been appended.
CREATE TABLE pipeline.knowledge_graph_receipts_v1 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    parent_sha256 TEXT NOT NULL CHECK(parent_sha256 ~ '^[0-9a-f]{64}$'),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_bytes BYTEA NOT NULL CHECK(octet_length(input_bytes) BETWEEN 1 AND 8192),
    projection JSONB NOT NULL CHECK(jsonb_typeof(projection)='object'),
    revision TEXT NOT NULL CHECK(revision ~ '^[0-9a-f]{64}$'),
    snapshot_bytes BYTEA NOT NULL CHECK(octet_length(snapshot_bytes) BETWEEN 1 AND 458752),
    snapshot_sha256 TEXT NOT NULL CHECK(snapshot_sha256 ~ '^[0-9a-f]{64}$'),
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(run_id,instance)
);
ALTER TABLE pipeline.knowledge_graph_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.knowledge_graph_receipts_v1 FROM PUBLIC;
CREATE INDEX knowledge_graph_receipt_revision_v1 ON pipeline.knowledge_graph_receipts_v1
    (tenant_id,context_key,revision);
CREATE FUNCTION pipeline.guard_knowledge_graph_receipt_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Knowledge graph receipt is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_knowledge_graph_receipt_v1() FROM PUBLIC;
CREATE TRIGGER knowledge_graph_receipt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.knowledge_graph_receipts_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_knowledge_graph_receipt_v1();
CREATE TRIGGER knowledge_graph_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.knowledge_graph_receipts_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_knowledge_graph_receipt_v1();

-- A private, exact producer receipt call, using the same installed reader.
-- NULL loads this dispatch only; non-NULL records its canonical result.
CREATE FUNCTION pipeline.knowledge_graph_receipt_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_dispatch TEXT,p_snapshot BYTEA)
RETURNS BYTEA LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_context TEXT;v_req JSONB;v_doc JSONB;v_projection JSONB;v_revision TEXT;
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
    IF octet_length(p_snapshot) NOT BETWEEN 1 AND 458752
    THEN RAISE EXCEPTION 'Knowledge graph receipt size denied' USING ERRCODE='AV004'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_doc:=convert_from(p_snapshot,'UTF8')::jsonb;v_projection:=v_doc->'projection';
    v_revision:=v_projection->>'revision';
    IF v_projection->'scope' IS DISTINCT FROM ((v_req->'scope')-'topic_key'::text)
       OR v_projection->'corpus' IS DISTINCT FROM CASE WHEN v_kind='site_revision'
           THEN jsonb_build_object('kind',v_kind)
           ELSE jsonb_build_object('kind',v_kind,'topic_key',v_req#>>'{scope,topic_key}') END
       OR v_projection#>>'{source,owner}' IS DISTINCT FROM 'postgres_store'
       OR v_projection#>>'{source,artifact_key}' IS DISTINCT FROM v_context
       OR v_projection#>>'{source,revision}' IS DISTINCT FROM v_revision
       OR coalesce(v_revision,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_projection->>'content_hash','') !~ '^[0-9a-f]{64}$'
       OR v_projection#>>'{source,content_hash}' IS DISTINCT FROM v_projection->>'content_hash'
       OR coalesce(v_doc->>'snapshot_hash','') !~ '^[0-9a-f]{64}$'
       OR v_doc->'coverage' IS DISTINCT FROM '{"kind":"whole_revision"}'::jsonb
       OR jsonb_typeof(v_doc->'nodes') IS DISTINCT FROM 'array'
       OR jsonb_typeof(v_doc->'edges') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Knowledge graph receipt manifest denied' USING ERRCODE='AV003'; END IF;
    IF v_projection->>'node_count' IS DISTINCT FROM jsonb_array_length(v_doc->'nodes')::text
       OR v_projection->>'edge_count' IS DISTINCT FROM jsonb_array_length(v_doc->'edges')::text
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
REVOKE ALL ON FUNCTION pipeline.knowledge_graph_receipt_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,BYTEA) FROM PUBLIC;

-- Both manifests must identify exact, immutable, same-scope owner receipts.
-- This read never guesses the latest projection from receipt insertion time.
CREATE FUNCTION pipeline.read_graph_revision_pair_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS TABLE(baseline BYTEA,observed BYTEA) LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_before JSONB;v_after JSONB;v_context TEXT;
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
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'graph.revisions.compare','postgres_store','postgres.graph.revisions.compare','graph.revision_pair');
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
REVOKE ALL ON FUNCTION pipeline.read_graph_revision_pair_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

-- The graph owner gets only an admission decision. No source body or
-- provider data crosses directly between PostgreSQL and Neo4j.
CREATE FUNCTION pipeline.require_knowledge_graph_projection_v1(p_projection JSONB,p_snapshot BYTEA)
RETURNS TEXT LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();v_context TEXT;
BEGIN
    IF p_projection#>>'{corpus,kind}'='site_revision' THEN
        v_context:='site|'||(p_projection#>>'{scope,site_key}');
        IF coalesce(v_context,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
        THEN RAISE EXCEPTION 'Graph site identity denied' USING ERRCODE='AV001'; END IF;
    ELSE
        v_context:='topic|'||(p_projection#>>'{scope,site_key}')||'|'||(p_projection#>>'{corpus,topic_key}');
        IF coalesce(p_projection#>>'{corpus,kind}','') NOT IN
           ('topic_knowledge_history','topic_page_inventory','topic_graph')
           OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
        THEN RAISE EXCEPTION 'Graph topic identity denied' USING ERRCODE='AV001'; END IF;
    END IF;
    IF v_tenant IS NULL OR p_projection#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR has_function_privilege(session_user,'pipeline.knowledge_graph_receipt_v1(uuid,text,bytea,bytea,text,text,bytea)','EXECUTE')
       OR has_any_column_privilege(session_user,'pipeline.knowledge_graph_receipts_v1','SELECT')
       OR NOT EXISTS(SELECT 1 FROM pipeline.knowledge_graph_receipts_v1 r
            WHERE r.tenant_id=v_tenant AND r.context_key=v_context
              AND r.revision=p_projection->>'revision' AND r.projection=p_projection
              AND r.snapshot_sha256=encode(public.digest(r.snapshot_bytes,'sha256'),'hex')
              AND (p_snapshot IS NULL OR r.snapshot_bytes=p_snapshot))
    THEN RAISE EXCEPTION 'Knowledge graph authoritative revision denied' USING ERRCODE='AV001'; END IF;
    RETURN v_context;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_knowledge_graph_projection_v1(JSONB,BYTEA) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_graph_selected_revision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_revision BYTEA,p_selection BYTEA,p_operation TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_projection JSONB;v_context TEXT;v_parent JSONB;v_node JSONB;
    v_binding JSONB;v_artifact TEXT;v_bytes JSONB;v_effect TEXT;v_schema TEXT;
    v_port TEXT:='projection';v_input_schema TEXT:='graph.revision';v_limit INTEGER:=8192;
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
    IF v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',p_operation,'revision',1)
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
REVOKE ALL ON FUNCTION pipeline.authorize_graph_selected_revision_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_graph_neighborhood_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_revision BYTEA,p_selection BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.authorize_graph_selected_revision_v1(
        p_run,p_parent_run,p_parent,p_instance,p_revision,p_selection,'graph.neighborhood.read');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_graph_neighborhood_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_graph_pagerank_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_revision BYTEA,p_selection BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.authorize_graph_selected_revision_v1(
        p_run,p_parent_run,p_parent,p_instance,p_revision,p_selection,'graph.pagerank.analyze');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_graph_pagerank_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_graph_communities_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_revision BYTEA,p_selection BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.authorize_graph_selected_revision_v1(
        p_run,p_parent_run,p_parent,p_instance,p_revision,p_selection,'graph.communities.analyze');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_graph_communities_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_graph_similarity_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_revision BYTEA,p_selection BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.authorize_graph_selected_revision_v1(
        p_run,p_parent_run,p_parent,p_instance,p_revision,p_selection,'graph.similarity.analyze');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_graph_similarity_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_graph_impact_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_revision BYTEA,p_selection BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.authorize_graph_selected_revision_v1(
        p_run,p_parent_run,p_parent,p_instance,p_revision,p_selection,'graph.impact.analyze');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_graph_impact_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_graph_materialize_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_parent JSONB;v_node JSONB;v_binding JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 458752
       OR coalesce(octet_length(p_parent),0) NOT BETWEEN 1 AND 8388608
    THEN RAISE EXCEPTION 'Graph materialization input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:=pipeline.require_knowledge_graph_projection_v1(v_req->'projection',p_input);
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
        RETURN;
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
                AND r.snapshot_bytes=p_input AND r.tenant_id=v_tenant AND r.context_key=v_context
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
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_graph_materialize_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.authorize_graph_links_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_instance TEXT,p_revision BYTEA,p_selection BYTEA)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.authorize_graph_selected_revision_v1(
        p_run,p_parent_run,p_parent,p_instance,p_revision,p_selection,'graph.links.discover');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.authorize_graph_links_v1(UUID,TEXT,BYTEA,TEXT,BYTEA,BYTEA) FROM PUBLIC;

COMMIT;
