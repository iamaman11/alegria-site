-- Canonical CMS transaction core for the existing PostgreSQL owner.
-- The business rows remain site.cms_page_revisions, site.seo_hitl_tasks and
-- site.cms_approval_decisions. This ledger only pins independently reviewed
-- inputs, canonical row snapshots and immutable operation results.
-- All functions are private SECURITY INVOKER helpers. No runtime LOGIN,
-- external grants, Temporal route or authenticated user Start is installed.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.cms_review_receipts_v1 (
    execution_key TEXT PRIMARY KEY CHECK(execution_key ~ '^[0-9a-f]{64}$'),
    operation_id TEXT NOT NULL CHECK(operation_id IN (
        'cms.review.request','cms.review.decision.commit')),
    request_key TEXT NOT NULL REFERENCES site.seo_hitl_tasks(task_key),
    tenant_id TEXT NOT NULL,
    context_key TEXT NOT NULL REFERENCES kb.visa_contexts(context_key),
    snapshot_sha256 TEXT NOT NULL CHECK(snapshot_sha256 ~ '^[0-9a-f]{64}$'),
    input_payload JSONB NOT NULL CHECK(jsonb_typeof(input_payload)='object'),
    result_payload JSONB NOT NULL CHECK(jsonb_typeof(result_payload)='object'),
    principal_id TEXT,
    recorded_by NAME NOT NULL DEFAULT session_user,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CHECK ((operation_id='cms.review.request' AND principal_id IS NULL
            AND execution_key=request_key)
        OR (operation_id='cms.review.decision.commit'
            AND principal_id IS NOT NULL AND btrim(principal_id)<>'')),
    CHECK(octet_length(input_payload::text)<=524288),
    CHECK(octet_length(result_payload::text)<=524288)
);
CREATE INDEX cms_review_receipts_request_v1
    ON pipeline.cms_review_receipts_v1(request_key,operation_id);
ALTER TABLE pipeline.cms_review_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.cms_review_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.guard_cms_review_receipt_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'CMS review receipt is immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_cms_review_receipt_v1() FROM PUBLIC;
CREATE TRIGGER cms_review_receipt_immutable
    BEFORE UPDATE OR DELETE ON pipeline.cms_review_receipts_v1
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_cms_review_receipt_v1();
CREATE TRIGGER cms_review_receipt_no_truncate
    BEFORE TRUNCATE ON pipeline.cms_review_receipts_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_cms_review_receipt_v1();

-- A supplied normalized DTO is not the authoritative database observation.
-- Verify its content identity against the canonical rows; pin the full
-- supplied DTO separately from the independently read SQL snapshot.
-- Recompute that snapshot under row locks for every new decision/selection.
CREATE FUNCTION pipeline.lock_cms_review_revision_v1(
    p_tenant TEXT,p_context TEXT,p_candidate JSONB,p_revision JSONB)
RETURNS TEXT LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_snapshot JSONB;v_draft JSONB;v_revision JSONB;v_locale TEXT;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed'
       OR p_tenant IS NULL OR btrim(p_tenant)=''
       OR p_context IS NULL OR btrim(p_context)=''
       OR p_candidate IS NULL OR jsonb_typeof(p_candidate)<>'object'
       OR NOT (p_candidate ?& ARRAY['page_node_key','revision_id','draft_key','revision_hash'])
       OR (SELECT count(*) FROM jsonb_object_keys(p_candidate))<>4
       OR p_candidate->>'revision_hash' IS NULL
       OR p_candidate->>'revision_hash' !~ '^[0-9a-f]{64}
       OR p_revision IS NULL OR jsonb_typeof(p_revision)<>'object'
       OR p_revision->>'evidence_basis' IS DISTINCT FROM 'caller_supplied'
       OR p_revision #>> '{normalized,page_node_key}' IS DISTINCT FROM p_candidate->>'page_node_key'
       OR p_revision #>> '{normalized,draft_key}' IS DISTINCT FROM p_candidate->>'draft_key'
    THEN RAISE EXCEPTION 'CMS review revision identity denied' USING ERRCODE='AV001'; END IF;

    -- Acquire the parent key before observing candidate freshness. A
    -- concurrent FK insertion of a new draft/revision must serialize here.
    PERFORM 1 FROM site.page_nodes n
        JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
        WHERE n.page_node_key=p_candidate->>'page_node_key'
          AND s.context_key=p_context AND o.tenant_id=p_tenant
        FOR UPDATE OF n;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS review scope denied' USING ERRCODE='AV001'; END IF;

    SELECT jsonb_build_object(
        'scope',jsonb_build_object('scope_signature',s.scope_signature,
            'context_key',s.context_key,'locale',s.locale,'status',s.status),
        'page',to_jsonb(n)-ARRAY['created_at','updated_at'],
        'cms_page',to_jsonb(p)-ARRAY['created_at','updated_at'],
        'revision',to_jsonb(r)-ARRAY['created_at','updated_at'],
        'draft',to_jsonb(d)-ARRAY['created_at','updated_at'],
        'brief',to_jsonb(b)-ARRAY['created_at','updated_at']),
        to_jsonb(d),to_jsonb(r),p.locale_code
      INTO v_snapshot,v_draft,v_revision,v_locale
      FROM site.page_nodes n
      JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
      JOIN kb.visa_contexts c ON c.context_key=s.context_key
      JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
      JOIN site.cms_pages p ON p.page_node_key=n.page_node_key
         AND p.scope_signature=s.scope_signature
      JOIN site.cms_page_revisions r ON r.page_node_key=n.page_node_key
      JOIN site.page_drafts d ON d.page_draft_key=r.page_draft_key
         AND d.page_node_key=n.page_node_key
      JOIN site.page_briefs b ON b.page_brief_key=r.page_brief_key
         AND b.page_brief_key=d.page_brief_key AND b.page_node_key=n.page_node_key
      WHERE n.page_node_key=p_candidate->>'page_node_key'
        AND r.revision_id=p_candidate->>'revision_id'
        AND d.page_draft_key=p_candidate->>'draft_key'
        AND s.context_key=p_context AND o.tenant_id=p_tenant
        AND s.status='active' AND c.status='active'
        AND n.lifecycle_state IN ('draft_ready','review_required','approved','published')
        AND p.current_status IN ('draft_ready','review_required','approved','published')
        AND r.revision_status='review_required' AND r.freshness_class='fresh'
        AND d.qa_verdict='publish_ready' AND d.qa_blockers='[]'::jsonb
        AND b.status='ready'
        AND btrim(d.truth_snapshot_ref)<>''
        AND NOT EXISTS (
            SELECT 1 FROM site.cms_page_revisions newer
            JOIN site.page_drafts nd ON nd.page_draft_key=newer.page_draft_key
            WHERE newer.page_node_key=n.page_node_key
              AND nd.draft_revision>d.draft_revision
              AND newer.revision_status IN ('draft','review_required','approved','published','blocked'))
      FOR UPDATE OF n,p,r,d,b,s FOR SHARE OF c,o;
    IF NOT FOUND
       OR v_revision->>'title' IS DISTINCT FROM p_revision #>> '{normalized,title}'
       OR v_revision->>'meta_description' IS DISTINCT FROM p_revision #>> '{normalized,meta_description}'
       OR v_locale IS DISTINCT FROM p_revision #>> '{normalized,draft,locale}'
       OR v_draft->>'body_markdown' IS DISTINCT FROM p_revision #>> '{normalized,draft,body_markdown}'
       OR v_revision #>> '{body_payload,markdown}' IS DISTINCT FROM v_draft->>'body_markdown'
       OR v_draft->>'truth_snapshot_ref' IS DISTINCT FROM p_revision #>> '{normalized,draft,truth_snapshot_ref}'
       OR v_revision #>> '{traceability_manifest,truth_snapshot_ref}' IS DISTINCT FROM v_draft->>'truth_snapshot_ref'
       OR v_revision #>> '{traceability_manifest,page_draft_key}' IS DISTINCT FROM p_candidate->>'draft_key'
       OR v_revision #> '{traceability_manifest,traceability_manifest}' IS DISTINCT FROM v_draft->'traceability_manifest'
    THEN RAISE EXCEPTION 'CMS review canonical revision missing, stale or differs' USING ERRCODE='AV001'; END IF;
    RETURN encode(public.digest(v_snapshot::text,'sha256'),'hex');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.lock_cms_review_revision_v1(TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.record_cms_review_request_v1(
    p_tenant TEXT,p_context TEXT,p_execution TEXT,p_candidate JSONB,
    p_revision JSONB,p_assessment JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE prior pipeline.cms_review_receipts_v1%ROWTYPE;
    v_snapshot TEXT;v_result JSONB;v_input JSONB;v_scope TEXT;v_owner TEXT;
BEGIN
    IF p_execution IS NULL OR p_execution !~ '^[0-9a-f]{64}$'
       OR p_assessment IS NULL
       OR p_assessment->>'status' IS DISTINCT FROM 'conditionally_eligible'
       OR p_assessment->'issues' IS DISTINCT FROM '[]'::jsonb
       OR p_assessment->>'page_node_key' IS DISTINCT FROM p_candidate->>'page_node_key'
       OR p_assessment->>'revision_id' IS DISTINCT FROM p_candidate->>'revision_id'
    THEN RAISE EXCEPTION 'CMS review assessment denied' USING ERRCODE='AV001'; END IF;
    v_input:=jsonb_build_object('revision',p_revision,'assessment',p_assessment);
    v_result:=jsonb_build_object('request_key',p_execution,'candidate',p_candidate);
    PERFORM pg_advisory_xact_lock(hashtextextended('cms-review-execution|'||p_execution,0));
    SELECT * INTO prior FROM pipeline.cms_review_receipts_v1 WHERE execution_key=p_execution;
    IF FOUND THEN
        IF prior.operation_id<>'cms.review.request' OR prior.tenant_id IS DISTINCT FROM p_tenant
           OR prior.context_key IS DISTINCT FROM p_context OR prior.input_payload<>v_input
           OR prior.result_payload<>v_result OR prior.recorded_by<>session_user
        THEN RAISE EXCEPTION 'CMS review request replay mismatch' USING ERRCODE='AV001'; END IF;
        RETURN prior.result_payload;
    END IF;
    v_snapshot:=pipeline.lock_cms_review_revision_v1(p_tenant,p_context,p_candidate,p_revision);
    SELECT n.scope_signature,r.review_owner_role INTO STRICT v_scope,v_owner
      FROM site.page_nodes n JOIN site.cms_page_revisions r USING(page_node_key)
      WHERE n.page_node_key=p_candidate->>'page_node_key' AND r.revision_id=p_candidate->>'revision_id';
    IF EXISTS (SELECT 1 FROM site.seo_hitl_tasks t
        WHERE t.page_node_key=p_candidate->>'page_node_key'
          AND t.tenant_id=p_tenant
          AND t.blocking_execution_key=p_candidate->>'revision_id'
          AND t.blocking_step_name='cms.review.request@1'
          AND t.queue_state IN ('open','in_review','reopened'))
    THEN RAISE EXCEPTION 'CMS review request already active' USING ERRCODE='AV001'; END IF;
    INSERT INTO site.seo_hitl_tasks(task_key,task_type,queue_state,first_owner_role,
        current_owner_role,page_node_key,scope_signature,blocking_step_name,
        blocking_execution_key,severity,decision_payload,tenant_id)
    VALUES(p_execution,'publish_gate_blocker','open',v_owner,v_owner,
        p_candidate->>'page_node_key',v_scope,'cms.review.request@1',
        p_candidate->>'revision_id','blocking',v_result,p_tenant);
    INSERT INTO pipeline.cms_review_receipts_v1(
        execution_key,operation_id,request_key,tenant_id,context_key,snapshot_sha256,input_payload,result_payload)
    VALUES(p_execution,'cms.review.request',p_execution,p_tenant,p_context,v_snapshot,v_input,v_result);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_cms_review_request_v1(TEXT,TEXT,TEXT,JSONB,JSONB,JSONB) FROM PUBLIC;

-- p_principal and p_queue_state are trusted caller inputs, respectively from
-- the independently confirmed one-step principal and canonical typed policy.
-- This private transaction is never directly granted to a runtime worker.
CREATE FUNCTION pipeline.record_cms_review_decision_v1(
    p_tenant TEXT,p_context TEXT,p_execution TEXT,p_principal TEXT,
    p_checked JSONB,p_queue_state TEXT)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE prior pipeline.cms_review_receipts_v1%ROWTYPE;
    request pipeline.cms_review_receipts_v1%ROWTYPE;
    v_request TEXT;v_candidate JSONB;v_decision JSONB;v_snapshot TEXT;
    v_key TEXT;v_at TIMESTAMPTZ;v_result JSONB;v_payload JSONB;v_task TEXT;v_owner TEXT;
BEGIN
    v_request:=p_checked #>> '{request,request_key}';
    v_candidate:=p_checked #> '{request,candidate}';
    v_decision:=p_checked->'decision';
    IF p_execution IS NULL OR p_execution !~ '^[0-9a-f]{64}$'
       OR p_principal IS NULL OR btrim(p_principal)=''
       OR v_request IS NULL OR v_request !~ '^[0-9a-f]{64}$'
       OR v_decision->>'request_key' IS DISTINCT FROM v_request
       OR v_decision->'candidate' IS DISTINCT FROM v_candidate
       OR v_decision->>'actor_role' IS NULL OR btrim(v_decision->>'actor_role')=''
       OR v_decision->>'actor_role'='seo_system'
       OR v_decision->>'decision' IS NULL
       OR v_decision->>'decision' NOT IN ('approved','blocked','reopened')
       OR jsonb_typeof(v_decision->'reason') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_decision->'source') IS DISTINCT FROM 'string'
       OR p_queue_state IS DISTINCT FROM CASE WHEN v_decision->>'decision'='approved'
            THEN 'resolved' ELSE 'reopened' END
    THEN RAISE EXCEPTION 'CMS review decision denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('cms-review-execution|'||p_execution,0));
    SELECT * INTO prior FROM pipeline.cms_review_receipts_v1 WHERE execution_key=p_execution;
    IF FOUND THEN
        IF prior.operation_id<>'cms.review.decision.commit'
           OR prior.tenant_id IS DISTINCT FROM p_tenant OR prior.context_key IS DISTINCT FROM p_context
           OR prior.principal_id IS DISTINCT FROM p_principal OR prior.input_payload<>p_checked
           OR prior.recorded_by<>session_user
        THEN RAISE EXCEPTION 'CMS decision replay mismatch' USING ERRCODE='AV001'; END IF;
        RETURN prior.result_payload;
    END IF;
    SELECT * INTO request FROM pipeline.cms_review_receipts_v1
        WHERE execution_key=v_request AND operation_id='cms.review.request'
          AND tenant_id=p_tenant AND context_key=p_context;
    IF NOT FOUND OR request.result_payload IS DISTINCT FROM p_checked->'request'
    THEN RAISE EXCEPTION 'CMS exact review request missing' USING ERRCODE='AV001'; END IF;
    v_snapshot:=pipeline.lock_cms_review_revision_v1(p_tenant,p_context,v_candidate,request.input_payload->'revision');
    IF v_snapshot<>request.snapshot_sha256
    THEN RAISE EXCEPTION 'CMS review snapshot changed' USING ERRCODE='AV001'; END IF;
    SELECT queue_state,current_owner_role INTO v_task,v_owner FROM site.seo_hitl_tasks
        WHERE task_key=v_request AND tenant_id=p_tenant AND blocking_step_name='cms.review.request@1'
          AND blocking_execution_key=v_candidate->>'revision_id'
          AND page_node_key=v_candidate->>'page_node_key'
          AND decision_payload=request.result_payload FOR UPDATE;
    IF NOT FOUND OR v_task NOT IN ('open','in_review','reopened')
       OR v_owner IS DISTINCT FROM v_decision->>'actor_role'
    THEN RAISE EXCEPTION 'CMS review task or owner denied' USING ERRCODE='AV001'; END IF;
    v_payload:=jsonb_build_object('reason',v_decision->>'reason','source',v_decision->>'source',
        'native_review_execution_key',p_execution,'native_review_request_key',v_request,
        'principal_id',p_principal,'revision_hash',v_candidate->>'revision_hash');
    INSERT INTO site.cms_approval_decisions AS d(
        decision_key,page_node_key,revision_id,actor_role,decision,reason,decided_at,decision_payload)
    VALUES(p_execution,v_candidate->>'page_node_key',v_candidate->>'revision_id',
        v_decision->>'actor_role',v_decision->>'decision',v_decision->>'reason',clock_timestamp(),v_payload)
    ON CONFLICT(revision_id,actor_role,decision) DO UPDATE
        SET reason=EXCLUDED.reason,decision_payload=EXCLUDED.decision_payload,decided_at=EXCLUDED.decided_at
        WHERE d.page_node_key=EXCLUDED.page_node_key
    RETURNING d.decision_key,d.decided_at INTO v_key,v_at;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS decision identity conflict' USING ERRCODE='AV001'; END IF;
    v_result:=jsonb_build_object('checked',p_checked,'decision_key',v_key,
        'decided_at',to_char(v_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'));
    UPDATE site.seo_hitl_tasks SET queue_state=p_queue_state,updated_at=clock_timestamp()
        WHERE task_key=v_request AND tenant_id=p_tenant;
    INSERT INTO pipeline.cms_review_receipts_v1(
        execution_key,operation_id,request_key,tenant_id,context_key,snapshot_sha256,
        input_payload,result_payload,principal_id)
    VALUES(p_execution,'cms.review.decision.commit',v_request,p_tenant,p_context,v_snapshot,
        p_checked,v_result,p_principal);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_cms_review_decision_v1(TEXT,TEXT,TEXT,TEXT,JSONB,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.select_cms_approved_revision_v1(
    p_tenant TEXT,p_context TEXT,p_revision JSONB,p_receipt JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE request pipeline.cms_review_receipts_v1%ROWTYPE;
    receipt pipeline.cms_review_receipts_v1%ROWTYPE;
    latest site.cms_approval_decisions%ROWTYPE;
    v_candidate JSONB;v_request TEXT;v_snapshot TEXT;
BEGIN
    v_candidate:=p_receipt #> '{checked,request,candidate}';
    v_request:=p_receipt #>> '{checked,request,request_key}';
    IF p_receipt #>> '{checked,decision,decision}' IS DISTINCT FROM 'approved'
    THEN RAISE EXCEPTION 'CMS approval required' USING ERRCODE='AV001'; END IF;
    SELECT * INTO request FROM pipeline.cms_review_receipts_v1
        WHERE execution_key=v_request AND operation_id='cms.review.request'
          AND tenant_id=p_tenant AND context_key=p_context;
    IF NOT FOUND OR request.input_payload->'revision' IS DISTINCT FROM p_revision
       OR request.result_payload IS DISTINCT FROM p_receipt #> '{checked,request}'
    THEN RAISE EXCEPTION 'CMS selection revision differs' USING ERRCODE='AV001'; END IF;
    SELECT * INTO receipt FROM pipeline.cms_review_receipts_v1
        WHERE request_key=v_request AND operation_id='cms.review.decision.commit'
          AND tenant_id=p_tenant AND context_key=p_context AND result_payload=p_receipt;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS immutable decision receipt missing' USING ERRCODE='AV001'; END IF;
    v_snapshot:=pipeline.lock_cms_review_revision_v1(p_tenant,p_context,v_candidate,p_revision);
    IF v_snapshot<>request.snapshot_sha256 OR v_snapshot<>receipt.snapshot_sha256
    THEN RAISE EXCEPTION 'CMS approved revision became stale' USING ERRCODE='AV001'; END IF;
    SELECT * INTO latest FROM site.cms_approval_decisions
        WHERE page_node_key=v_candidate->>'page_node_key' AND revision_id=v_candidate->>'revision_id'
        ORDER BY decided_at DESC NULLS LAST,created_at DESC,decision_key DESC LIMIT 1 FOR SHARE;
    IF NOT FOUND OR latest.decision<>'approved'
       OR latest.decision_key IS DISTINCT FROM p_receipt->>'decision_key'
       OR latest.actor_role IS DISTINCT FROM p_receipt #>> '{checked,decision,actor_role}'
       OR latest.reason IS DISTINCT FROM p_receipt #>> '{checked,decision,reason}'
       OR latest.decision_payload->>'native_review_execution_key' IS DISTINCT FROM receipt.execution_key
       OR latest.decision_payload->>'principal_id' IS DISTINCT FROM receipt.principal_id
       OR to_char(latest.decided_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
          IS DISTINCT FROM p_receipt->>'decided_at'
       OR NOT EXISTS (SELECT 1 FROM site.seo_hitl_tasks WHERE task_key=v_request AND tenant_id=p_tenant AND queue_state='resolved')
    THEN RAISE EXCEPTION 'CMS approval no longer current' USING ERRCODE='AV001'; END IF;
    RETURN jsonb_build_object('revision',p_revision,'decision',p_receipt);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.select_cms_approved_revision_v1(TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;
COMMIT;

       OR p_revision IS NULL OR jsonb_typeof(p_revision)<>'object'
       OR p_revision->>'evidence_basis' IS DISTINCT FROM 'caller_supplied'
       OR p_revision #>> '{normalized,page_node_key}' IS DISTINCT FROM p_candidate->>'page_node_key'
       OR p_revision #>> '{normalized,draft_key}' IS DISTINCT FROM p_candidate->>'draft_key'
    THEN RAISE EXCEPTION 'CMS review revision identity denied' USING ERRCODE='AV001'; END IF;

    SELECT jsonb_build_object(
        'scope',jsonb_build_object('scope_signature',s.scope_signature,
            'context_key',s.context_key,'locale',s.locale,'status',s.status),
        'page',to_jsonb(n)-ARRAY['created_at','updated_at'],
        'cms_page',to_jsonb(p)-ARRAY['created_at','updated_at'],
        'revision',to_jsonb(r)-ARRAY['created_at','updated_at'],
        'draft',to_jsonb(d)-ARRAY['created_at','updated_at'],
        'brief',to_jsonb(b)-ARRAY['created_at','updated_at']),
        to_jsonb(d),to_jsonb(r),p.locale_code
      INTO v_snapshot,v_draft,v_revision,v_locale
      FROM site.page_nodes n
      JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
      JOIN kb.visa_contexts c ON c.context_key=s.context_key
      JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
      JOIN site.cms_pages p ON p.page_node_key=n.page_node_key
         AND p.scope_signature=s.scope_signature
      JOIN site.cms_page_revisions r ON r.page_node_key=n.page_node_key
      JOIN site.page_drafts d ON d.page_draft_key=r.page_draft_key
         AND d.page_node_key=n.page_node_key
      JOIN site.page_briefs b ON b.page_brief_key=r.page_brief_key
         AND b.page_brief_key=d.page_brief_key AND b.page_node_key=n.page_node_key
      WHERE n.page_node_key=p_candidate->>'page_node_key'
        AND r.revision_id=p_candidate->>'revision_id'
        AND d.page_draft_key=p_candidate->>'draft_key'
        AND s.context_key=p_context AND o.tenant_id=p_tenant
        AND s.status='active' AND c.status='active'
        AND n.lifecycle_state IN ('draft_ready','review_required','approved','published')
        AND p.current_status IN ('draft_ready','review_required','approved','published')
        AND r.revision_status='review_required' AND r.freshness_class='fresh'
        AND d.qa_verdict='publish_ready' AND d.qa_blockers='[]'::jsonb
        AND b.status='ready'
        AND btrim(d.truth_snapshot_ref)<>''
        AND NOT EXISTS (
            SELECT 1 FROM site.cms_page_revisions newer
            JOIN site.page_drafts nd ON nd.page_draft_key=newer.page_draft_key
            WHERE newer.page_node_key=n.page_node_key
              AND nd.draft_revision>d.draft_revision
              AND newer.revision_status IN ('draft','review_required','approved','published','blocked'))
      FOR UPDATE OF n,p,r,d,b,s FOR SHARE OF c,o;
    IF NOT FOUND
       OR v_revision->>'title' IS DISTINCT FROM p_revision #>> '{normalized,title}'
       OR v_revision->>'meta_description' IS DISTINCT FROM p_revision #>> '{normalized,meta_description}'
       OR v_locale IS DISTINCT FROM p_revision #>> '{normalized,draft,locale}'
       OR v_draft->>'body_markdown' IS DISTINCT FROM p_revision #>> '{normalized,draft,body_markdown}'
       OR v_revision #>> '{body_payload,markdown}' IS DISTINCT FROM v_draft->>'body_markdown'
       OR v_draft->>'truth_snapshot_ref' IS DISTINCT FROM p_revision #>> '{normalized,draft,truth_snapshot_ref}'
       OR v_revision #>> '{traceability_manifest,truth_snapshot_ref}' IS DISTINCT FROM v_draft->>'truth_snapshot_ref'
       OR v_revision #>> '{traceability_manifest,page_draft_key}' IS DISTINCT FROM p_candidate->>'draft_key'
       OR v_revision #> '{traceability_manifest,traceability_manifest}' IS DISTINCT FROM v_draft->'traceability_manifest'
    THEN RAISE EXCEPTION 'CMS review canonical revision missing, stale or differs' USING ERRCODE='AV001'; END IF;
    RETURN encode(public.digest(v_snapshot::text,'sha256'),'hex');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.lock_cms_review_revision_v1(TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.record_cms_review_request_v1(
    p_tenant TEXT,p_context TEXT,p_execution TEXT,p_candidate JSONB,
    p_revision JSONB,p_assessment JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE prior pipeline.cms_review_receipts_v1%ROWTYPE;
    v_snapshot TEXT;v_result JSONB;v_input JSONB;v_scope TEXT;v_owner TEXT;
BEGIN
    IF p_execution IS NULL OR p_execution !~ '^[0-9a-f]{64}$'
       OR p_assessment IS NULL
       OR p_assessment->>'status' IS DISTINCT FROM 'conditionally_eligible'
       OR p_assessment->'issues' IS DISTINCT FROM '[]'::jsonb
       OR p_assessment->>'page_node_key' IS DISTINCT FROM p_candidate->>'page_node_key'
       OR p_assessment->>'revision_id' IS DISTINCT FROM p_candidate->>'revision_id'
    THEN RAISE EXCEPTION 'CMS review assessment denied' USING ERRCODE='AV001'; END IF;
    v_input:=jsonb_build_object('revision',p_revision,'assessment',p_assessment);
    v_result:=jsonb_build_object('request_key',p_execution,'candidate',p_candidate);
    PERFORM pg_advisory_xact_lock(hashtextextended('cms-review-execution|'||p_execution,0));
    SELECT * INTO prior FROM pipeline.cms_review_receipts_v1 WHERE execution_key=p_execution;
    IF FOUND THEN
        IF prior.operation_id<>'cms.review.request' OR prior.tenant_id IS DISTINCT FROM p_tenant
           OR prior.context_key IS DISTINCT FROM p_context OR prior.input_payload<>v_input
           OR prior.result_payload<>v_result OR prior.recorded_by<>session_user
        THEN RAISE EXCEPTION 'CMS review request replay mismatch' USING ERRCODE='AV001'; END IF;
        RETURN prior.result_payload;
    END IF;
    v_snapshot:=pipeline.lock_cms_review_revision_v1(p_tenant,p_context,p_candidate,p_revision);
    SELECT n.scope_signature,r.review_owner_role INTO STRICT v_scope,v_owner
      FROM site.page_nodes n JOIN site.cms_page_revisions r USING(page_node_key)
      WHERE n.page_node_key=p_candidate->>'page_node_key' AND r.revision_id=p_candidate->>'revision_id';
    IF EXISTS (SELECT 1 FROM site.seo_hitl_tasks t
        WHERE t.page_node_key=p_candidate->>'page_node_key'
          AND t.blocking_execution_key=p_candidate->>'revision_id'
          AND t.blocking_step_name='cms.review.request@1'
          AND t.queue_state IN ('open','in_review','reopened'))
    THEN RAISE EXCEPTION 'CMS review request already active' USING ERRCODE='AV001'; END IF;
    INSERT INTO site.seo_hitl_tasks(task_key,task_type,queue_state,first_owner_role,
        current_owner_role,page_node_key,scope_signature,blocking_step_name,
        blocking_execution_key,severity,decision_payload)
    VALUES(p_execution,'publish_gate_blocker','open',v_owner,v_owner,
        p_candidate->>'page_node_key',v_scope,'cms.review.request@1',
        p_candidate->>'revision_id','blocking',v_result);
    INSERT INTO pipeline.cms_review_receipts_v1(
        execution_key,operation_id,request_key,tenant_id,context_key,snapshot_sha256,input_payload,result_payload)
    VALUES(p_execution,'cms.review.request',p_execution,p_tenant,p_context,v_snapshot,v_input,v_result);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_cms_review_request_v1(TEXT,TEXT,TEXT,JSONB,JSONB,JSONB) FROM PUBLIC;

-- p_principal and p_queue_state are trusted caller inputs, respectively from
-- the independently confirmed one-step principal and canonical typed policy.
-- This private transaction is never directly granted to a runtime worker.
CREATE FUNCTION pipeline.record_cms_review_decision_v1(
    p_tenant TEXT,p_context TEXT,p_execution TEXT,p_principal TEXT,
    p_checked JSONB,p_queue_state TEXT)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE prior pipeline.cms_review_receipts_v1%ROWTYPE;
    request pipeline.cms_review_receipts_v1%ROWTYPE;
    v_request TEXT;v_candidate JSONB;v_decision JSONB;v_snapshot TEXT;
    v_key TEXT;v_at TIMESTAMPTZ;v_result JSONB;v_payload JSONB;v_task TEXT;v_owner TEXT;
BEGIN
    v_request:=p_checked #>> '{request,request_key}';
    v_candidate:=p_checked #> '{request,candidate}';
    v_decision:=p_checked->'decision';
    IF p_execution IS NULL OR p_execution !~ '^[0-9a-f]{64}$'
       OR p_principal IS NULL OR btrim(p_principal)=''
       OR v_request IS NULL OR v_request !~ '^[0-9a-f]{64}$'
       OR v_decision->>'request_key' IS DISTINCT FROM v_request
       OR v_decision->'candidate' IS DISTINCT FROM v_candidate
       OR v_decision->>'actor_role' IS NULL OR btrim(v_decision->>'actor_role')=''
       OR v_decision->>'actor_role'='seo_system'
       OR v_decision->>'decision' IS NULL
       OR v_decision->>'decision' NOT IN ('approved','blocked','reopened')
       OR jsonb_typeof(v_decision->'reason') IS DISTINCT FROM 'string'
       OR jsonb_typeof(v_decision->'source') IS DISTINCT FROM 'string'
       OR p_queue_state IS DISTINCT FROM CASE WHEN v_decision->>'decision'='approved'
            THEN 'resolved' ELSE 'reopened' END
    THEN RAISE EXCEPTION 'CMS review decision denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('cms-review-execution|'||p_execution,0));
    SELECT * INTO prior FROM pipeline.cms_review_receipts_v1 WHERE execution_key=p_execution;
    IF FOUND THEN
        IF prior.operation_id<>'cms.review.decision.commit'
           OR prior.tenant_id IS DISTINCT FROM p_tenant OR prior.context_key IS DISTINCT FROM p_context
           OR prior.principal_id IS DISTINCT FROM p_principal OR prior.input_payload<>p_checked
           OR prior.recorded_by<>session_user
        THEN RAISE EXCEPTION 'CMS decision replay mismatch' USING ERRCODE='AV001'; END IF;
        RETURN prior.result_payload;
    END IF;
    SELECT * INTO request FROM pipeline.cms_review_receipts_v1
        WHERE execution_key=v_request AND operation_id='cms.review.request'
          AND tenant_id=p_tenant AND context_key=p_context;
    IF NOT FOUND OR request.result_payload IS DISTINCT FROM p_checked->'request'
    THEN RAISE EXCEPTION 'CMS exact review request missing' USING ERRCODE='AV001'; END IF;
    v_snapshot:=pipeline.lock_cms_review_revision_v1(p_tenant,p_context,v_candidate,request.input_payload->'revision');
    IF v_snapshot<>request.snapshot_sha256
    THEN RAISE EXCEPTION 'CMS review snapshot changed' USING ERRCODE='AV001'; END IF;
    SELECT queue_state,current_owner_role INTO v_task,v_owner FROM site.seo_hitl_tasks
        WHERE task_key=v_request AND blocking_step_name='cms.review.request@1'
          AND blocking_execution_key=v_candidate->>'revision_id'
          AND page_node_key=v_candidate->>'page_node_key'
          AND decision_payload=request.result_payload FOR UPDATE;
    IF NOT FOUND OR v_task NOT IN ('open','in_review','reopened')
       OR v_owner IS DISTINCT FROM v_decision->>'actor_role'
    THEN RAISE EXCEPTION 'CMS review task or owner denied' USING ERRCODE='AV001'; END IF;
    v_payload:=jsonb_build_object('reason',v_decision->>'reason','source',v_decision->>'source',
        'native_review_execution_key',p_execution,'native_review_request_key',v_request,
        'principal_id',p_principal,'revision_hash',v_candidate->>'revision_hash');
    INSERT INTO site.cms_approval_decisions AS d(
        decision_key,page_node_key,revision_id,actor_role,decision,reason,decided_at,decision_payload)
    VALUES(p_execution,v_candidate->>'page_node_key',v_candidate->>'revision_id',
        v_decision->>'actor_role',v_decision->>'decision',v_decision->>'reason',clock_timestamp(),v_payload)
    ON CONFLICT(revision_id,actor_role,decision) DO UPDATE
        SET reason=EXCLUDED.reason,decision_payload=EXCLUDED.decision_payload,decided_at=EXCLUDED.decided_at
        WHERE d.page_node_key=EXCLUDED.page_node_key
    RETURNING d.decision_key,d.decided_at INTO v_key,v_at;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS decision identity conflict' USING ERRCODE='AV001'; END IF;
    v_result:=jsonb_build_object('checked',p_checked,'decision_key',v_key,
        'decided_at',to_char(v_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"'));
    UPDATE site.seo_hitl_tasks SET queue_state=p_queue_state,updated_at=clock_timestamp()
        WHERE task_key=v_request;
    INSERT INTO pipeline.cms_review_receipts_v1(
        execution_key,operation_id,request_key,tenant_id,context_key,snapshot_sha256,
        input_payload,result_payload,principal_id)
    VALUES(p_execution,'cms.review.decision.commit',v_request,p_tenant,p_context,v_snapshot,
        p_checked,v_result,p_principal);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.record_cms_review_decision_v1(TEXT,TEXT,TEXT,TEXT,JSONB,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.select_cms_approved_revision_v1(
    p_tenant TEXT,p_context TEXT,p_revision JSONB,p_receipt JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE request pipeline.cms_review_receipts_v1%ROWTYPE;
    receipt pipeline.cms_review_receipts_v1%ROWTYPE;
    latest site.cms_approval_decisions%ROWTYPE;
    v_candidate JSONB;v_request TEXT;v_snapshot TEXT;
BEGIN
    v_candidate:=p_receipt #> '{checked,request,candidate}';
    v_request:=p_receipt #>> '{checked,request,request_key}';
    IF p_receipt #>> '{checked,decision,decision}' IS DISTINCT FROM 'approved'
    THEN RAISE EXCEPTION 'CMS approval required' USING ERRCODE='AV001'; END IF;
    SELECT * INTO request FROM pipeline.cms_review_receipts_v1
        WHERE execution_key=v_request AND operation_id='cms.review.request'
          AND tenant_id=p_tenant AND context_key=p_context;
    IF NOT FOUND OR request.input_payload->'revision' IS DISTINCT FROM p_revision
       OR request.result_payload IS DISTINCT FROM p_receipt #> '{checked,request}'
    THEN RAISE EXCEPTION 'CMS selection revision differs' USING ERRCODE='AV001'; END IF;
    SELECT * INTO receipt FROM pipeline.cms_review_receipts_v1
        WHERE request_key=v_request AND operation_id='cms.review.decision.commit'
          AND tenant_id=p_tenant AND context_key=p_context AND result_payload=p_receipt;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS immutable decision receipt missing' USING ERRCODE='AV001'; END IF;
    v_snapshot:=pipeline.lock_cms_review_revision_v1(p_tenant,p_context,v_candidate,p_revision);
    IF v_snapshot<>request.snapshot_sha256 OR v_snapshot<>receipt.snapshot_sha256
    THEN RAISE EXCEPTION 'CMS approved revision became stale' USING ERRCODE='AV001'; END IF;
    SELECT * INTO latest FROM site.cms_approval_decisions
        WHERE page_node_key=v_candidate->>'page_node_key' AND revision_id=v_candidate->>'revision_id'
        ORDER BY decided_at DESC NULLS LAST,created_at DESC,decision_key DESC LIMIT 1 FOR SHARE;
    IF NOT FOUND OR latest.decision<>'approved'
       OR latest.decision_key IS DISTINCT FROM p_receipt->>'decision_key'
       OR latest.actor_role IS DISTINCT FROM p_receipt #>> '{checked,decision,actor_role}'
       OR latest.reason IS DISTINCT FROM p_receipt #>> '{checked,decision,reason}'
       OR latest.decision_payload->>'native_review_execution_key' IS DISTINCT FROM receipt.execution_key
       OR latest.decision_payload->>'principal_id' IS DISTINCT FROM receipt.principal_id
       OR to_char(latest.decided_at AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
          IS DISTINCT FROM p_receipt->>'decided_at'
       OR NOT EXISTS (SELECT 1 FROM site.seo_hitl_tasks WHERE task_key=v_request AND queue_state='resolved')
    THEN RAISE EXCEPTION 'CMS approval no longer current' USING ERRCODE='AV001'; END IF;
    RETURN jsonb_build_object('revision',p_revision,'decision',p_receipt);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.select_cms_approved_revision_v1(TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;
COMMIT;
