-- Read-only bridge from an independently committed Web receipt to a
-- raw-source registration operation. No archive reads, new network effects,
-- source attestation or raw writes are authorized by this function alone.
BEGIN;
SET LOCAL lock_timeout='5s';

-- The registration worker reuses the canonical Rust raw snapshot INSERT
-- in its own transaction. This receipt is finalized before that transaction
-- commits; the database does not confer source trust or Verified status.
CREATE TABLE pipeline.raw_source_registration_receipts_v1 (
    receipt_id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance_id TEXT NOT NULL CHECK (octet_length(instance_id) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    child_run TEXT NOT NULL CHECK (octet_length(child_run) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK (dispatch_key ~ '^[0-9a-f]{64}$'),
    source_sha256 TEXT NOT NULL CHECK (source_sha256 ~ '^[0-9a-f]{64}$'),
    capture_dispatch_key TEXT NOT NULL REFERENCES pipeline.web_owner_receipts_v1(dispatch_key),
    capture_sha256 TEXT NOT NULL CHECK (capture_sha256 ~ '^[0-9a-f]{64}$'),
    page_id BIGINT NOT NULL UNIQUE REFERENCES raw.pages(id),
    section_ids BIGINT[] NOT NULL CHECK (array_position(section_ids,NULL) IS NULL),
    final_url TEXT NOT NULL,
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(run_id,instance_id)
);
ALTER TABLE pipeline.raw_source_registration_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.raw_source_registration_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_raw_source_registration_receipt_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Raw source registration receipt is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_raw_source_registration_receipt_v1() FROM PUBLIC;
CREATE TRIGGER raw_source_registration_receipt_immutable
    BEFORE UPDATE OR DELETE ON pipeline.raw_source_registration_receipts_v1
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_raw_source_registration_receipt_v1();
CREATE TRIGGER raw_source_registration_receipt_no_truncate
    BEFORE TRUNCATE ON pipeline.raw_source_registration_receipts_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_raw_source_registration_receipt_v1();

-- Freeze only registered snapshots. Existing legacy raw rows retain their
-- existing mutation policy. Section writers lock the parent page before
-- checking the receipt; registration holds FOR UPDATE on that same page.
CREATE FUNCTION raw.guard_registered_source_snapshot_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_old BIGINT;v_new BIGINT;
BEGIN
    IF TG_TABLE_NAME='pages' THEN
        IF TG_OP='UPDATE'
           AND (to_jsonb(NEW)-'processed') IS NOT DISTINCT FROM (to_jsonb(OLD)-'processed')
        THEN RETURN NEW; END IF;
        IF EXISTS (SELECT 1 FROM pipeline.raw_source_registration_receipts_v1 r WHERE r.page_id=OLD.id)
        THEN RAISE EXCEPTION 'Registered raw page is immutable' USING ERRCODE='AV001'; END IF;
    ELSE
        IF TG_OP<>'INSERT' THEN v_old:=OLD.page_id; END IF;
        IF TG_OP<>'DELETE' THEN v_new:=NEW.page_id; END IF;
        PERFORM p.id FROM raw.pages p WHERE p.id IN (v_old,v_new) ORDER BY p.id FOR KEY SHARE;
        IF EXISTS (SELECT 1 FROM pipeline.raw_source_registration_receipts_v1 r
                   WHERE r.page_id IN (v_old,v_new))
        THEN RAISE EXCEPTION 'Registered raw sections are immutable' USING ERRCODE='AV001'; END IF;
    END IF;
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION raw.guard_registered_source_snapshot_v1() FROM PUBLIC;
CREATE TRIGGER guard_registered_raw_page_v1 BEFORE UPDATE OR DELETE ON raw.pages
    FOR EACH ROW EXECUTE FUNCTION raw.guard_registered_source_snapshot_v1();
CREATE TRIGGER guard_registered_raw_sections_v1 BEFORE INSERT OR UPDATE OR DELETE ON raw.sections
    FOR EACH ROW EXECUTE FUNCTION raw.guard_registered_source_snapshot_v1();

CREATE FUNCTION pipeline.read_raw_source_capture_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_parent BYTEA,p_source BYTEA)
RETURNS TABLE(capture_operation TEXT,capture_run_id UUID,capture_parent_run TEXT,
    capture_child_run TEXT,capture_instance TEXT,capture_result BYTEA,capture_sha256 TEXT,
    capture_parent_sha256 TEXT,capture_source_sha256 TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;b RECORD;c RECORD;
    v_parent JSONB;v_node JSONB;v_input JSONB;v_artifact TEXT;v_parent_sha TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_source IS NULL OR octet_length(p_source) NOT BETWEEN 1 AND 524288
       OR EXISTS (
          SELECT 1 FROM pg_catalog.pg_class rel
          JOIN pg_catalog.pg_namespace ns ON ns.oid=rel.relnamespace
          WHERE (ns.nspname,rel.relname) IN (
              ('pipeline','raw_source_registration_receipts_v1'),
              ('pipeline','web_owner_attempts_v1'),
              ('pipeline','web_owner_receipts_v1'),
              ('pipeline','web_owner_policies_v1'),
              ('pipeline','operation_dag_business_runs_v1'),
              ('pipeline','operation_dag_run_governance_v2'),
              ('pipeline','operation_dag_external_source_attestations_v1'),
              ('pipeline','operation_dag_one_step_request_grants_v1'),
              ('pipeline','operation_dag_one_step_request_approvals_v1'))
            AND (has_any_column_privilege(session_user,rel.oid,'INSERT')
              OR has_any_column_privilege(session_user,rel.oid,'UPDATE')
              OR has_table_privilege(session_user,rel.oid,'DELETE')
              OR has_table_privilege(session_user,rel.oid,'TRUNCATE')))
       OR has_any_column_privilege(session_user,'pipeline.raw_source_registration_receipts_v1','SELECT')
       OR has_any_column_privilege(session_user,'pipeline.web_owner_attempts_v1','SELECT')
       OR has_any_column_privilege(session_user,'pipeline.web_owner_receipts_v1','SELECT')
       OR has_function_privilege(session_user,
          'pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.confirm_web_owner_effect_v1(text,uuid,bytea)','EXECUTE')
    THEN
        RAISE EXCEPTION 'Raw source capture reader identity denied' USING ERRCODE='AV001';
    END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_input:=convert_from(p_source,'UTF8')::jsonb;
    IF jsonb_typeof(v_input) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input))<>4
       OR EXISTS (SELECT 1 FROM unnest(ARRAY['context_key','capture_dispatch_key',
             'source_url','content_hash']) k
             WHERE jsonb_typeof(v_input->k) IS DISTINCT FROM 'string'
                OR btrim(v_input->>k)='')
       OR octet_length(v_input->>'context_key') NOT BETWEEN 1 AND 512
       OR octet_length(v_input->>'source_url') NOT BETWEEN 1 AND 4096
       OR v_input->>'capture_dispatch_key' !~ '^[0-9a-f]{64}$'
       OR v_input->>'content_hash' !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Raw source capture locator denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2 h
        WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'Raw source governance pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 br WHERE br.run_id=p_run;
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    IF g.issued_by=session_user OR b.issued_by=session_user OR g.issued_by=b.issued_by
       OR g.context_key IS DISTINCT FROM v_input->>'context_key'
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,
            NOT EXISTS (SELECT 1 FROM pipeline.raw_source_registration_receipts_v1 rr
                WHERE rr.run_id=p_run AND rr.instance_id=p_instance
                  AND rr.recorded_by=session_user))
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR ((v_parent #> '{plan,allowed_effects}') @> '["evidence.raw_source.register"]'::jsonb) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'Raw source registration authority denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node #>> '{inputs,source,artifact}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"evidence.raw_source.register","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["evidence.raw_source.register"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('source',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"evidence.source_capture","revision":1}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_source,i) FROM generate_series(0,octet_length(p_source)-1) i))
    THEN RAISE EXCEPTION 'Raw source registration exact input denied' USING ERRCODE='AV001'; END IF;
    -- The prior capture must be a committed, immutable receipt for this
    -- tenant AND business context, not merely a caller-supplied digest.
    -- Its historical authority may have expired; no new Web effect occurs.
    SELECT a.operation_id,a.run_id,a.parent_run,a.child_run,a.instance_id,
           r.result_bytes,r.result_sha256,h.parent_start_sha256,a.source_sha256
      INTO c
      FROM pipeline.web_owner_attempts_v1 a
      JOIN pipeline.web_owner_receipts_v1 r ON r.dispatch_key=a.dispatch_key
      JOIN pipeline.operation_dag_business_runs_v1 br ON br.run_id=a.run_id
      JOIN pipeline.operation_dag_run_governance_v2 h ON h.parent_workflow_run_id=a.parent_run
     WHERE a.dispatch_key=v_input->>'capture_dispatch_key'
       AND a.tenant_id=p_tenant AND br.tenant_id=p_tenant AND h.tenant_id=p_tenant
       AND br.context_key=g.context_key AND h.context_key=g.context_key
       AND h.canonical_run_id=a.run_id AND a.run_id<>p_run
       AND a.started_by=r.confirmed_by AND a.started_by<>session_user
       AND a.operation_id IN ('web.public_page.fetch','web.site.crawl');
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Raw source committed capture unavailable' USING ERRCODE='AV001';
    END IF;
    -- Opaque receipt bytes are NOT authenticated HTML. The native owner
    -- must decode the correct Web result, attest its completed History,
    -- select the exact page and re-read/verify the private archive.
    RETURN QUERY SELECT c.operation_id,c.run_id,c.parent_run,c.child_run,c.instance_id,
        c.result_bytes,c.result_sha256,c.parent_start_sha256,c.source_sha256;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_raw_source_capture_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA) FROM PUBLIC;
-- Read or finalize the exact registration receipt, using the SAME authority
-- and per-run locks as the capture reader. The worker calls this with NULL
-- page_id before writing; an existing receipt is returned without INSERT.
-- For a new registration the canonical raw writer inserts page+sections
-- in that transaction and calls again with its page ID before COMMIT.
CREATE FUNCTION pipeline.record_raw_source_registration_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,p_child_run TEXT,
    p_dispatch TEXT,p_parent BYTEA,p_source BYTEA,p_page_id BIGINT)
RETURNS TABLE(receipt_id UUID,page_id BIGINT,section_ids BIGINT[],final_url TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE c RECORD;r RECORD;p RECORD;v_input JSONB;v_capture JSONB;v_page JSONB;
    v_source_sha TEXT;v_sections BIGINT[];v_final_url TEXT;v_captured_at TIMESTAMPTZ;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR (p_page_id IS NOT NULL AND p_page_id<=0)
       OR has_any_column_privilege(session_user,'raw.pages','UPDATE')
       OR has_any_column_privilege(session_user,'raw.sections','UPDATE')
       OR has_table_privilege(session_user,'raw.pages','DELETE')
       OR has_table_privilege(session_user,'raw.sections','DELETE')
       OR has_table_privilege(session_user,'raw.pages','TRUNCATE')
       OR has_table_privilege(session_user,'raw.sections','TRUNCATE')
    THEN RAISE EXCEPTION 'Raw source receipt owner identity denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO STRICT c FROM pipeline.read_raw_source_capture_v1(
        p_run,p_instance,p_tenant,p_parent_run,p_parent,p_source);
    v_input:=convert_from(p_source,'UTF8')::jsonb;
    v_source_sha:=encode(public.digest(p_source,'sha256'),'hex');
    SELECT * INTO r FROM pipeline.raw_source_registration_receipts_v1 rr
        WHERE rr.run_id=p_run AND rr.instance_id=p_instance;
    IF FOUND THEN
        IF r.tenant_id<>p_tenant OR r.parent_run<>p_parent_run OR r.child_run<>p_child_run
           OR r.dispatch_key<>p_dispatch OR r.source_sha256<>v_source_sha
           OR r.capture_dispatch_key<>v_input->>'capture_dispatch_key'
           OR r.capture_sha256<>c.capture_sha256 OR r.recorded_by<>session_user
           OR (p_page_id IS NOT NULL AND p_page_id<>r.page_id)
        THEN RAISE EXCEPTION 'Raw source registration receipt conflict' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT r.receipt_id,r.page_id,r.section_ids,r.final_url;
        RETURN;
    END IF;
    IF p_page_id IS NULL THEN RETURN; END IF;
    -- The trusted native worker checks canonical typed Web result, actual
    -- History and BLAKE3 of the returned archive bytes. SQL independently
    -- binds the row to the immutable Web receipt and storage projection.
    v_capture:=convert_from(c.capture_result,'UTF8')::jsonb;
    IF v_capture->>'tenant_id' IS DISTINCT FROM p_tenant
    THEN RAISE EXCEPTION 'Raw source capture tenant mismatch' USING ERRCODE='AV001'; END IF;
    IF c.capture_operation='web.public_page.fetch' THEN
        v_page:=v_capture;
        IF v_page->>'source_url' IS DISTINCT FROM v_input->>'source_url'
           OR v_page->>'content_hash' IS DISTINCT FROM v_input->>'content_hash'
        THEN RAISE EXCEPTION 'Raw source page selection denied' USING ERRCODE='AV001'; END IF;
    ELSE
        IF (SELECT count(*) FROM jsonb_array_elements(v_capture->'pages') page
              WHERE page #>> '{target,url}'=v_input->>'source_url'
                AND page->>'content_hash'=v_input->>'content_hash')<>1
        THEN RAISE EXCEPTION 'Raw source crawl selection denied' USING ERRCODE='AV001'; END IF;
        SELECT page INTO v_page FROM jsonb_array_elements(v_capture->'pages') page
          WHERE page #>> '{target,url}'=v_input->>'source_url'
            AND page->>'content_hash'=v_input->>'content_hash';
    END IF;
    v_final_url:=v_page->>'final_url';
    IF c.capture_operation='web.public_page.fetch' THEN
        IF v_page->>'captured_at_utc' IS NULL OR right(v_page->>'captured_at_utc',1)<>'Z'
        THEN RAISE EXCEPTION 'Raw source capture UTC timestamp missing' USING ERRCODE='AV001'; END IF;
        v_captured_at:=(v_page->>'captured_at_utc')::timestamptz;
    ELSE
        v_captured_at:=to_timestamp((v_page->>'captured_at_unix_millis')::bigint::double precision / 1000);
    END IF;
    IF v_captured_at IS NULL OR NOT isfinite(v_captured_at) OR v_captured_at>clock_timestamp()
    THEN RAISE EXCEPTION 'Raw source capture timestamp denied' USING ERRCODE='AV001'; END IF;
    SELECT rp.*,rp.xmin AS write_xid INTO p FROM raw.pages rp WHERE rp.id=p_page_id FOR UPDATE;
    IF NOT FOUND OR p.write_xid IS DISTINCT FROM pg_current_xact_id()::xid
       OR p.tenant_id IS DISTINCT FROM p_tenant
       OR p.url IS DISTINCT FROM v_input->>'source_url'
       OR p.final_url IS DISTINCT FROM v_final_url
       OR p.snapshot_at IS DISTINCT FROM v_captured_at
       OR p.crawled_at IS DISTINCT FROM v_captured_at
       OR p.content_hash IS DISTINCT FROM v_input->>'content_hash'
       OR p.raw_html IS NULL OR octet_length(p.raw_html) NOT BETWEEN 1 AND 2097152
       OR p.raw_html_bytes IS DISTINCT FROM octet_length(p.raw_html)
       OR p.raw_html_bytes::text IS DISTINCT FROM v_page->>'body_bytes'
       OR p.source_observation->>'capture_dispatch_key' IS DISTINCT FROM v_input->>'capture_dispatch_key'
       OR p.source_observation->>'capture_sha256' IS DISTINCT FROM c.capture_sha256
       OR p.source_observation->>'registration_dispatch_key' IS DISTINCT FROM p_dispatch
    THEN RAISE EXCEPTION 'Raw source persisted snapshot differs from capture' USING ERRCODE='AV001'; END IF;
    SELECT coalesce(array_agg(s.id ORDER BY s.section_order,s.id),ARRAY[]::bigint[])
        INTO v_sections FROM raw.sections s WHERE s.page_id=p_page_id;
    IF EXISTS (SELECT 1 FROM raw.sections s WHERE s.page_id=p_page_id
            AND (s.xmin IS DISTINCT FROM pg_current_xact_id()::xid
              OR s.tenant_id IS DISTINCT FROM p_tenant
              OR s.content_hash IS NULL OR s.content_hash !~ '^[0-9a-f]{64}$'))
    THEN RAISE EXCEPTION 'Raw source persisted sections denied' USING ERRCODE='AV001'; END IF;
    INSERT INTO pipeline.raw_source_registration_receipts_v1 AS rr
        (run_id,instance_id,tenant_id,parent_run,child_run,dispatch_key,source_sha256,
         capture_dispatch_key,capture_sha256,page_id,section_ids,final_url)
    VALUES(p_run,p_instance,p_tenant,p_parent_run,p_child_run,p_dispatch,v_source_sha,
           v_input->>'capture_dispatch_key',c.capture_sha256,p_page_id,v_sections,v_final_url)
    RETURNING rr.* INTO r;
    RETURN QUERY SELECT r.receipt_id,r.page_id,r.section_ids,r.final_url;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_raw_source_registration_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA,BIGINT) FROM PUBLIC;

COMMIT;
