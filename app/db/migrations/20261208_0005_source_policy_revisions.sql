-- Generic contextual source policy: the same decision model for authored
-- materials and registered network captures. No automatic fact verification.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE kb.source_policy_revisions_v1 (
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    source_kind TEXT NOT NULL CHECK(source_kind IN ('authored','captured')),
    source_key TEXT NOT NULL CHECK(octet_length(source_key) BETWEEN 1 AND 4096),
    -- Long URLs remain exact subject identities; only the internal index
    -- key is fixed-width. Never substitute this digest for the URL in DTOs.
    source_key_hash BYTEA GENERATED ALWAYS AS (public.digest(source_key,'sha256')) STORED,
    revision BIGINT NOT NULL CHECK(revision>0),
    policy_doc JSONB NOT NULL CHECK(jsonb_typeof(policy_doc)='object'),
    recorded_by TEXT NOT NULL CHECK(octet_length(recorded_by) BETWEEN 1 AND 256),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(context_key,source_kind,source_key_hash,revision),
    CHECK(octet_length(policy_doc::text)<=32768)
);
CREATE TABLE pipeline.source_policy_receipts_v1 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    context_key TEXT NOT NULL,
    source_kind TEXT NOT NULL,
    source_key TEXT NOT NULL CHECK(octet_length(source_key) BETWEEN 1 AND 4096),
    source_key_hash BYTEA GENERATED ALWAYS AS (public.digest(source_key,'sha256')) STORED,
    revision BIGINT NOT NULL,
    PRIMARY KEY(run_id,instance),
    FOREIGN KEY(context_key,source_kind,source_key_hash,revision)
        REFERENCES kb.source_policy_revisions_v1(context_key,source_kind,source_key_hash,revision)
);
ALTER TABLE kb.source_policy_revisions_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.source_policy_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON kb.source_policy_revisions_v1,pipeline.source_policy_receipts_v1 FROM PUBLIC;

CREATE FUNCTION kb.guard_source_policy_immutable_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Source policy revisions and receipts are immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION kb.guard_source_policy_immutable_v1() FROM PUBLIC;
CREATE TRIGGER source_policy_immutable BEFORE UPDATE OR DELETE
    ON kb.source_policy_revisions_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_source_policy_immutable_v1();
CREATE TRIGGER source_policy_no_truncate BEFORE TRUNCATE
    ON kb.source_policy_revisions_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_source_policy_immutable_v1();
CREATE TRIGGER source_policy_receipt_immutable BEFORE UPDATE OR DELETE
    ON pipeline.source_policy_receipts_v1 FOR EACH ROW EXECUTE FUNCTION kb.guard_source_policy_immutable_v1();
CREATE TRIGGER source_policy_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.source_policy_receipts_v1 FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_source_policy_immutable_v1();

CREATE FUNCTION pipeline.commit_source_policy_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_policy JSONB;v_context TEXT;v_kind TEXT;v_key TEXT;v_status TEXT;v_group TEXT;
    v_expected BIGINT;v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_principal TEXT;
    v_result JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_old pipeline.source_policy_receipts_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Source policy input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;v_policy:=v_req->'policy';
    v_context:='topic|'||(v_policy#>>'{scope,site_key}')||'|'||(v_policy#>>'{scope,topic_key}');
    v_kind:=v_policy#>>'{source,kind}';v_key:=v_policy#>>'{source,key}';
    v_status:=v_policy->>'status';v_group:=v_policy#>>'{authority,independence_group_key}';
    IF v_tenant IS NULL OR v_policy#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_kind,'') NOT IN ('authored','captured')
       OR (v_kind='authored' AND coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR (v_kind='captured' AND (coalesce(v_key,'') NOT LIKE 'https://%' OR octet_length(v_key)>4096))
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_status,'') NOT IN ('enabled','withdrawn')
       OR coalesce(v_policy#>>'{authority,authority_class}','') NOT IN
           ('primary_authority','delegated_authority','official_publisher','editorial','agency','forum','unknown')
       OR jsonb_typeof(v_policy#>'{authority,trust_level}') IS DISTINCT FROM 'number'
       OR coalesce(v_policy#>>'{authority,trust_level}','') !~ '^[0-9]+$'
       OR (v_policy#>>'{authority,trust_level}')::numeric NOT BETWEEN 0 AND 5
       OR (v_status='enabled' AND v_group IS NULL)
       OR (v_group IS NOT NULL AND (octet_length(v_group) NOT BETWEEN 1 AND 512 OR btrim(v_group)<>v_group))
       OR jsonb_typeof(v_policy->'freshness_ttl_days') IS DISTINCT FROM 'number'
       OR coalesce(v_policy->>'freshness_ttl_days','') !~ '^[0-9]+$'
       OR (v_policy->>'freshness_ttl_days')::numeric NOT BETWEEN 1 AND 4294967295
       OR jsonb_typeof(v_policy->'reason') IS DISTINCT FROM 'string'
       OR octet_length(v_policy->>'reason') NOT BETWEEN 1 AND 4096
       OR btrim(v_policy->>'reason')<>v_policy->>'reason'
       OR jsonb_typeof(v_req->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_policy->'revision') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'expected_revision','') !~ '^[0-9]+$'
       OR coalesce(v_policy->>'revision','') !~ '^[0-9]+$'
       OR (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_policy->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Source policy scope or decision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_policy->>'revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Source policy revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'evidence.source_policy.commit',
        'postgres_store','postgres.evidence.source_policy.commit','evidence.source_policy_commit');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant AND context_key=v_context;
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Source policy principal unavailable' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('source-policy|'||v_context||'|'||v_kind||'|'||
        encode(public.digest(v_key,'sha256'),'hex'),0));
    IF EXISTS(SELECT 1 FROM kb.source_policy_revisions_v1
        WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key<>v_key)
    THEN RAISE EXCEPTION 'Source policy identity collision' USING ERRCODE='AV003'; END IF;
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.source_policy_receipts_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
           OR v_old.context_key IS DISTINCT FROM v_context OR v_old.source_kind IS DISTINCT FROM v_kind
           OR v_old.source_key IS DISTINCT FROM v_key OR v_old.revision IS DISTINCT FROM v_revision
        THEN RAISE EXCEPTION 'Source policy receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        IF v_kind='authored' THEN
            IF NOT EXISTS(SELECT 1 FROM kb.authored_source_snapshots_v1
                WHERE context_key=v_context AND source_key=v_key)
            THEN RAISE EXCEPTION 'Authored policy source missing' USING ERRCODE='P0002'; END IF;
        ELSE
            -- Only an actually registered capture in this topic can acquire a
            -- policy. The final origin, not a redirected request, is the key.
            IF NOT EXISTS(SELECT 1 FROM pipeline.raw_source_registration_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE r.tenant_id=v_tenant AND b.tenant_id=v_tenant
                  AND b.context_key=v_context AND r.final_url=v_key)
            THEN RAISE EXCEPTION 'Captured policy source missing' USING ERRCODE='P0002'; END IF;
        END IF;
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.source_policy_revisions_v1
            WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key=v_key;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Source policy revision conflict' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.source_policy_revisions_v1(context_key,source_kind,source_key,revision,policy_doc,recorded_by)
            VALUES(v_context,v_kind,v_key,v_revision,v_policy,v_principal);
        INSERT INTO pipeline.source_policy_receipts_v1
            (run_id,instance,dispatch_key,input_sha256,context_key,source_kind,source_key,revision)
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_kind,v_key,v_revision);
    END IF;
    SELECT jsonb_build_object('policy',policy_doc,'recorded_by',recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM recorded_at))::bigint) INTO v_result
        FROM kb.source_policy_revisions_v1
        WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key=v_key AND revision=v_revision
          AND policy_doc=v_policy AND recorded_by=v_principal;
    IF v_result IS NULL THEN RAISE EXCEPTION 'Source policy receipt invalid' USING ERRCODE='AV003'; END IF;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_source_policy_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.read_source_policy_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_kind TEXT;v_key TEXT;v_version TEXT;v_revision BIGINT;v_result JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
    THEN RAISE EXCEPTION 'Source policy read input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_kind:=v_req#>>'{source,kind}';v_key:=v_req#>>'{source,key}';v_version:=v_req#>>'{version,kind}';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_kind,'') NOT IN ('authored','captured')
       OR (v_kind='authored' AND coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR (v_kind='captured' AND (coalesce(v_key,'') NOT LIKE 'https://%' OR octet_length(v_key)>4096))
       OR coalesce(v_version,'') NOT IN ('current','exact')
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Source policy read scope denied' USING ERRCODE='AV001'; END IF;
    IF v_version='exact' THEN
        IF jsonb_typeof(v_req#>'{version,revision}') IS DISTINCT FROM 'number'
           OR coalesce(v_req#>>'{version,revision}','') !~ '^[0-9]+$'
           OR (v_req#>>'{version,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Source policy read revision denied' USING ERRCODE='AV001'; END IF;
        v_revision:=(v_req#>>'{version,revision}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'evidence.source_policy.read',
        'postgres_store','postgres.evidence.source_policy.read','evidence.source_policy_read');
    SELECT jsonb_build_object('policy',policy_doc,'recorded_by',recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM recorded_at))::bigint) INTO v_result
        FROM kb.source_policy_revisions_v1
        WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key=v_key
          AND (v_revision IS NULL OR revision=v_revision)
        ORDER BY revision DESC LIMIT 1;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_source_policy_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
-- Attach only the current scoped policy to each already authorized catalog row.
CREATE FUNCTION pipeline.source_catalog_with_policies_v1(v_context TEXT,v_rows JSONB)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(item.doc||jsonb_build_object('policy',policy.record) ORDER BY item.ordinality),'[]'::jsonb)
    FROM jsonb_array_elements(v_rows) WITH ORDINALITY AS item(doc,ordinality)
    LEFT JOIN LATERAL (
        SELECT jsonb_build_object('policy',p.policy_doc,'recorded_by',p.recorded_by,
            'recorded_at_utc_seconds',floor(extract(epoch FROM p.recorded_at))::bigint) AS record
        FROM kb.source_policy_revisions_v1 p
        WHERE p.context_key=v_context AND p.source_kind=item.doc->>'kind'
          AND p.source_key_hash=public.digest(CASE WHEN item.doc->>'kind'='authored' THEN
              item.doc#>>'{summary,source_key}' ELSE item.doc->>'source_key' END,'sha256')
          AND p.source_key=CASE WHEN item.doc->>'kind'='authored' THEN
              item.doc#>>'{summary,source_key}'
              ELSE item.doc->>'source_key' END
        ORDER BY p.revision DESC LIMIT 1
    ) policy ON true
$$;
REVOKE ALL ON FUNCTION pipeline.source_catalog_with_policies_v1(TEXT,JSONB) FROM PUBLIC;
COMMIT;
