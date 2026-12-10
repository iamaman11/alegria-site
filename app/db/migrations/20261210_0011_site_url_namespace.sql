-- Reserve a site's public paths across its topic/market/locale scopes.
-- The existing atomic admission transaction is the sole native write gate.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.prepare_site_plan_commit_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_parent BYTEA,p_changes BYTEA,p_scope TEXT)
RETURNS TABLE(receipt_id UUID,changes_sha256 TEXT,page_count INTEGER,
    link_count INTEGER,retired_page_count INTEGER,diagnostic_conflict_keys TEXT[])
LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE b RECORD;g RECORD;r RECORD;
    v_changes JSONB;v_scope JSONB;v_context TEXT;v_hash TEXT;v_parent_sha TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_changes IS NULL OR octet_length(p_changes) NOT BETWEEN 1 AND 524288
       OR coalesce(p_scope,'') COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['context_key','subject_kind','site_key','topic_key']) c
          WHERE has_column_privilege(session_user,'site.site_scopes',c,'INSERT')
             OR has_column_privilege(session_user,'site.site_scopes',c,'UPDATE'))
       OR has_column_privilege(session_user,'site.site_scopes','scope_signature','UPDATE')
    THEN RAISE EXCEPTION 'site plan owner identity denied' USING ERRCODE='AV001'; END IF;
    v_changes:=convert_from(p_changes,'UTF8')::jsonb;
    v_scope:=v_changes#>'{source,current,scope}';
    IF jsonb_typeof(v_scope) IS DISTINCT FROM 'object'
       OR (v_scope->>'scope_signature' IS NOT NULL AND v_scope->>'scope_signature'<>p_scope)
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_changes#>'{tree,page_nodes}') n
            WHERE n->>'scope_signature' IS DISTINCT FROM p_scope)
    THEN RAISE EXCEPTION 'site plan scope bytes denied' USING ERRCODE='AV001'; END IF;
    IF v_scope ? 'site_key' THEN
        v_context:='topic|'||(v_scope->>'site_key')||'|'||(v_scope->>'topic_key');
        IF coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
           OR v_scope ?| ARRAY['country_code','visa_type','applicant_profile']
           OR coalesce(lower(btrim(v_scope->>'market')),'') COLLATE "C" !~ '^[a-z0-9_-]{1,64}$'
           OR coalesce(lower(btrim(v_scope->>'locale')),'') COLLATE "C" !~ '^[a-z0-9_-]{1,64}$'
        THEN RAISE EXCEPTION 'site plan topic selector denied' USING ERRCODE='AV001'; END IF;
    ELSE
        SELECT s.context_key INTO v_context FROM site.site_scopes s
            WHERE s.scope_signature=p_scope AND s.subject_kind='visa';
        IF v_context IS NULL THEN RAISE EXCEPTION 'site plan scope unavailable' USING ERRCODE='AV001'; END IF;
    END IF;
    v_hash:=encode(public.digest(p_changes,'sha256'),'hex');
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    IF NOT FOUND OR b.tenant_id IS DISTINCT FROM p_tenant
       OR b.policy_revision IS NULL OR b.policy_start_sha256 IS DISTINCT FROM v_parent_sha
       OR b.issued_by=session_user
       OR NOT pipeline.site_architect_policy_context_matches_v1(b.context_key,v_context,p_tenant)
    THEN RAISE EXCEPTION 'site plan installed Start denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO r FROM pipeline.site_plan_commit_receipts_v1 rr
        WHERE rr.run_id=p_run AND rr.instance_id=p_instance;
    IF r.receipt_id IS NOT NULL THEN
        SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2 h
            WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=p_run;
        IF NOT FOUND OR r.recorded_by<>session_user OR r.tenant_id<>p_tenant
           OR r.context_key<>v_context OR r.parent_run<>p_parent_run
           OR r.scope_signature<>p_scope OR r.changes_sha256<>v_hash OR r.page_count IS NULL
           OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,b.context_key,
                b.parent_workflow_id,p_parent_run,b.plan_hash,v_parent_sha,FALSE)
        THEN RAISE EXCEPTION 'site plan receipt replay mismatch' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT r.receipt_id,r.changes_sha256,r.page_count,r.link_count,
            r.retired_page_count,r.diagnostic_conflict_keys;
        RETURN;
    END IF;

    -- The shared technical gate proves the exact External or Produced input,
    -- immutable Start and installed effect rights. No per-plan approval.
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_changes,p_instance,v_context,
        'planning.site_plan.commit','postgres_store','postgres.site_plan.commit','planning.site_changes');
    LOCK TABLE site.site_scopes,site.page_blueprints,site.keyword_clusters,
        site.page_nodes,site.cms_pages,site.link_recommendations,
        site.cannibalization_conflicts IN SHARE ROW EXCLUSIVE MODE;

    -- First real plan: establish its exact registered topic and locale in
    -- this transaction. A stale snapshot or failed write rolls this back.
    IF v_scope ? 'site_key' AND NOT EXISTS(
        SELECT 1 FROM site.site_scopes s WHERE s.scope_signature=p_scope) THEN
        IF jsonb_array_length(v_changes#>'{tree,page_nodes}') IS NULL
           OR jsonb_array_length(v_changes#>'{tree,page_nodes}')=0
           OR NOT EXISTS(SELECT 1 FROM site.site_topic_revisions_v1 t
                JOIN LATERAL (SELECT s.project FROM site.site_project_revisions_v1 s
                    WHERE s.site_context=t.site_context ORDER BY s.revision DESC LIMIT 1) p ON TRUE
                WHERE t.topic_context=v_context AND p.project->'locales' ? lower(btrim(v_scope->>'locale')))
           OR EXISTS(SELECT 1 FROM site.site_scopes s WHERE s.subject_kind='topic'
                AND s.site_key=v_scope->>'site_key' AND s.topic_key=v_scope->>'topic_key'
                AND s.market=lower(btrim(v_scope->>'market')) AND s.locale=lower(btrim(v_scope->>'locale')))
        THEN RAISE EXCEPTION 'first site plan identity or locale denied' USING ERRCODE='AV001'; END IF;
        INSERT INTO site.site_scopes(scope_signature,market,locale,subject_kind,site_key,topic_key,context_key)
        VALUES(p_scope,lower(btrim(v_scope->>'market')),lower(btrim(v_scope->>'locale')),
            'topic',v_scope->>'site_key',v_scope->>'topic_key',v_context);
    END IF;
    IF NOT EXISTS(
        SELECT 1 FROM site.site_scopes s
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
        LEFT JOIN kb.visa_contexts c ON c.context_key=s.visa_context_key
        WHERE s.scope_signature=p_scope AND s.context_key=v_context
          AND o.tenant_id=p_tenant AND s.status='active'
          AND (
            (s.subject_kind='visa' AND c.status='active'
             AND NOT (v_scope ? 'site_key' OR v_scope ? 'topic_key')
             AND s.market=v_scope->>'market' AND s.locale=v_scope->>'locale'
             AND s.country_code=v_scope->>'country_code' AND s.visa_type=v_scope->>'visa_type'
             AND s.applicant_profile=v_scope->>'applicant_profile'
             AND c.country_code=s.country_code AND c.visa_family=s.visa_type)
            OR
            (s.subject_kind='topic'
             AND NOT (v_scope ?| ARRAY['country_code','visa_type','applicant_profile'])
             AND s.market=lower(btrim(v_scope->>'market'))
             AND s.locale=lower(btrim(v_scope->>'locale'))
             AND s.site_key=v_scope->>'site_key' AND s.topic_key=v_scope->>'topic_key'
             AND s.context_key='topic|'||s.site_key||'|'||s.topic_key)
          )
    ) THEN RAISE EXCEPTION 'site plan context/scope ownership denied' USING ERRCODE='AV001'; END IF;
    -- One site is one public URL namespace. A locale or market is a
    -- content selector, not another host. The canonical table locks above
    -- serialize this check with all native planning writes. Historical
    -- deprecated paths remain reserved until an explicit route lifecycle
    -- operation can release them.
    IF v_scope ? 'site_key' AND EXISTS(
        SELECT 1
        FROM jsonb_array_elements(v_changes#>'{tree,page_nodes}') n
        JOIN site.page_nodes p
          ON rtrim(p.canonical_url_path,'/')=rtrim(n->>'canonical_url_path','/')
        JOIN site.site_scopes s ON s.scope_signature=p.scope_signature
        WHERE s.subject_kind='topic' AND s.site_key=v_scope->>'site_key'
          AND s.scope_signature<>p_scope
    ) THEN RAISE EXCEPTION 'site plan URL already assigned in this site' USING ERRCODE='AV006'; END IF;
    RETURN QUERY INSERT INTO pipeline.site_plan_commit_receipts_v1 AS staged(
        run_id,instance_id,tenant_id,context_key,parent_run,scope_signature,changes_sha256)
    VALUES(p_run,p_instance,p_tenant,v_context,p_parent_run,p_scope,v_hash)
    RETURNING staged.receipt_id,staged.changes_sha256,staged.page_count,staged.link_count,
        staged.retired_page_count,staged.diagnostic_conflict_keys;
END;
$$;

COMMIT;
