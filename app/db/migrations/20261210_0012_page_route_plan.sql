-- Versioned desired routes, separate from actual publication. Use the same
-- canonical PostgreSQL owner and the existing installed-policy/History gate.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE site.page_route_revisions_v1 (
    page_key TEXT NOT NULL REFERENCES site.page_nodes(page_node_key),
    site_context TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    revision BIGINT NOT NULL CHECK(revision>0),
    public_path TEXT NOT NULL,
    content_revision TEXT NOT NULL REFERENCES site.cms_page_revisions(revision_id),
    action JSONB NOT NULL CHECK(jsonb_typeof(action)='object' AND action->>'kind' IN ('keep','move','retire')),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL,
    dispatch_key TEXT NOT NULL CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(page_key,revision),
    UNIQUE(run_id,instance)
);
CREATE INDEX page_route_site_revision_v1 ON site.page_route_revisions_v1(site_context,page_key,revision DESC);
ALTER TABLE site.page_route_revisions_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON site.page_route_revisions_v1 FROM PUBLIC;
CREATE TRIGGER page_route_revision_immutable_v1
    BEFORE UPDATE OR DELETE OR TRUNCATE ON site.page_route_revisions_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.deny_tenant_ownership_mutation_v1();

-- Only actual published content in a registered owned site is eligible.
-- Private helper; executed under the checked reader/writer definer.
CREATE FUNCTION pipeline.page_route_public_state_v1(p_site TEXT,p_page TEXT,p_tenant TEXT)
RETURNS TABLE(public_path TEXT,content_revision TEXT)
LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT c.canonical_url_path,c.current_revision_id
    FROM site.page_nodes p
    JOIN site.site_scopes s ON s.scope_signature=p.scope_signature
    JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key AND o.tenant_id=p_tenant
    JOIN site.cms_pages c ON c.page_node_key=p.page_node_key AND c.scope_signature=s.scope_signature
    JOIN site.cms_page_revisions r ON r.revision_id=c.current_revision_id AND r.page_node_key=p.page_node_key
    WHERE p.page_node_key=p_page AND s.subject_kind='topic' AND 'site|'||s.site_key=p_site
      AND s.status='active' AND p.lifecycle_state='published'
      AND c.current_status='published' AND c.published_at IS NOT NULL AND r.revision_status='published'
      AND c.canonical_url_path=p.canonical_url_path
      AND EXISTS(SELECT 1 FROM site.site_topic_revisions_v1 t
          WHERE t.site_context=p_site AND t.topic_context=s.context_key)
      AND EXISTS(SELECT 1 FROM site.site_project_revisions_v1 pr
          JOIN pipeline.tenant_context_ownership own ON own.context_key=pr.site_context
          WHERE pr.site_context=p_site AND own.tenant_id=p_tenant)
$$;
REVOKE ALL ON FUNCTION pipeline.page_route_public_state_v1(text,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.commit_page_route_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_action JSONB;v_to TEXT;
    v_expected BIGINT;v_current BIGINT;v_path TEXT;v_content TEXT;v_hash TEXT;
    v_old site.page_route_revisions_v1%ROWTYPE;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'page route identity denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    v_action:=v_input->'action';v_to:=v_action->>'to_path';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
       OR btrim(v_key)<>v_key OR v_key ~ '[[:cntrl:]]'
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(v_input->'expected_route_revision') IS DISTINCT FROM 'number'
       OR coalesce(v_input->>'expected_route_revision','') !~ '^[0-9]{1,19}$'
       OR (v_input->>'expected_route_revision')::numeric>=9223372036854775807
       OR coalesce(octet_length(v_input->>'expected_public_path'),0) NOT BETWEEN 1 AND 512
       OR coalesce(octet_length(v_input->>'expected_content_revision'),0) NOT BETWEEN 1 AND 128
       OR NOT coalesce((v_action=jsonb_build_object('kind','keep')
            OR v_action=jsonb_build_object('kind','retire')
            OR (v_action=jsonb_build_object('kind','move','to_path',v_to)
                AND jsonb_typeof(v_action->'to_path')='string'
                AND octet_length(v_to) BETWEEN 1 AND 512
                -- Same authored-path rules as planning_contracts::authored_url_slug.
                -- Explicit Unicode whitespace/control ranges are locale-independent.
                AND left(v_to,1)='/'
                AND strpos(v_to,'//')=0
                AND strpos(v_to,'?')=0 AND strpos(v_to,'#')=0
                AND strpos(v_to,'%')=0 AND strpos(v_to,chr(92))=0
                AND v_to COLLATE "C" !~ U&'[\0001-\001F\007F-\009F\0020\00A0\1680\2000-\200A\2028\2029\202F\205F\3000]'
                AND v_to COLLATE "C" !~ '(^|/)[.]{1,2}(/|$)'
                AND (v_to='/' OR (
                    octet_length(regexp_replace(rtrim(v_to,'/'),'^.*/','')) BETWEEN 1 AND 128
                    AND replace(regexp_replace(regexp_replace(rtrim(v_to,'/'),'^.*/',''),'^sha256:',''),'-','')
                        COLLATE "C" !~ '^[0-9a-fA-F]{32,}
                AND rtrim(v_to,'/')<>rtrim(v_input->>'expected_public_path','/'))),FALSE)
    THEN RAISE EXCEPTION 'page route input denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'planning.page_route.commit','postgres_store','postgres.page_route.commit','planning.page_route.commit_request');
    v_expected:=(v_input->>'expected_route_revision')::bigint;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');

    -- Same lock order as canonical planning. No independent reservation
    -- database, no changes to current content or actual public routing.
    LOCK TABLE site.site_scopes,site.page_nodes,site.cms_pages,site.page_route_revisions_v1
        IN SHARE ROW EXCLUSIVE MODE;
    SELECT * INTO v_old FROM site.page_route_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.site_context<>v_site OR v_old.page_key<>v_key
           OR v_old.input_sha256<>v_hash OR v_old.dispatch_key<>p_dispatch
        THEN RAISE EXCEPTION 'page route receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN jsonb_build_object('page',v_page,'dispatch_key',p_dispatch,
            'plan',jsonb_build_object('revision',v_old.revision,'public_path',v_old.public_path,
                'content_revision',v_old.content_revision,'action',v_old.action));
    END IF;
    SELECT public_path,content_revision INTO v_path,v_content
        FROM pipeline.page_route_public_state_v1(v_site,v_key,v_tenant);
    IF NOT FOUND THEN RAISE EXCEPTION 'published page route unavailable' USING ERRCODE='AV001'; END IF;
    SELECT coalesce(max(revision),0) INTO v_current FROM site.page_route_revisions_v1 WHERE page_key=v_key;
    IF v_current<>v_expected OR v_path IS DISTINCT FROM v_input->>'expected_public_path'
       OR v_content IS DISTINCT FROM v_input->>'expected_content_revision'
    THEN RAISE EXCEPTION 'page route base revision changed' USING ERRCODE='AV005'; END IF;

    -- Redirect to the same stable page's reserved new path, never to an
    -- alias or another page. Distinct destinations cannot form a cycle.
    IF v_action->>'kind'='move' AND (
        EXISTS(SELECT 1 FROM site.page_nodes p JOIN site.site_scopes s USING(scope_signature)
            WHERE s.subject_kind='topic' AND 'site|'||s.site_key=v_site
              AND lower(rtrim(p.canonical_url_path,'/'))=lower(rtrim(v_to,'/')))
        OR EXISTS(SELECT 1 FROM site.page_route_revisions_v1 m
            WHERE m.site_context=v_site AND m.page_key<>v_key AND m.action->>'kind'='move'
              AND lower(rtrim(m.action->>'to_path','/'))=lower(rtrim(v_to,'/'))
              AND NOT EXISTS(SELECT 1 FROM site.page_route_revisions_v1 later
                  WHERE later.page_key=m.page_key AND later.revision>m.revision))
        OR EXISTS(SELECT 1 FROM site.page_route_revisions_v1 m
            WHERE m.site_context=v_site
              AND lower(rtrim(m.public_path,'/'))=lower(rtrim(v_to,'/')))
    ) THEN RAISE EXCEPTION 'page route destination already reserved' USING ERRCODE='AV005'; END IF;
    INSERT INTO site.page_route_revisions_v1(
        page_key,site_context,revision,public_path,content_revision,action,run_id,instance,dispatch_key,input_sha256)
    VALUES(v_key,v_site,v_expected+1,v_path,v_content,v_action,p_run,p_instance,p_dispatch,v_hash);
    RETURN jsonb_build_object('page',v_page,'dispatch_key',p_dispatch,
        'plan',jsonb_build_object('revision',v_expected+1,'public_path',v_path,
            'content_revision',v_content,'action',v_action));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_page_route_v1(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.read_page_route_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_page JSONB;v_site TEXT;v_key TEXT;v_result JSONB;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'page route identity denied' USING ERRCODE='AV001'; END IF;
    v_page:=convert_from(p_input,'UTF8')::jsonb;
    v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
    THEN RAISE EXCEPTION 'page route selector denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'planning.page_route.read','postgres_store','postgres.page_route.read','planning.page_route.selector');
    SELECT jsonb_build_object('page',v_page,'public_path',p.public_path,'content_revision',p.content_revision,
        'plan',CASE WHEN m.revision IS NULL THEN NULL ELSE jsonb_build_object(
            'revision',m.revision,'public_path',m.public_path,
            'content_revision',m.content_revision,'action',m.action) END)
    INTO v_result
    FROM pipeline.page_route_public_state_v1(v_site,v_key,v_tenant) p
    LEFT JOIN LATERAL (SELECT r.* FROM site.page_route_revisions_v1 r
        WHERE r.site_context=v_site AND r.page_key=v_key ORDER BY revision DESC LIMIT 1) m ON TRUE;
    IF v_result IS NULL THEN RAISE EXCEPTION 'published page route unavailable' USING ERRCODE='AV001'; END IF;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_page_route_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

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
    -- Unapplied route destinations are reserved by the same site
    -- namespace. Latest Keep/Retire releases a pending destination.
    IF v_scope ? 'site_key' AND EXISTS(
        SELECT 1 FROM jsonb_array_elements(v_changes#>'{tree,page_nodes}') n
        JOIN site.page_route_revisions_v1 m
          ON lower(rtrim(m.action->>'to_path','/'))=lower(rtrim(n->>'canonical_url_path','/'))
        WHERE m.site_context='site|'||(v_scope->>'site_key')
          AND m.action->>'kind'='move'
          AND NOT EXISTS(SELECT 1 FROM site.page_route_revisions_v1 later
              WHERE later.page_key=m.page_key AND later.revision>m.revision)
    ) THEN RAISE EXCEPTION 'site plan URL reserved by pending route' USING ERRCODE='AV006'; END IF;
    RETURN QUERY INSERT INTO pipeline.site_plan_commit_receipts_v1 AS staged(
        run_id,instance_id,tenant_id,context_key,parent_run,scope_signature,changes_sha256)
    VALUES(p_run,p_instance,p_tenant,v_context,p_parent_run,p_scope,v_hash)
    RETURNING staged.receipt_id,staged.changes_sha256,staged.page_count,staged.link_count,
        staged.retired_page_count,staged.diagnostic_conflict_keys;
END;
$$;

COMMIT;

                ))
                AND rtrim(v_to,'/')<>rtrim(v_input->>'expected_public_path','/'))),FALSE)
    THEN RAISE EXCEPTION 'page route input denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'planning.page_route.commit','postgres_store','postgres.page_route.commit','planning.page_route.commit_request');
    v_expected:=(v_input->>'expected_route_revision')::bigint;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');

    -- Same lock order as canonical planning. No independent reservation
    -- database, no changes to current content or actual public routing.
    LOCK TABLE site.site_scopes,site.page_nodes,site.cms_pages,site.page_route_revisions_v1
        IN SHARE ROW EXCLUSIVE MODE;
    SELECT * INTO v_old FROM site.page_route_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.site_context<>v_site OR v_old.page_key<>v_key
           OR v_old.input_sha256<>v_hash OR v_old.dispatch_key<>p_dispatch
        THEN RAISE EXCEPTION 'page route receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN jsonb_build_object('page',v_page,'dispatch_key',p_dispatch,
            'plan',jsonb_build_object('revision',v_old.revision,'public_path',v_old.public_path,
                'content_revision',v_old.content_revision,'action',v_old.action));
    END IF;
    SELECT public_path,content_revision INTO v_path,v_content
        FROM pipeline.page_route_public_state_v1(v_site,v_key,v_tenant);
    IF NOT FOUND THEN RAISE EXCEPTION 'published page route unavailable' USING ERRCODE='AV001'; END IF;
    SELECT coalesce(max(revision),0) INTO v_current FROM site.page_route_revisions_v1 WHERE page_key=v_key;
    IF v_current<>v_expected OR v_path IS DISTINCT FROM v_input->>'expected_public_path'
       OR v_content IS DISTINCT FROM v_input->>'expected_content_revision'
    THEN RAISE EXCEPTION 'page route base revision changed' USING ERRCODE='AV005'; END IF;

    -- Redirect to the same stable page's reserved new path, never to an
    -- alias or another page. Distinct destinations cannot form a cycle.
    IF v_action->>'kind'='move' AND (
        EXISTS(SELECT 1 FROM site.page_nodes p JOIN site.site_scopes s USING(scope_signature)
            WHERE s.subject_kind='topic' AND 'site|'||s.site_key=v_site
              AND lower(rtrim(p.canonical_url_path,'/'))=lower(rtrim(v_to,'/')))
        OR EXISTS(SELECT 1 FROM site.page_route_revisions_v1 m
            WHERE m.site_context=v_site AND m.page_key<>v_key AND m.action->>'kind'='move'
              AND lower(rtrim(m.action->>'to_path','/'))=lower(rtrim(v_to,'/'))
              AND NOT EXISTS(SELECT 1 FROM site.page_route_revisions_v1 later
                  WHERE later.page_key=m.page_key AND later.revision>m.revision))
        OR EXISTS(SELECT 1 FROM site.page_route_revisions_v1 m
            WHERE m.site_context=v_site
              AND lower(rtrim(m.public_path,'/'))=lower(rtrim(v_to,'/')))
    ) THEN RAISE EXCEPTION 'page route destination already reserved' USING ERRCODE='AV005'; END IF;
    INSERT INTO site.page_route_revisions_v1(
        page_key,site_context,revision,public_path,content_revision,action,run_id,instance,dispatch_key,input_sha256)
    VALUES(v_key,v_site,v_expected+1,v_path,v_content,v_action,p_run,p_instance,p_dispatch,v_hash);
    RETURN jsonb_build_object('page',v_page,'dispatch_key',p_dispatch,
        'plan',jsonb_build_object('revision',v_expected+1,'public_path',v_path,
            'content_revision',v_content,'action',v_action));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_page_route_v1(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.read_page_route_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_page JSONB;v_site TEXT;v_key TEXT;v_result JSONB;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'page route identity denied' USING ERRCODE='AV001'; END IF;
    v_page:=convert_from(p_input,'UTF8')::jsonb;
    v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
    THEN RAISE EXCEPTION 'page route selector denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'planning.page_route.read','postgres_store','postgres.page_route.read','planning.page_route.selector');
    SELECT jsonb_build_object('page',v_page,'public_path',p.public_path,'content_revision',p.content_revision,
        'plan',CASE WHEN m.revision IS NULL THEN NULL ELSE jsonb_build_object(
            'revision',m.revision,'public_path',m.public_path,
            'content_revision',m.content_revision,'action',m.action) END)
    INTO v_result
    FROM pipeline.page_route_public_state_v1(v_site,v_key,v_tenant) p
    LEFT JOIN LATERAL (SELECT r.* FROM site.page_route_revisions_v1 r
        WHERE r.site_context=v_site AND r.page_key=v_key ORDER BY revision DESC LIMIT 1) m ON TRUE;
    IF v_result IS NULL THEN RAISE EXCEPTION 'published page route unavailable' USING ERRCODE='AV001'; END IF;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_page_route_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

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
    -- Unapplied route destinations are reserved by the same site
    -- namespace. Latest Keep/Retire releases a pending destination.
    IF v_scope ? 'site_key' AND EXISTS(
        SELECT 1 FROM jsonb_array_elements(v_changes#>'{tree,page_nodes}') n
        JOIN site.page_route_revisions_v1 m
          ON lower(rtrim(m.action->>'to_path','/'))=lower(rtrim(n->>'canonical_url_path','/'))
        WHERE m.site_context='site|'||(v_scope->>'site_key')
          AND m.action->>'kind'='move'
          AND NOT EXISTS(SELECT 1 FROM site.page_route_revisions_v1 later
              WHERE later.page_key=m.page_key AND later.revision>m.revision)
    ) THEN RAISE EXCEPTION 'site plan URL reserved by pending route' USING ERRCODE='AV006'; END IF;
    RETURN QUERY INSERT INTO pipeline.site_plan_commit_receipts_v1 AS staged(
        run_id,instance_id,tenant_id,context_key,parent_run,scope_signature,changes_sha256)
    VALUES(p_run,p_instance,p_tenant,v_context,p_parent_run,p_scope,v_hash)
    RETURNING staged.receipt_id,staged.changes_sha256,staged.page_count,staged.link_count,
        staged.retired_page_count,staged.diagnostic_conflict_keys;
END;
$$;

COMMIT;
