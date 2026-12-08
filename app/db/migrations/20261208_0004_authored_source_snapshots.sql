-- Author-supplied evidence is not a trusted remote capture or verified fact.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE kb.authored_source_snapshots_v1 (
    context_key TEXT NOT NULL,
    source_key TEXT NOT NULL CHECK(source_key COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    snapshot_key TEXT NOT NULL CHECK(snapshot_key COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    material JSONB NOT NULL CHECK(jsonb_typeof(material)='object'),
    summary JSONB NOT NULL CHECK(jsonb_typeof(summary)='object' AND octet_length(summary::text)<=8192),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(context_key,source_key,snapshot_key),
    CHECK(octet_length(material::text)<=524288)
);
CREATE TABLE pipeline.authored_source_receipts_v1 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    context_key TEXT NOT NULL,
    source_key TEXT NOT NULL,
    snapshot_key TEXT NOT NULL,
    observed_at_utc_seconds BIGINT NOT NULL CHECK(observed_at_utc_seconds>0),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(run_id,instance),
    FOREIGN KEY(context_key,source_key,snapshot_key)
        REFERENCES kb.authored_source_snapshots_v1(context_key,source_key,snapshot_key)
);
CREATE INDEX authored_source_observation_lookup_v1
    ON pipeline.authored_source_receipts_v1(context_key,source_key,snapshot_key,observed_at_utc_seconds);
ALTER TABLE kb.authored_source_snapshots_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.authored_source_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON kb.authored_source_snapshots_v1,pipeline.authored_source_receipts_v1 FROM PUBLIC;

CREATE FUNCTION kb.guard_authored_source_immutable_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Authored source snapshots and receipts are immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION kb.guard_authored_source_immutable_v1() FROM PUBLIC;
CREATE TRIGGER authored_snapshot_immutable BEFORE UPDATE OR DELETE
    ON kb.authored_source_snapshots_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_authored_source_immutable_v1();
CREATE TRIGGER authored_snapshot_no_truncate BEFORE TRUNCATE
    ON kb.authored_source_snapshots_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_authored_source_immutable_v1();
CREATE TRIGGER authored_receipt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.authored_source_receipts_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_authored_source_immutable_v1();
CREATE TRIGGER authored_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.authored_source_receipts_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_authored_source_immutable_v1();

CREATE FUNCTION pipeline.import_authored_source_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,
    p_content_hash TEXT,p_section_count INTEGER)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_source TEXT;v_snapshot TEXT;v_material JSONB;v_sha TEXT;
    v_summary JSONB;v_stored_summary JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_old pipeline.authored_source_receipts_v1%ROWTYPE;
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
REVOKE ALL ON FUNCTION pipeline.import_authored_source_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,TEXT,INTEGER) FROM PUBLIC;

-- Shared source resolution, independent of any claim or schema.
CREATE FUNCTION pipeline.resolve_knowledge_source_section_v1(
    v_context TEXT,v_tenant TEXT,v_scope JSONB,v_identity JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE STRICT SET search_path=pg_catalog AS $$
DECLARE v_source TEXT:=v_identity->>'source_key';v_snapshot TEXT:=v_identity->>'snapshot_ref';
    v_section TEXT:=v_identity->>'section_id';v_authored JSONB;v_captured JSONB;
    v_captured_hash TEXT;v_observed BIGINT;
BEGIN
    IF v_source LIKE 'authored:%' THEN
        SELECT material INTO v_authored FROM kb.authored_source_snapshots_v1
            WHERE context_key=v_context AND source_key=substring(v_source FROM 10) AND snapshot_key=v_snapshot;
    ELSIF v_section COLLATE "C" ~ '^[1-9][0-9]{0,18}$' THEN
        IF v_section::numeric<=9223372036854775807 THEN
            -- The final URL is the source identity; the requested URL remains
            -- in the immutable capture. Never treat a redirect alias as authority.
            SELECT jsonb_build_object('scope',v_scope,'source',
                jsonb_build_object('source_key',p.final_url,'snapshot_ref',format('pg-page:%s:%s',p.id,p.content_hash),
                    'section_id',s.id::text),'text',s.content_md),s.content_hash,
                floor(extract(epoch FROM p.snapshot_at))::bigint
                INTO v_captured,v_captured_hash,v_observed
                FROM raw.sections s JOIN raw.pages p ON p.id=s.page_id
                JOIN pipeline.raw_source_registration_receipts_v1 r ON r.page_id=p.id
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE s.id=v_section::bigint AND s.tenant_id=v_tenant AND p.tenant_id=v_tenant
                  AND r.tenant_id=v_tenant AND b.tenant_id=v_tenant AND b.context_key=v_context
                  AND s.id=ANY(r.section_ids) AND p.final_url=v_source AND r.final_url=p.final_url
                  AND p.final_url LIKE 'https://%'
                  AND p.source_observation->>'capture_dispatch_key'=r.capture_dispatch_key
                  AND p.source_observation->>'capture_sha256'=r.capture_sha256
                  AND p.source_observation->>'registration_dispatch_key'=r.dispatch_key
                  AND v_snapshot=format('pg-page:%s:%s',p.id,p.content_hash)
                  AND s.content_md IS NOT NULL AND s.content_hash IS NOT NULL;
        END IF;
    END IF;
    IF v_authored IS NOT NULL THEN
        v_observed:=(v_authored->>'observed_at_utc_seconds')::bigint;
    END IF;
    RETURN jsonb_build_object('authored',v_authored,'captured',v_captured,
        'captured_hash',v_captured_hash,'observed_at_utc_seconds',v_observed);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_knowledge_source_section_v1(TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

-- Logical catalog over existing durable owners. No copied source ledger.
CREATE FUNCTION pipeline.source_catalog_rows_v1(
    v_context TEXT,v_tenant TEXT,v_source TEXT,v_snapshot TEXT,
    v_after_source TEXT,v_after_snapshot TEXT,v_limit INTEGER,v_filter JSONB DEFAULT '{}'::jsonb)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(q.doc ORDER BY q.source_key COLLATE "C",q.snapshot_ref COLLATE "C"),'[]'::jsonb)
    FROM (
        SELECT all_sources.source_key,all_sources.snapshot_ref,all_sources.doc
        FROM (
            SELECT 'authored:'||a.source_key AS source_key,a.snapshot_key AS snapshot_ref,
                jsonb_build_object('kind','authored','summary',a.summary,
                    'latest_observed_at_utc_seconds',observations.latest_observed,
                    'observation_count',observations.observation_count,
                    'recorded_at_utc_seconds',floor(extract(epoch FROM a.recorded_at))::bigint) AS doc
            FROM kb.authored_source_snapshots_v1 a
            JOIN LATERAL (
                SELECT max(r.observed_at_utc_seconds) AS latest_observed,
                    count(DISTINCT r.observed_at_utc_seconds) AS observation_count
                FROM pipeline.authored_source_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE r.context_key=a.context_key AND r.source_key=a.source_key
                    AND r.snapshot_key=a.snapshot_key AND b.context_key=v_context AND b.tenant_id=v_tenant
            ) observations ON observations.observation_count>0
            WHERE a.context_key=v_context AND a.summary#>>'{scope,tenant_id}'=v_tenant
              AND (v_filter->>'origin' IS NULL OR a.summary->>'origin'=v_filter->>'origin')
              AND (v_filter->>'observed_from_utc_seconds' IS NULL OR
                  (a.summary->>'observed_at_utc_seconds')::numeric >= (v_filter->>'observed_from_utc_seconds')::numeric)
              AND (v_filter->>'observed_to_utc_seconds' IS NULL OR
                  (a.summary->>'observed_at_utc_seconds')::numeric <= (v_filter->>'observed_to_utc_seconds')::numeric)
              AND (v_filter->>'query' IS NULL OR
                  strpos(lower(a.material->>'text'),lower(v_filter->>'query'))>0 OR
                  strpos(lower(a.summary->>'origin_reference'),lower(v_filter->>'query'))>0)
            UNION ALL
            SELECT p.final_url,format('pg-page:%s:%s',p.id,p.content_hash),
                jsonb_build_object('kind','captured','source_key',p.final_url,
                    'snapshot_ref',format('pg-page:%s:%s',p.id,p.content_hash),
                    'requested_url',p.url,'redirect_chain',p.redirect_chain,
                    'content_type',p.content_type,'content_hash',p.content_hash,
                    'observed_at_utc_seconds',floor(extract(epoch FROM p.snapshot_at))::bigint,
                    'recorded_at_utc_seconds',floor(extract(epoch FROM r.recorded_at))::bigint,
                    'section_ids',to_jsonb(r.section_ids))
            FROM raw.pages p
            JOIN pipeline.raw_source_registration_receipts_v1 r ON r.page_id=p.id
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE p.tenant_id=v_tenant AND r.tenant_id=v_tenant
              AND b.tenant_id=v_tenant AND b.context_key=v_context
              AND (v_filter->>'origin' IS NULL OR v_filter->>'origin'='captured')
              AND (v_filter->>'observed_from_utc_seconds' IS NULL OR
                  floor(extract(epoch FROM p.snapshot_at)) >= (v_filter->>'observed_from_utc_seconds')::numeric)
              AND (v_filter->>'observed_to_utc_seconds' IS NULL OR
                  floor(extract(epoch FROM p.snapshot_at)) <= (v_filter->>'observed_to_utc_seconds')::numeric)
              AND (v_filter->>'query' IS NULL OR
                  strpos(lower(p.final_url),lower(v_filter->>'query'))>0 OR
                  strpos(lower(p.url),lower(v_filter->>'query'))>0 OR
                  EXISTS(SELECT 1 FROM raw.sections s WHERE s.page_id=p.id
                      AND s.tenant_id=v_tenant AND s.id=ANY(r.section_ids)
                      AND strpos(lower(s.content_md),lower(v_filter->>'query'))>0))
              AND r.final_url=p.final_url AND p.final_url LIKE 'https://%'
              AND p.source_observation->>'capture_dispatch_key'=r.capture_dispatch_key
              AND p.source_observation->>'capture_sha256'=r.capture_sha256
              AND p.source_observation->>'registration_dispatch_key'=r.dispatch_key
        ) all_sources
        WHERE (v_source IS NULL OR all_sources.source_key=v_source)
          AND (v_snapshot IS NULL OR all_sources.snapshot_ref=v_snapshot)
          AND (v_after_source IS NULL OR
              (all_sources.source_key COLLATE "C",all_sources.snapshot_ref COLLATE "C")>
              (v_after_source COLLATE "C",v_after_snapshot COLLATE "C"))
        ORDER BY all_sources.source_key COLLATE "C",all_sources.snapshot_ref COLLATE "C"
        LIMIT v_limit
    ) q
$$;
REVOKE ALL ON FUNCTION pipeline.source_catalog_rows_v1(TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,INTEGER,JSONB) FROM PUBLIC;

-- Chronological view over existing registered observations.
CREATE FUNCTION pipeline.source_observations_v1(
    v_context TEXT,v_tenant TEXT,v_source TEXT,v_after_time BIGINT,
    v_after_snapshot TEXT,v_limit INTEGER)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'reference',jsonb_build_object('source_key',v_source,'snapshot_ref',q.snapshot_ref),
        'observed_at_utc_seconds',q.observed_at,
        'recorded_at_utc_seconds',q.recorded_at)
        ORDER BY q.observed_at,q.snapshot_ref COLLATE "C"),'[]'::jsonb)
    FROM (
        SELECT all_observations.snapshot_ref,all_observations.observed_at,all_observations.recorded_at
        FROM (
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
        ) all_observations
        WHERE v_after_time IS NULL OR
            (all_observations.observed_at,all_observations.snapshot_ref COLLATE "C")>
            (v_after_time,v_after_snapshot COLLATE "C")
        ORDER BY all_observations.observed_at,all_observations.snapshot_ref COLLATE "C"
        LIMIT v_limit
    ) q
$$;
REVOKE ALL ON FUNCTION pipeline.source_observations_v1(TEXT,TEXT,TEXT,BIGINT,TEXT,INTEGER) FROM PUBLIC;

CREATE FUNCTION pipeline.read_source_catalog_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_source TEXT;v_snapshot TEXT;v_rows JSONB;
    v_selection JSONB;v_kind TEXT;v_after_source TEXT;v_after_snapshot TEXT;v_limit INTEGER;
    v_material JSONB;v_filter JSONB;v_observations JSONB;v_after_time BIGINT;
    v_assessed_at BIGINT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
    THEN RAISE EXCEPTION 'Source catalog input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_selection:=v_req->'selection';v_kind:=v_selection->>'kind';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_kind,'') NOT IN ('exact_section','list_snapshots','list_observations')
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Source catalog scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'evidence.sources.read',
        'postgres_store','postgres.evidence.sources.read','evidence.source_catalog_read');
    IF v_kind='exact_section' THEN
        v_source:=v_selection#>>'{reference,source_key}';
        v_snapshot:=v_selection#>>'{reference,snapshot_ref}';
        IF coalesce(octet_length(v_source),0) NOT BETWEEN 1 AND 4096
           OR coalesce(octet_length(v_snapshot),0) NOT BETWEEN 1 AND 512
           OR coalesce(octet_length(v_selection#>>'{reference,section_id}'),0) NOT BETWEEN 1 AND 512
        THEN RAISE EXCEPTION 'Source catalog exact identity denied' USING ERRCODE='AV001'; END IF;
        v_rows:=pipeline.source_catalog_rows_v1(v_context,v_tenant,v_source,v_snapshot,NULL,NULL,2);
        IF jsonb_array_length(v_rows)=1 THEN
            v_material:=pipeline.resolve_knowledge_source_section_v1(v_context,v_tenant,v_req->'scope',v_selection->'reference');
        END IF;
    ELSIF v_kind='list_observations' THEN
        v_source:=v_selection->>'source_key';
        v_after_snapshot:=v_selection#>>'{after,snapshot_ref}';
        IF coalesce(octet_length(v_source),0) NOT BETWEEN 1 AND 4096
           OR (v_after_snapshot IS NULL)<>(v_selection#>>'{after,observed_at_utc_seconds}' IS NULL)
           OR (v_after_snapshot IS NOT NULL AND
                (octet_length(v_after_snapshot) NOT BETWEEN 1 AND 512
                 OR jsonb_typeof(v_selection#>'{after,observed_at_utc_seconds}') IS DISTINCT FROM 'number'
                 OR coalesce(v_selection#>>'{after,observed_at_utc_seconds}','') !~ '^[0-9]+$'))
           OR jsonb_typeof(v_selection->'limit') IS DISTINCT FROM 'number'
           OR coalesce(v_selection->>'limit','') !~ '^[0-9]+$'
           OR (v_selection->>'limit')::numeric NOT BETWEEN 1 AND 16
        THEN RAISE EXCEPTION 'Source observation page denied' USING ERRCODE='AV001'; END IF;
        IF (v_selection#>>'{after,observed_at_utc_seconds}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Source observation cursor denied' USING ERRCODE='AV001'; END IF;
        v_after_time:=(v_selection#>>'{after,observed_at_utc_seconds}')::bigint;
        v_limit:=(v_selection->>'limit')::integer;
        v_observations:=pipeline.source_observations_v1(v_context,v_tenant,v_source,v_after_time,v_after_snapshot,v_limit+1);
        v_rows:='[]'::jsonb;
    ELSE
        v_source:=v_selection->>'source_key';v_after_source:=v_selection#>>'{after,source_key}';
        v_after_snapshot:=v_selection#>>'{after,snapshot_ref}';
        IF (v_source IS NOT NULL AND octet_length(v_source) NOT BETWEEN 1 AND 4096)
           OR (v_after_source IS NULL)<>(v_after_snapshot IS NULL)
           OR (v_after_source IS NOT NULL AND (octet_length(v_after_source) NOT BETWEEN 1 AND 4096
                OR octet_length(v_after_snapshot) NOT BETWEEN 1 AND 512
                OR (v_source IS NOT NULL AND v_source<>v_after_source)))
           OR jsonb_typeof(v_selection->'limit') IS DISTINCT FROM 'number'
           OR coalesce(v_selection->>'limit','') !~ '^[0-9]+$'
           OR (v_selection->>'limit')::numeric NOT BETWEEN 1 AND 16
        THEN RAISE EXCEPTION 'Source catalog page denied' USING ERRCODE='AV001'; END IF;
        v_limit:=(v_selection->>'limit')::integer;
        v_filter:=coalesce(nullif(v_selection->'filter','null'::jsonb),'{}'::jsonb);
        IF jsonb_typeof(v_filter) IS DISTINCT FROM 'object'
        THEN RAISE EXCEPTION 'Source catalog filter denied' USING ERRCODE='AV001'; END IF;
        IF EXISTS(SELECT 1 FROM jsonb_object_keys(v_filter) AS f(key)
                WHERE f.key NOT IN ('query','origin','observed_from_utc_seconds','observed_to_utc_seconds'))
           OR (v_filter->>'query' IS NOT NULL AND
                (jsonb_typeof(v_filter->'query') IS DISTINCT FROM 'string'
                 OR octet_length(v_filter->>'query') NOT BETWEEN 1 AND 256
                 OR btrim(v_filter->>'query')<>v_filter->>'query'
                 OR v_filter->>'query' COLLATE "C" ~ '[[:cntrl:]]'))
           OR (v_filter->>'origin' IS NOT NULL AND
                coalesce(v_filter->>'origin','') NOT IN ('captured','author_statement','customer_question','supplied_document'))
           OR EXISTS(SELECT 1 FROM jsonb_each(v_filter) AS f(key,value)
                WHERE f.key IN ('observed_from_utc_seconds','observed_to_utc_seconds') AND f.value<>'null'::jsonb
                  AND (jsonb_typeof(f.value) IS DISTINCT FROM 'number' OR f.value::text !~ '^[0-9]+$'))
        THEN RAISE EXCEPTION 'Source catalog filter denied' USING ERRCODE='AV001'; END IF;
        IF (v_filter->>'observed_from_utc_seconds')::numeric NOT BETWEEN 1 AND 9223372036854775807
           OR (v_filter->>'observed_to_utc_seconds')::numeric NOT BETWEEN 1 AND 9223372036854775807
           OR (v_filter->>'observed_from_utc_seconds')::numeric > (v_filter->>'observed_to_utc_seconds')::numeric
        THEN RAISE EXCEPTION 'Source catalog date range denied' USING ERRCODE='AV001'; END IF;
        v_rows:=pipeline.source_catalog_rows_v1(v_context,v_tenant,v_source,NULL,v_after_source,v_after_snapshot,v_limit+1,v_filter);
    END IF;
    v_assessed_at:=floor(extract(epoch FROM statement_timestamp()))::bigint;
    -- The policy helper is installed in the immediately following migration.
    IF jsonb_array_length(v_rows)>0 THEN
        v_rows:=pipeline.source_catalog_with_policies_v1(v_context,v_rows);
    END IF;
    RETURN jsonb_build_object('rows',v_rows,'material',v_material,'observations',v_observations,
        'assessed_at_utc_seconds',v_assessed_at);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_source_catalog_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

COMMIT;
