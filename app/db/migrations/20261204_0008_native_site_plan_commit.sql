-- Independent PostgreSQL site-plan commit capability. No provider effects,
-- automatic publication, or new governance/tenant identity model.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.site_plan_commit_receipts_v1 (
    receipt_id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance_id TEXT NOT NULL CHECK(octet_length(instance_id) BETWEEN 1 AND 128),
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL,
    parent_run TEXT NOT NULL REFERENCES pipeline.operation_dag_run_governance_v2(parent_workflow_run_id),
    scope_signature TEXT NOT NULL REFERENCES site.site_scopes(scope_signature),
    changes_sha256 TEXT NOT NULL CHECK(changes_sha256 ~ '^[0-9a-f]{64}$'),
    staged_xid XID8 NOT NULL DEFAULT pg_current_xact_id(),
    page_count INTEGER CHECK(page_count>=0),
    link_count INTEGER CHECK(link_count>=0),
    retired_page_count INTEGER CHECK(retired_page_count>=0),
    diagnostic_conflict_keys TEXT[],
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE(run_id,instance_id),
    CHECK ((page_count IS NULL AND link_count IS NULL AND retired_page_count IS NULL
            AND diagnostic_conflict_keys IS NULL)
        OR (page_count IS NOT NULL AND link_count IS NOT NULL
            AND retired_page_count IS NOT NULL AND diagnostic_conflict_keys IS NOT NULL
            AND array_position(diagnostic_conflict_keys,NULL) IS NULL))
);
ALTER TABLE pipeline.site_plan_commit_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.site_plan_commit_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_site_plan_commit_receipt_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='INSERT' AND current_user<>session_user THEN RETURN NEW; END IF;
    IF TG_OP='UPDATE' AND current_user<>session_user
       AND OLD.page_count IS NULL AND NEW.page_count IS NOT NULL
       AND OLD.staged_xid=pg_current_xact_id()
       AND (to_jsonb(OLD)-ARRAY['page_count','link_count','retired_page_count','diagnostic_conflict_keys'])
           IS NOT DISTINCT FROM
           (to_jsonb(NEW)-ARRAY['page_count','link_count','retired_page_count','diagnostic_conflict_keys'])
    THEN RETURN NEW; END IF;
    RAISE EXCEPTION 'site plan receipt is immutable or direct write denied' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_site_plan_commit_receipt_v1() FROM PUBLIC;
CREATE TRIGGER site_plan_receipt_immutable BEFORE INSERT OR UPDATE OR DELETE
    ON pipeline.site_plan_commit_receipts_v1 FOR EACH ROW
    EXECUTE FUNCTION pipeline.guard_site_plan_commit_receipt_v1();
CREATE TRIGGER site_plan_receipt_no_truncate BEFORE TRUNCATE
    ON pipeline.site_plan_commit_receipts_v1 FOR EACH STATEMENT
    EXECUTE FUNCTION pipeline.guard_site_plan_commit_receipt_v1();

CREATE FUNCTION pipeline.assert_site_plan_commit_complete_v1()
RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    IF NOT EXISTS(SELECT 1 FROM pipeline.site_plan_commit_receipts_v1 r
                  WHERE r.receipt_id=NEW.receipt_id AND r.page_count IS NOT NULL)
    THEN RAISE EXCEPTION 'site plan receipt incomplete' USING ERRCODE='AV001'; END IF;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.assert_site_plan_commit_complete_v1() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER site_plan_receipt_complete
    AFTER INSERT OR UPDATE ON pipeline.site_plan_commit_receipts_v1
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
    EXECUTE FUNCTION pipeline.assert_site_plan_commit_complete_v1();

-- A new plan is compared and written under the same short SQL transaction.
-- Existing legacy writers do not share a single per-scope write fence yet.
-- Lock canonical relations before snapshot comparison to also exclude phantom
-- inserts and shared blueprint changes by those writers. No external IO in tx.
-- The native Temporal adapter must additionally attest reciprocal History
-- before opening this capability. No grants or automatic installation here.
CREATE FUNCTION pipeline.prepare_site_plan_commit_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_parent_run TEXT,
    p_parent BYTEA,p_changes BYTEA,p_scope TEXT)
RETURNS TABLE(receipt_id UUID,changes_sha256 TEXT,page_count INTEGER,
    link_count INTEGER,retired_page_count INTEGER,diagnostic_conflict_keys TEXT[],
    expected_source_hash TEXT,expected_command_hash TEXT)
LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE g RECORD;b RECORD;r RECORD;q RECORD;a RECORD;
    v_request UUID;
    v_parent JSONB;v_node JSONB;v_artifact TEXT;v_scope JSONB;v_hash TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent_run IS NULL OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_changes IS NULL OR octet_length(p_changes) NOT BETWEEN 1 AND 524288
       OR p_scope IS NULL OR btrim(p_scope)=''
       OR has_column_privilege(session_user,'site.site_scopes','context_key','UPDATE')
       OR has_column_privilege(session_user,'site.site_scopes','context_key','INSERT')
       OR EXISTS (
           SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE (n.nspname,t.relname) IN (
               ('pipeline','site_plan_commit_receipts_v1'),
               ('pipeline','operation_dag_business_runs_v1'),
               ('pipeline','operation_dag_run_governance_v2'),
               ('pipeline','tenant_context_ownership'),
               ('pipeline','tenant_role_ownership'),
               ('pipeline','operation_dag_one_step_request_grants_v1'),
               ('pipeline','operation_dag_one_step_request_approvals_v1'),
               ('pipeline','operation_dag_one_step_principal_policies_v1'),
               ('pipeline','operation_dag_one_step_start_principals_v1'))
             AND (has_any_column_privilege(session_user,t.oid,'INSERT')
               OR has_any_column_privilege(session_user,t.oid,'UPDATE')
               OR has_table_privilege(session_user,t.oid,'DELETE')
               OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
    THEN RAISE EXCEPTION 'site plan owner identity denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_scope:=convert_from(p_changes,'UTF8')::jsonb #> '{source,current,scope}';
    v_hash:=encode(public.digest(p_changes,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT gr.request_id INTO v_request FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.run_id=p_run AND gr.tenant_id=p_tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'site plan grant pending' USING ERRCODE='P0002'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||v_request::text,0));
    SELECT * INTO q FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.request_id=v_request FOR SHARE;
    IF q.state IN ('reserved','start_outcome_unknown') AND q.revoked_at IS NULL
       AND q.expires_at>clock_timestamp()
    THEN RAISE EXCEPTION 'site plan Start confirmation pending' USING ERRCODE='P0002'; END IF;
    IF q.state IS DISTINCT FROM 'start_confirmed'
       OR q.operation_id IS DISTINCT FROM 'planning.site_plan.commit' OR q.operation_revision<>1
       OR q.issued_by=session_user OR q.reserved_by=session_user
       OR (q.limits->>'max_effect_dispatches')::numeric<>1
       OR (q.limits->>'max_provider_requests')::numeric<>0
       OR (q.limits->>'max_charge_minor_units')::numeric<>0
       OR octet_length(p_changes)>(q.limits->>'max_admitted_source_bytes')::numeric
    THEN RAISE EXCEPTION 'site plan Start grant denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.operation_dag_one_step_request_approvals_v1 ap
        WHERE ap.authorization_event_id=q.authorization_event_id FOR SHARE;
    IF NOT FOUND OR a.approved_by IN (session_user,q.issued_by,q.reserved_by)
       OR a.request_id IS DISTINCT FROM q.request_id OR a.run_id IS DISTINCT FROM q.run_id
       OR a.tenant_id IS DISTINCT FROM q.tenant_id OR a.context_key IS DISTINCT FROM q.context_key
       OR a.principal_id IS DISTINCT FROM q.principal_id OR a.policy_id IS DISTINCT FROM q.policy_id
       OR a.operation_id IS DISTINCT FROM q.operation_id OR a.operation_revision IS DISTINCT FROM q.operation_revision
       OR a.parent_workflow_id IS DISTINCT FROM q.parent_workflow_id
       OR a.plan_hash IS DISTINCT FROM q.plan_hash OR a.expected_start IS DISTINCT FROM q.expected_start
       OR a.limits IS DISTINCT FROM q.limits
    THEN RAISE EXCEPTION 'site plan approval denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO g FROM pipeline.operation_dag_run_governance_v2 h
        WHERE h.parent_workflow_run_id=p_parent_run AND h.canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'site plan governance pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 br WHERE br.run_id=p_run;
    SELECT * INTO r FROM pipeline.site_plan_commit_receipts_v1 rr
        WHERE rr.run_id=p_run AND rr.instance_id=p_instance;
    IF g.issued_by=session_user OR b.issued_by=session_user OR g.issued_by=b.issued_by
       OR q.context_key IS DISTINCT FROM g.context_key
       OR q.plan_hash IS DISTINCT FROM g.plan_hash
       OR q.parent_workflow_id IS DISTINCT FROM g.parent_workflow_id
       OR (r.receipt_id IS NULL AND (q.revoked_at IS NOT NULL OR a.revoked_at IS NOT NULL
           OR q.expires_at<=clock_timestamp() OR a.expires_at<=clock_timestamp()))
       OR NOT pipeline.operation_dag_governance_matches_v2(p_run,p_tenant,g.context_key,
            g.parent_workflow_id,p_parent_run,g.plan_hash,
            encode(public.digest(p_parent,'sha256'),'hex'),r.receipt_id IS NULL)
       OR v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM '["postgres.site_plan.commit"]'::jsonb
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
            WHERE n->>'instance'=p_instance)<>1
    THEN RAISE EXCEPTION 'site plan governance denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node #>> '{inputs,changes,artifact}';
    IF v_artifact IS NULL
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'admitted'))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'owner_commands'))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(q.expected_start->'source_payload_hashes'))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(q.expected_start->'command_hashes'))<>1
       OR NOT (q.expected_start->'source_payload_hashes' ? v_artifact)
       OR NOT (q.expected_start->'command_hashes' ? p_instance)
       OR v_node->'operation' IS DISTINCT FROM '{"id":"planning.site_plan.commit","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["postgres.site_plan.commit"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('changes',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"planning.site_changes","revision":1}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_changes,i) FROM generate_series(0,octet_length(p_changes)-1) i))
    THEN RAISE EXCEPTION 'site plan exact input denied' USING ERRCODE='AV001'; END IF;
    IF r.receipt_id IS NOT NULL THEN
        IF r.recorded_by<>session_user OR r.tenant_id<>p_tenant OR r.context_key<>g.context_key
           OR r.parent_run<>p_parent_run OR r.scope_signature<>p_scope
           OR r.changes_sha256<>v_hash OR r.page_count IS NULL
        THEN RAISE EXCEPTION 'site plan receipt replay mismatch' USING ERRCODE='AV001'; END IF;
        RETURN QUERY SELECT r.receipt_id,r.changes_sha256,r.page_count,r.link_count,
            r.retired_page_count,r.diagnostic_conflict_keys,
            q.expected_start->'source_payload_hashes'->>v_artifact,
            q.expected_start->'command_hashes'->>p_instance;
        RETURN;
    END IF;
    LOCK TABLE site.site_scopes,site.page_blueprints,site.keyword_clusters,
        site.page_nodes,site.cms_pages,site.link_recommendations,
        site.cannibalization_conflicts IN SHARE ROW EXCLUSIVE MODE;
    IF NOT EXISTS(
        SELECT 1 FROM site.site_scopes s
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
        JOIN kb.visa_contexts c ON c.context_key=s.context_key
        WHERE s.scope_signature=p_scope AND s.context_key=g.context_key
          AND o.tenant_id=p_tenant AND s.status='active' AND c.status='active'
          AND s.market=v_scope->>'market' AND s.locale=v_scope->>'locale'
          AND s.country_code=v_scope->>'country_code'
          AND s.visa_type=v_scope->>'visa_type'
          AND s.applicant_profile=v_scope->>'applicant_profile'
          AND c.country_code=s.country_code AND c.visa_family=s.visa_type
    ) THEN RAISE EXCEPTION 'site plan context/scope ownership denied' USING ERRCODE='AV001'; END IF;
    -- The existing navigation projection is market/locale-wide. Do not let
    -- a single context capability mutate another tenant's site scope.
    IF EXISTS(
        SELECT 1 FROM site.site_scopes s
        LEFT JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
        WHERE s.market=v_scope->>'market' AND s.locale=v_scope->>'locale'
          AND o.tenant_id IS DISTINCT FROM p_tenant
    ) THEN RAISE EXCEPTION 'site plan navigation scope ownership denied' USING ERRCODE='AV001'; END IF;

    RETURN QUERY INSERT INTO pipeline.site_plan_commit_receipts_v1 AS staged(
        run_id,instance_id,tenant_id,context_key,parent_run,scope_signature,changes_sha256)
    VALUES(p_run,p_instance,p_tenant,g.context_key,p_parent_run,p_scope,v_hash)
    RETURNING staged.receipt_id,staged.changes_sha256,staged.page_count,staged.link_count,
        staged.retired_page_count,staged.diagnostic_conflict_keys,
        q.expected_start->'source_payload_hashes'->>v_artifact,
        q.expected_start->'command_hashes'->>p_instance;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.prepare_site_plan_commit_v1(UUID,TEXT,TEXT,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.finish_site_plan_commit_v1(
    p_receipt UUID,p_changes BYTEA,p_page_count INTEGER,p_link_count INTEGER,
    p_retired_count INTEGER,p_diagnostics TEXT[])
RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_scope TEXT;v_changes JSONB;
BEGIN
    IF NOT pipeline.one_step_is_separate_login_v1()
       OR p_changes IS NULL OR octet_length(p_changes) NOT BETWEEN 1 AND 524288
       OR p_page_count IS NULL OR p_link_count IS NULL OR p_retired_count IS NULL
       OR p_diagnostics IS NULL
    THEN RAISE EXCEPTION 'site plan receipt finalization denied' USING ERRCODE='AV001'; END IF;
    SELECT r.scope_signature INTO v_scope
    FROM pipeline.site_plan_commit_receipts_v1 r
    WHERE r.receipt_id=p_receipt AND r.recorded_by=session_user
      AND r.tenant_id=pipeline.current_session_tenant_v1()
      AND r.staged_xid=pg_current_xact_id() AND r.page_count IS NULL
      AND r.changes_sha256=encode(public.digest(p_changes,'sha256'),'hex');
    IF NOT FOUND THEN RAISE EXCEPTION 'site plan receipt input mismatch' USING ERRCODE='AV001'; END IF;
    v_changes:=convert_from(p_changes,'UTF8')::jsonb;
    IF p_page_count IS DISTINCT FROM jsonb_array_length(v_changes #> '{tree,page_nodes}')
       OR p_link_count IS DISTINCT FROM jsonb_array_length(v_changes #> '{links,links}')
       OR p_retired_count IS DISTINCT FROM jsonb_array_length(v_changes->'retired_page_keys')
       OR EXISTS (
           SELECT 1 FROM jsonb_array_elements(v_changes #> '{tree,page_nodes}') n
           WHERE NOT EXISTS(SELECT 1 FROM site.page_nodes p
               WHERE p.page_node_key=n->>'page_node_key' AND p.scope_signature=v_scope
                 AND p.canonical_slug=n->>'canonical_slug'
                 AND p.canonical_url_path=n->>'canonical_url_path'
                 AND p.lifecycle_state=n->>'lifecycle_state'
                 AND COALESCE(p.parent_page_node_key,'')=n->>'parent_page_node_key'
                 AND COALESCE(p.blueprint_key,'')=n->>'blueprint_key'
                 AND COALESCE(p.keyword_cluster_key,'')=n->>'keyword_cluster_key'
                 AND p.page_type_key=n->>'page_type_key'
                 AND p.dominant_intent=n->>'dominant_intent'
                 AND p.hierarchy_depth=(n->>'hierarchy_depth')::integer
                 AND p.menu_group=n->>'menu_group'
                 AND p.breadcrumb_policy=n->>'breadcrumb_policy'
                 AND p.canonical_url_family=n->>'canonical_url_family')
       ) OR EXISTS (
           SELECT 1 FROM jsonb_array_elements(v_changes #> '{links,links}') n
           WHERE NOT EXISTS(SELECT 1 FROM site.link_recommendations l
               WHERE l.link_recommendation_key=n->>'key' AND l.scope_signature=v_scope
                 AND l.source_page_key=n->>'source_key' AND l.target_page_key=n->>'target_key'
                 AND l.link_role=n->>'role' AND l.anchor_strategy=n->>'anchor_strategy'
                 AND l.required_flag=(n->>'required')::boolean
                 AND l.score=round((n->>'score')::numeric,5) AND l.status=n->>'status')
       ) OR EXISTS (
           SELECT 1 FROM jsonb_array_elements_text(v_changes->'retired_page_keys') k
           WHERE NOT EXISTS(SELECT 1 FROM site.page_nodes p
               WHERE p.page_node_key=k AND p.scope_signature=v_scope
                 AND p.lifecycle_state='deprecated')
       )
    THEN RAISE EXCEPTION 'site plan canonical write not confirmed' USING ERRCODE='AV001'; END IF;
    UPDATE pipeline.site_plan_commit_receipts_v1 r
       SET page_count=p_page_count,link_count=p_link_count,
           retired_page_count=p_retired_count,diagnostic_conflict_keys=p_diagnostics
     WHERE r.receipt_id=p_receipt AND r.recorded_by=session_user
       AND r.tenant_id=pipeline.current_session_tenant_v1()
       AND r.staged_xid=pg_current_xact_id() AND r.page_count IS NULL;
    IF NOT FOUND THEN RAISE EXCEPTION 'site plan receipt not staged in this transaction' USING ERRCODE='AV001'; END IF;
    RETURN TRUE;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.finish_site_plan_commit_v1(UUID,BYTEA,INTEGER,INTEGER,INTEGER,TEXT[]) FROM PUBLIC;
COMMIT;
