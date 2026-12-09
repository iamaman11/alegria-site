-- Durable, exact native matrix computation receipts. No editor decision,
-- page assignment, vector coordinates, paid reservation or mutable current pointer.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.source_matrix_receipts_v1 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    parent_sha256 TEXT NOT NULL CHECK(parent_sha256 ~ '^[0-9a-f]{64}$'),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    analysis_revision TEXT NOT NULL CHECK(analysis_revision ~ '^[0-9a-f]{64}$'),
    input_bytes BYTEA NOT NULL CHECK(octet_length(input_bytes) BETWEEN 1 AND 524288),
    report_bytes BYTEA NOT NULL CHECK(octet_length(report_bytes) BETWEEN 1 AND 131072),
    report_sha256 TEXT NOT NULL CHECK(report_sha256 ~ '^[0-9a-f]{64}$'),
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(run_id,instance)
);
ALTER TABLE pipeline.source_matrix_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.source_matrix_receipts_v1 FROM PUBLIC;
CREATE INDEX source_matrix_revision_v1 ON pipeline.source_matrix_receipts_v1
    (tenant_id,context_key,analysis_revision,recorded_at,run_id,instance);

CREATE FUNCTION pipeline.guard_source_matrix_receipt_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Source matrix receipt is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_source_matrix_receipt_v1() FROM PUBLIC;
CREATE TRIGGER source_matrix_receipt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.source_matrix_receipts_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_source_matrix_receipt_v1();
CREATE TRIGGER source_matrix_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.source_matrix_receipts_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_source_matrix_receipt_v1();

-- A worker may read only the receipt of the exact admitted dispatch, not
-- select a previous result by similarity, age or a "current" alias.
CREATE FUNCTION pipeline.load_source_matrix_receipt_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,p_dispatch TEXT)
RETURNS BYTEA LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_row pipeline.source_matrix_receipts_v1%ROWTYPE;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    PERFORM pipeline.authorize_source_matrix_v1(p_run,p_parent_run,p_parent,p_input,p_instance);
    IF coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR has_any_column_privilege(session_user,'pipeline.source_matrix_receipts_v1','SELECT')
       OR has_any_column_privilege(session_user,'pipeline.source_matrix_receipts_v1','INSERT')
       OR has_any_column_privilege(session_user,'pipeline.source_matrix_receipts_v1','UPDATE')
       OR has_table_privilege(session_user,'pipeline.source_matrix_receipts_v1','DELETE')
       OR has_table_privilege(session_user,'pipeline.source_matrix_receipts_v1','TRUNCATE')
    THEN RAISE EXCEPTION 'Source matrix receipt identity denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_row FROM pipeline.source_matrix_receipts_v1
        WHERE run_id=p_run AND instance=p_instance;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF v_row.tenant_id IS DISTINCT FROM v_tenant
       OR v_row.dispatch_key IS DISTINCT FROM p_dispatch
       OR v_row.parent_run IS DISTINCT FROM p_parent_run
       OR v_row.parent_sha256 IS DISTINCT FROM encode(public.digest(p_parent,'sha256'),'hex')
       OR v_row.input_bytes IS DISTINCT FROM p_input
       OR v_row.report_sha256 IS DISTINCT FROM encode(public.digest(v_row.report_bytes,'sha256'),'hex')
    THEN RAISE EXCEPTION 'Source matrix exact receipt conflict' USING ERRCODE='AV003'; END IF;
    RETURN v_row.report_bytes;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.load_source_matrix_receipt_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

-- The existing History-attested matrix owner computes and structurally
-- verifies the report before this exact-input receipt fence. SQL does not
-- claim to recalculate BLAKE3 or inspect Qdrant coordinates.
CREATE FUNCTION pipeline.record_source_matrix_receipt_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,p_dispatch TEXT,p_report BYTEA)
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_existing BYTEA;v_report JSONB;v_req JSONB;v_context TEXT;v_revision TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    v_existing:=pipeline.load_source_matrix_receipt_v1(p_run,p_parent_run,p_parent,p_input,p_instance,p_dispatch);
    IF coalesce(octet_length(p_report),0) NOT BETWEEN 1 AND 131072
    THEN RAISE EXCEPTION 'Source matrix report bound denied' USING ERRCODE='AV001'; END IF;
    IF v_existing IS NOT NULL THEN
        IF v_existing IS DISTINCT FROM p_report THEN
            RAISE EXCEPTION 'Source matrix receipt changed' USING ERRCODE='AV003';
        END IF;
        RETURN TRUE;
    END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_report:=convert_from(p_report,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{references,0,scope,site_key}')||'|'||(v_req#>>'{references,0,scope,topic_key}');
    v_revision:=v_report->>'analysis_revision';
    IF v_report->'scope' IS DISTINCT FROM v_req#>'{references,0,scope}'
       OR v_report->'profile' IS DISTINCT FROM v_req#>'{references,0,profile}'
       OR v_report->'policy' IS DISTINCT FROM v_req->'policy'
       OR coalesce(v_revision,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_report->>'input_hash','') !~ '^[0-9a-f]{64}$'
       OR v_report->>'algorithm' IS DISTINCT FROM 'complete_link_stable_key_v1'
       OR jsonb_typeof(v_report->'identities') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_report->'identities') NOT BETWEEN 2 AND 32
       OR jsonb_typeof(v_report->'lineage') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_report->'lineage')<>jsonb_array_length(v_report->'identities')
       OR jsonb_typeof(v_report->'pairs') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_report->'pairs')<>
           jsonb_array_length(v_report->'identities')*(jsonb_array_length(v_report->'identities')-1)/2
       OR v_report->>'compared_pairs' IS DISTINCT FROM jsonb_array_length(v_report->'pairs')::text
       OR jsonb_typeof(v_report->'groups') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Source matrix report identity denied' USING ERRCODE='AV003'; END IF;
    INSERT INTO pipeline.source_matrix_receipts_v1(
        run_id,instance,tenant_id,context_key,parent_run,parent_sha256,dispatch_key,
        analysis_revision,input_bytes,report_bytes,report_sha256)
    VALUES(p_run,p_instance,v_tenant,v_context,p_parent_run,encode(public.digest(p_parent,'sha256'),'hex'),
        p_dispatch,v_revision,p_input,p_report,encode(public.digest(p_report,'sha256'),'hex'))
    ON CONFLICT(run_id,instance) DO NOTHING;
    IF pipeline.load_source_matrix_receipt_v1(p_run,p_parent_run,p_parent,p_input,p_instance,p_dispatch)
        IS DISTINCT FROM p_report
    THEN RAISE EXCEPTION 'Source matrix receipt conflict' USING ERRCODE='AV003'; END IF;
    RETURN TRUE;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_source_matrix_receipt_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,BYTEA) FROM PUBLIC;

-- Independent PG owner read: no vector owner, Qdrant or provider required.
CREATE FUNCTION pipeline.read_source_matrix_revision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS TABLE(analysis_revision TEXT,input_bytes BYTEA,report_bytes BYTEA,computation_run_id UUID,dispatch_key TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_selection JSONB;v_revisions TEXT[];v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Source matrix revision read denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_selection:=v_req->'selection';
    IF v_selection->>'kind'='exact' THEN
        v_revisions:=ARRAY[v_selection->>'analysis_revision'];
    ELSIF v_selection->>'kind'='compare' THEN
        v_revisions:=ARRAY[v_selection->>'previous_revision',v_selection->>'analysis_revision'];
    ELSIF v_selection->>'kind'='assemble' THEN
        IF jsonb_typeof(v_selection->'revisions') IS DISTINCT FROM 'array'
           OR jsonb_array_length(v_selection->'revisions')>496
           OR v_selection#>'{corpus,references,0,scope}' IS DISTINCT FROM v_req->'scope'
           OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_selection->'revisions') r
                WHERE jsonb_typeof(r.value) IS DISTINCT FROM 'string')
        THEN RAISE EXCEPTION 'Source matrix assembly selection denied' USING ERRCODE='AV001'; END IF;
        v_revisions:=ARRAY(SELECT jsonb_array_elements_text(v_selection->'revisions'));
    ELSE RAISE EXCEPTION 'Source matrix revision selection denied' USING ERRCODE='AV001'; END IF;
    IF v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR EXISTS(SELECT 1 FROM unnest(v_revisions) AS r(revision)
            WHERE r.revision IS NULL OR r.revision !~ '^[0-9a-f]{64}$')
       OR cardinality(v_revisions)<>(SELECT count(DISTINCT r.revision) FROM unnest(v_revisions) AS r(revision))
       OR has_any_column_privilege(session_user,'pipeline.source_matrix_receipts_v1','SELECT')
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Source matrix revision scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.semantic_analysis.read','postgres_store',
        'postgres.knowledge.semantic_analysis.read','knowledge.source_matrix_read');
    IF EXISTS(
        SELECT 1 FROM pipeline.source_matrix_receipts_v1 r
        WHERE r.tenant_id=v_tenant AND r.context_key=v_context
          AND r.analysis_revision=ANY(v_revisions)
          AND r.report_sha256 IS DISTINCT FROM encode(public.digest(r.report_bytes,'sha256'),'hex')
    ) THEN RAISE EXCEPTION 'Source matrix saved report corrupt' USING ERRCODE='AV003'; END IF;
    -- Bound the total bytes delivered to one exact assembly, not corpus size.
    IF (SELECT coalesce(sum(octet_length(r.input_bytes)::bigint+octet_length(r.report_bytes)::bigint),0)
        FROM (SELECT DISTINCT ON (receipt.analysis_revision) receipt.input_bytes,receipt.report_bytes
            FROM pipeline.source_matrix_receipts_v1 receipt
            WHERE receipt.tenant_id=v_tenant AND receipt.context_key=v_context
              AND receipt.analysis_revision=ANY(v_revisions)
            ORDER BY receipt.analysis_revision,receipt.recorded_at,receipt.run_id,receipt.instance) r)>67108864
    THEN RAISE EXCEPTION 'Source matrix assembly byte budget exceeded' USING ERRCODE='AV004'; END IF;
    RETURN QUERY SELECT r.analysis_revision,r.input_bytes,r.report_bytes,r.run_id,r.dispatch_key
        FROM (SELECT DISTINCT ON (receipt.analysis_revision) receipt.*
            FROM pipeline.source_matrix_receipts_v1 receipt
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=receipt.run_id
            WHERE receipt.tenant_id=v_tenant AND receipt.context_key=v_context
              AND b.tenant_id=v_tenant AND b.context_key=v_context
              AND receipt.analysis_revision=ANY(v_revisions)
            ORDER BY receipt.analysis_revision,receipt.recorded_at,receipt.run_id,receipt.instance
        ) r ORDER BY r.analysis_revision;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_source_matrix_revision_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
