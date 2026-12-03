-- Source policy is confirmed independently of crawler classification.
-- One contextual, revocable confirmation of an exact existing registry row:
-- no second source registry, per-run approval, Verified write or automatic
-- historical backfill. Deploy only with separately provisioned native LOGINs.
BEGIN;
SET LOCAL lock_timeout = '5s';

CREATE TABLE pipeline.truth_source_policy_confirmations_v1 (
    confirmation_id UUID PRIMARY KEY DEFAULT pg_catalog.gen_random_uuid(),
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    source_key TEXT NOT NULL,
    policy_hash TEXT NOT NULL CHECK (policy_hash ~ '^[0-9a-f]{64}$'),
    confirmed_by NAME NOT NULL DEFAULT session_user,
    confirmed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    revoked_at TIMESTAMPTZ,
    CHECK (revoked_at IS NULL OR revoked_at >= confirmed_at)
);
CREATE UNIQUE INDEX truth_source_policy_active_v1
    ON pipeline.truth_source_policy_confirmations_v1(tenant_id,context_key,source_key)
    WHERE revoked_at IS NULL;
CREATE INDEX truth_source_policy_source_v1
    ON pipeline.truth_source_policy_confirmations_v1(source_key)
    WHERE revoked_at IS NULL;
REVOKE ALL ON pipeline.truth_source_policy_confirmations_v1 FROM PUBLIC;
ALTER TABLE pipeline.truth_source_policy_confirmations_v1 ENABLE ROW LEVEL SECURITY;
CREATE POLICY truth_source_policy_tenant_v1
    ON pipeline.truth_source_policy_confirmations_v1
    USING (tenant_id = pipeline.current_session_tenant_v1())
    WITH CHECK (tenant_id = pipeline.current_session_tenant_v1());

-- Check the actual session LOGIN, even inside SECURITY DEFINER and SET ROLE.
-- Direct application table writes, role switching and admin identities are
-- incompatible with the independent observation/curation functions.
CREATE FUNCTION pipeline.assert_truth_source_observer_v1(p_tenant TEXT,p_context TEXT)
RETURNS VOID LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog SET row_security = off AS $$
BEGIN
    IF pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_tenant IS NULL OR p_context IS NULL
       OR NOT EXISTS (
           SELECT 1 FROM pipeline.tenant_context_ownership own
           WHERE own.tenant_id=p_tenant AND own.context_key=p_context)
       OR NOT EXISTS (
           SELECT 1 FROM pg_roles r WHERE r.rolname=session_user
           AND r.rolcanlogin AND NOT (r.rolsuper OR r.rolbypassrls
               OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication))
       OR EXISTS (
           SELECT 1 FROM pg_roles r WHERE r.rolname<>session_user
           AND pg_has_role(session_user,r.oid,'SET'))
       OR EXISTS (
           SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
           WHERE n.nspname NOT IN ('information_schema') AND n.nspname !~ '^pg_'
             AND c.relkind IN ('r','p','v','m','f')
             AND (has_any_column_privilege(session_user,c.oid,'INSERT')
               OR has_any_column_privilege(session_user,c.oid,'UPDATE')
               OR has_table_privilege(session_user,c.oid,'DELETE')
               OR has_table_privilege(session_user,c.oid,'TRUNCATE')
               OR has_table_privilege(session_user,c.oid,'TRIGGER')))
       OR EXISTS (
           SELECT 1 FROM pg_namespace n
           WHERE n.nspname<>'information_schema' AND n.nspname !~ '^pg_'
             AND has_schema_privilege(session_user,n.oid,'CREATE'))
    THEN
        RAISE EXCEPTION 'Truth source observer tenant or LOGIN denied' USING ERRCODE='42501';
    END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.assert_truth_source_observer_v1(TEXT,TEXT) FROM PUBLIC;

-- Fingerprint the current source registry row, excluding bookkeeping only.
CREATE FUNCTION pipeline.truth_source_policy_hash_v1(p_source kb.sources)
RETURNS TEXT LANGUAGE sql STABLE SET search_path = pg_catalog AS $$
    SELECT encode(public.digest((to_jsonb(p_source)-'updated_at')::text,'sha256'),'hex')
$$;
REVOKE ALL ON FUNCTION pipeline.truth_source_policy_hash_v1(kb.sources) FROM PUBLIC;

CREATE FUNCTION pipeline.confirm_truth_source_policy_v1(
    p_tenant TEXT,p_context TEXT,p_source TEXT,p_expected_hash TEXT)
RETURNS UUID LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog SET row_security = off AS $$
DECLARE v_source kb.sources; v_hash TEXT; v_id UUID;
BEGIN
    PERFORM pipeline.assert_truth_source_observer_v1(p_tenant,p_context);
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'Truth source curation requires READ COMMITTED' USING ERRCODE='AV001';
    END IF;
    SELECT s.* INTO v_source FROM kb.sources s WHERE s.source_key=p_source FOR SHARE;
    IF NOT FOUND OR v_source.status<>'active'
       OR btrim(v_source.independence_group_key)=''
       OR v_source.freshness_ttl_days<=0 THEN
        RAISE EXCEPTION 'Truth source policy is incomplete or inactive' USING ERRCODE='AV001';
    END IF;
    v_hash := pipeline.truth_source_policy_hash_v1(v_source);
    IF p_expected_hash IS DISTINCT FROM v_hash THEN
        RAISE EXCEPTION 'Truth source policy changed before confirmation' USING ERRCODE='AV001';
    END IF;
    INSERT INTO pipeline.truth_source_policy_confirmations_v1
        (tenant_id,context_key,source_key,policy_hash)
    VALUES (p_tenant,p_context,p_source,v_hash)
    RETURNING confirmation_id INTO v_id;
    RETURN v_id;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.confirm_truth_source_policy_v1(TEXT,TEXT,TEXT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.revoke_truth_source_policy_v1(
    p_tenant TEXT,p_context TEXT,p_confirmation UUID)
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog SET row_security = off AS $$
BEGIN
    PERFORM pipeline.assert_truth_source_observer_v1(p_tenant,p_context);
    UPDATE pipeline.truth_source_policy_confirmations_v1 c
       SET revoked_at=clock_timestamp()
     WHERE c.confirmation_id=p_confirmation AND c.tenant_id=p_tenant
       AND c.context_key=p_context AND c.revoked_at IS NULL;
    RETURN FOUND;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.revoke_truth_source_policy_v1(TEXT,TEXT,UUID) FROM PUBLIC;

-- Any substantive registry revision revokes the old confirmation atomically.
-- Restoring old values never revives a prior confirmation. The existing
-- Truth context writer fence remains in place and may veto the same update.
CREATE FUNCTION pipeline.invalidate_truth_source_policy_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog SET row_security = off AS $$
BEGIN
    IF TG_OP='UPDATE' AND (to_jsonb(NEW)-'updated_at') IS NOT DISTINCT FROM
                         (to_jsonb(OLD)-'updated_at') THEN
        RETURN NEW;
    END IF;
    UPDATE pipeline.truth_source_policy_confirmations_v1 c
       SET revoked_at=clock_timestamp()
     WHERE c.source_key=OLD.source_key AND c.revoked_at IS NULL;
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.invalidate_truth_source_policy_v1() FROM PUBLIC;
CREATE TRIGGER invalidate_truth_source_policy_v1
    AFTER UPDATE OR DELETE ON kb.sources
    FOR EACH ROW EXECUTE FUNCTION pipeline.invalidate_truth_source_policy_v1();

-- A bounded observation from one consistent statement snapshot. This does
-- not authorize a fact, derive semantic entailment, or mutate any data.
-- No raw page aliases: read the actual section and its actual parent.
CREATE FUNCTION pipeline.observe_truth_source_v1(
    p_tenant TEXT,p_context TEXT,p_section BIGINT)
RETURNS TABLE (
    page_id BIGINT, source_key TEXT, raw_html TEXT, page_hash TEXT,
    section_text TEXT, section_hash TEXT, confirmation_id UUID,
    policy_hash TEXT, authority_class TEXT, trust_level INTEGER,
    independence_group_key TEXT, freshness TEXT,
    section_order INTEGER, heading_path TEXT, heading_level SMALLINT, section_type TEXT
) LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path = pg_catalog SET row_security = off AS $$
BEGIN
    PERFORM pipeline.assert_truth_source_observer_v1(p_tenant,p_context);
    IF has_function_privilege(session_user,
          'pipeline.confirm_truth_source_policy_v1(text,text,text,text)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.revoke_truth_source_policy_v1(text,text,uuid)','EXECUTE') THEN
        RAISE EXCEPTION 'Truth source reader cannot curate authority' USING ERRCODE='42501';
    END IF;
    RETURN QUERY
        SELECT p.id,p.url,p.raw_html,p.content_hash,s.content_md,s.content_hash,
               c.confirmation_id,c.policy_hash,k.authority_class,k.trust_level,
               k.independence_group_key,
               CASE WHEN p.snapshot_at IS NULL OR p.snapshot_at>statement_timestamp()
                     OR k.freshness_ttl_days IS NULL OR k.freshness_ttl_days<=0
                    THEN 'unknown'
                    WHEN p.snapshot_at + make_interval(days=>k.freshness_ttl_days)
                         <=statement_timestamp() THEN 'stale'
                    ELSE 'fresh' END,
               s.section_order,s.heading_path,s.heading_level,s.section_type
        FROM raw.sections s JOIN raw.pages p ON p.id=s.page_id
        LEFT JOIN kb.sources k ON k.source_key=p.url AND k.status='active'
        LEFT JOIN pipeline.truth_source_policy_confirmations_v1 c
          ON c.source_key=k.source_key AND c.context_key=p_context
         AND c.tenant_id=p_tenant AND c.revoked_at IS NULL
         AND c.policy_hash=pipeline.truth_source_policy_hash_v1(k)
        WHERE s.id=p_section AND s.tenant_id=p_tenant AND p.tenant_id=p_tenant
          AND p.raw_html IS NOT NULL AND p.content_hash IS NOT NULL
          AND s.content_hash IS NOT NULL
          AND s.section_order>=0 AND s.heading_level BETWEEN 0 AND 4
          AND s.heading_path IS NOT NULL AND s.section_type IS NOT NULL
          AND p.raw_html_bytes=octet_length(p.raw_html)
          AND lower(btrim(split_part(p.content_type,';',1))) IN ('text/html','html')
          AND p.status_code BETWEEN 200 AND 299
          -- A requested URL does not confer authority on redirected content.
          -- Redirected snapshots need explicit final-origin provenance later.
          AND p.final_url=p.url
          AND octet_length(p.raw_html)<=2097152 AND octet_length(s.content_md)<=2097152;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.observe_truth_source_v1(TEXT,TEXT,BIGINT) FROM PUBLIC;
COMMENT ON TABLE pipeline.truth_source_policy_confirmations_v1 IS
    'Contextual independent curator confirmation of existing kb.sources policy; no fact verification or per-run approval';
COMMIT;
