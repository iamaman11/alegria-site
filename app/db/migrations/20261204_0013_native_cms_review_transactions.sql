-- Canonical CMS transaction core for the existing PostgreSQL owner.
-- The business rows remain site.cms_page_revisions, site.seo_hitl_tasks and
-- site.cms_approval_decisions. This ledger only pins independently reviewed
-- inputs, canonical row snapshots and immutable operation results.
-- All functions are private SECURITY INVOKER helpers. No runtime LOGIN,
-- external grants, Temporal route or authenticated user Start is installed.
BEGIN;
SET LOCAL lock_timeout='5s';

-- Existing Draft QA owns the canonical normalized revision. No separate
-- content store, inferred approval or backfill from a CMS caller's DTO.
ALTER TABLE site.page_drafts
    ADD COLUMN IF NOT EXISTS normalized_editorial_revision JSONB CHECK (
        normalized_editorial_revision IS NULL OR
        (qa_verdict='publish_ready' AND jsonb_typeof(normalized_editorial_revision)='object')
    );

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
       OR p_candidate->>'revision_hash' !~ '^[0-9a-f]{64}$'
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
        AND d.qa_verdict='publish_ready'
        AND d.qa_blockers->'blocking_reasons'='[]'::jsonb
        AND d.qa_blockers->'blockers'='[]'::jsonb
        AND d.qa_blockers->>'required_next_action'='request_human_review'
        AND d.normalized_editorial_revision=p_revision
        AND b.required_sections=p_revision #> '{normalized,draft,expected_required_sections}'
        AND s.locale=p_revision #>> '{normalized,draft,locale}'
        AND d.traceability_manifest->>'llm_provider_key' IS DISTINCT FROM 'deterministic_fallback'
        AND b.status='ready'
        AND btrim(d.truth_snapshot_ref)<>''
        AND NOT EXISTS (
            SELECT 1 FROM site.page_drafts newer_draft
            WHERE newer_draft.page_node_key=n.page_node_key AND newer_draft.draft_revision>d.draft_revision)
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
    p_revision JSONB,p_assessment JSONB,p_document_id TEXT)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE prior pipeline.cms_review_receipts_v1%ROWTYPE;
    v_snapshot TEXT;v_result JSONB;v_input JSONB;v_scope TEXT;v_owner TEXT;
    v_page site.page_nodes%ROWTYPE;v_draft site.page_drafts%ROWTYPE;
    v_brief site.page_briefs%ROWTYPE;v_cms site.cms_pages%ROWTYPE;
    v_schema JSONB;v_faq JSONB;v_links JSONB;v_existing_id TEXT;
BEGIN
    IF p_execution IS NULL OR p_execution !~ '^[0-9a-f]{64}$'
       OR p_document_id IS NULL OR p_document_id !~ '^[0-9a-f]{64}$'
       OR p_assessment IS NULL
       OR p_assessment->>'status' IS DISTINCT FROM 'conditionally_eligible'
       OR p_assessment->'issues' IS DISTINCT FROM '[]'::jsonb
       OR p_assessment->>'page_node_key' IS DISTINCT FROM p_candidate->>'page_node_key'
       OR p_assessment->>'revision_id' IS DISTINCT FROM p_candidate->>'revision_id'
    THEN RAISE EXCEPTION 'CMS review assessment denied' USING ERRCODE='AV001'; END IF;
    v_input:=jsonb_build_object('revision',p_revision,'assessment',p_assessment,
        'document_id',p_document_id);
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
    -- Materialize the exact pending revision only from a saved QA-bound
    -- draft. Request, revision, CMS page and receipt share one transaction.
    SELECT n.* INTO v_page
      FROM site.page_nodes n JOIN site.site_scopes s USING(scope_signature)
      JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key
      JOIN kb.visa_contexts c ON c.context_key=s.context_key
      WHERE n.page_node_key=p_candidate->>'page_node_key'
        AND s.context_key=p_context AND o.tenant_id=p_tenant
        AND s.status='active' AND c.status='active'
        AND s.locale=p_revision #>> '{normalized,draft,locale}'
        AND n.lifecycle_state IN ('draft_ready','review_required','approved','published')
        AND n.canonical_url_path LIKE '/%' AND n.canonical_url_path NOT LIKE '//%'
        AND n.canonical_url_path !~ '[[:space:][:cntrl:]]'
      FOR UPDATE OF n FOR SHARE OF s,o,c;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS review scope or page denied' USING ERRCODE='AV001'; END IF;
    SELECT d.* INTO v_draft FROM site.page_drafts d
      WHERE d.page_draft_key=p_candidate->>'draft_key'
        AND d.page_node_key=v_page.page_node_key
        AND d.normalized_editorial_revision=p_revision AND d.qa_verdict='publish_ready'
        AND d.qa_blockers->'blocking_reasons'='[]'::jsonb
        AND d.qa_blockers->'blockers'='[]'::jsonb
        AND d.qa_blockers->>'required_next_action'='request_human_review'
        AND d.body_markdown=p_revision #>> '{normalized,draft,body_markdown}'
        AND d.truth_snapshot_ref=p_revision #>> '{normalized,draft,truth_snapshot_ref}'
        AND btrim(d.truth_snapshot_ref)<>''
        AND d.traceability_manifest->>'llm_provider_key' IS DISTINCT FROM 'deterministic_fallback'
        AND NOT EXISTS (SELECT 1 FROM site.page_drafts newer
            WHERE newer.page_node_key=d.page_node_key AND newer.draft_revision>d.draft_revision)
      FOR UPDATE OF d;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS saved QA revision missing or stale' USING ERRCODE='AV001'; END IF;
    SELECT b.* INTO v_brief FROM site.page_briefs b
      WHERE b.page_brief_key=v_draft.page_brief_key
        AND b.page_node_key=v_page.page_node_key AND b.blueprint_key=v_page.blueprint_key
        AND b.status='ready'
        AND b.required_sections=p_revision #> '{normalized,draft,expected_required_sections}'
        AND COALESCE(v_draft.traceability_manifest->>'seo_title',b.title)=p_revision #>> '{normalized,title}'
        AND COALESCE(v_draft.traceability_manifest->>'seo_meta_description',b.meta_description)=p_revision #>> '{normalized,meta_description}'
      FOR UPDATE OF b;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS saved brief differs' USING ERRCODE='AV001'; END IF;

    SELECT revision_id INTO v_existing_id FROM site.cms_page_revisions
      WHERE page_node_key=v_page.page_node_key AND page_draft_key=v_draft.page_draft_key FOR UPDATE;
    IF FOUND AND v_existing_id IS DISTINCT FROM p_candidate->>'revision_id'
    THEN RAISE EXCEPTION 'CMS draft already has another revision identity' USING ERRCODE='AV001'; END IF;
    IF v_existing_id IS NULL THEN
        IF jsonb_typeof(v_draft.traceability_manifest->'content_blocks') IS DISTINCT FROM 'array'
           OR jsonb_typeof(v_draft.traceability_manifest->'claim_ledger') IS DISTINCT FROM 'array'
           OR v_draft.traceability_manifest->>'schema_markup_json'
              IS DISTINCT FROM p_revision #>> '{normalized,draft,schema_markup_json}'
           OR NULLIF(btrim(v_draft.traceability_manifest->>'schema_markup_json'),'') IS NULL
        THEN RAISE EXCEPTION 'CMS stored draft payload incomplete' USING ERRCODE='AV001'; END IF;
        v_schema:=(v_draft.traceability_manifest->>'schema_markup_json')::jsonb;
        v_faq:=CASE WHEN NULLIF(btrim(v_draft.traceability_manifest->>'faq_json'),'') IS NULL
            THEN '[]'::jsonb ELSE (v_draft.traceability_manifest->>'faq_json')::jsonb END;
        IF jsonb_typeof(v_schema) IS DISTINCT FROM 'object' OR v_schema='{}'::jsonb
           OR jsonb_typeof(v_faq) IS DISTINCT FROM 'array'
        THEN RAISE EXCEPTION 'CMS stored markup invalid' USING ERRCODE='AV001'; END IF;

        -- Record resolved links from canonical rows. Delivery must recheck
        -- current obligations and targets, including their scope.
        IF EXISTS (
            SELECT 1 FROM site.link_recommendations l
            JOIN site.page_nodes target ON target.page_node_key=l.target_page_key
            LEFT JOIN site.site_scopes ts ON ts.scope_signature=target.scope_signature
            LEFT JOIN pipeline.tenant_context_ownership own ON own.context_key=ts.context_key
            WHERE l.source_page_key=v_page.page_node_key AND l.required_flag
              AND l.status IN ('candidate','accepted','applied')
              AND (l.scope_signature IS DISTINCT FROM v_page.scope_signature
                   OR own.tenant_id IS DISTINCT FROM p_tenant OR ts.status IS DISTINCT FROM 'active'))
        THEN RAISE EXCEPTION 'CMS required link outside owned scope' USING ERRCODE='AV001'; END IF;
        SELECT COALESCE(jsonb_agg(jsonb_build_object(
            'target_page_key',t.target_page_key,'canonical_url_path',t.canonical_url_path,
            'label',t.title,'link_role',t.link_role) ORDER BY t.target_page_key),'[]'::jsonb)
          INTO v_links FROM (
            SELECT DISTINCT ON (l.target_page_key) l.target_page_key,l.link_role,p.canonical_url_path,r.title
            FROM site.link_recommendations l
            JOIN site.cms_pages p ON p.page_node_key=l.target_page_key AND p.current_status='published'
            JOIN site.cms_page_revisions r ON r.revision_id=p.current_revision_id
              AND r.page_node_key=p.page_node_key AND r.revision_status='published'
            WHERE l.source_page_key=v_page.page_node_key AND l.required_flag
              AND l.status IN ('candidate','accepted','applied')
            ORDER BY l.target_page_key,l.score DESC,l.link_recommendation_key
          ) t;
        IF EXISTS (SELECT 1 FROM jsonb_array_elements(v_links) l
            WHERE l->>'canonical_url_path' NOT LIKE '/%' OR l->>'canonical_url_path' LIKE '//%'
               OR l->>'canonical_url_path' ~ '[[:space:][:cntrl:]\[\]()<>]'
               OR NULLIF(btrim(l->>'label'),'') IS NULL
               OR l->>'label' ~ '[[:cntrl:]\[\]()<>*]' OR char_length(l->>'label')>110
               OR strpos(l->>'label',chr(96))>0)
        THEN RAISE EXCEPTION 'CMS resolved link unsafe' USING ERRCODE='AV001'; END IF;

        SELECT * INTO v_cms FROM site.cms_pages WHERE page_node_key=v_page.page_node_key FOR UPDATE;
        IF FOUND AND (v_cms.scope_signature IS DISTINCT FROM v_page.scope_signature
            OR v_cms.locale_code IS DISTINCT FROM p_revision #>> '{normalized,draft,locale}'
            OR v_cms.current_status NOT IN ('planned','blueprint_ready','draft_ready','review_required','approved','blocked','published'))
        THEN RAISE EXCEPTION 'CMS existing page identity or state denied' USING ERRCODE='AV001'; END IF;
        INSERT INTO site.cms_page_revisions(revision_id,page_node_key,page_draft_key,page_brief_key,
            title,meta_description,h1,body_payload,faq_payload,schema_markup_payload,
            required_link_payload,traceability_manifest,blueprint_key,qa_report_key,
            freshness_class,review_owner_role,revision_reason,revision_status)
        VALUES(p_candidate->>'revision_id',v_page.page_node_key,v_draft.page_draft_key,v_brief.page_brief_key,
            p_revision #>> '{normalized,title}',p_revision #>> '{normalized,meta_description}',
            p_revision #>> '{normalized,title}',
            jsonb_build_object('markdown',v_draft.body_markdown,
                'content_blocks',v_draft.traceability_manifest->'content_blocks',
                'claim_ledger',v_draft.traceability_manifest->'claim_ledger'),
            v_faq,v_schema,v_links,jsonb_build_object('truth_snapshot_ref',v_draft.truth_snapshot_ref,
                'page_draft_key',v_draft.page_draft_key,'traceability_manifest',v_draft.traceability_manifest),
            v_brief.blueprint_key,'draft_qa:'||v_draft.page_draft_key,'fresh','seo_editor',
            'seo_publish_gate','review_required');
        INSERT INTO site.cms_pages(page_node_key,scope_signature,canonical_url_path,locale_code,
            page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status)
        VALUES(v_page.page_node_key,v_page.scope_signature,v_page.canonical_url_path,
            p_revision #>> '{normalized,draft,locale}',v_page.page_type_key,v_page.dominant_intent,
            COALESCE(v_cms.cms_document_id,p_document_id),p_candidate->>'revision_id','review_required')
        ON CONFLICT(page_node_key) DO UPDATE SET
            current_revision_id=CASE WHEN site.cms_pages.current_status='published'
                THEN site.cms_pages.current_revision_id ELSE EXCLUDED.current_revision_id END,
            current_status=CASE WHEN site.cms_pages.current_status='published'
                THEN 'published' ELSE EXCLUDED.current_status END;
        UPDATE site.page_nodes SET lifecycle_state='review_required',updated_at=clock_timestamp()
            WHERE page_node_key=v_page.page_node_key AND lifecycle_state<>'published';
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
          AND t.queue_state IN ('open','in_review','reopened','resolved'))
    THEN RAISE EXCEPTION 'CMS review request already exists for revision' USING ERRCODE='AV001'; END IF;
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
REVOKE ALL ON FUNCTION pipeline.record_cms_review_request_v1(TEXT,TEXT,TEXT,JSONB,JSONB,JSONB,TEXT) FROM PUBLIC;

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
       OR p_queue_state IS DISTINCT FROM (CASE WHEN v_decision->>'decision'='approved'
            THEN 'resolved' ELSE 'reopened' END)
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
    -- An already approved but not yet published revision may be reopened
    -- or blocked by an independently authorized editor. It must not be
    -- approved twice as a new decision without first reopening the task.
    IF NOT FOUND OR NOT (v_task IN ('open','in_review','reopened')
         OR (v_task='resolved' AND v_decision->>'decision' IN ('blocked','reopened')))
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
       OR latest.decision_payload->>'source' IS DISTINCT FROM p_receipt #>> '{checked,decision,source}'
       OR latest.decision_payload->>'native_review_request_key' IS DISTINCT FROM v_request
       OR latest.decision_payload->>'revision_hash' IS DISTINCT FROM v_candidate->>'revision_hash'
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
