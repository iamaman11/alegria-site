-- Authoring is another origin of the existing canonical CMS revision.
-- Historical editorial rows retain their brief/draft/blueprint links.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE site.cms_page_revisions
    ALTER COLUMN page_draft_key DROP NOT NULL,
    ALTER COLUMN page_brief_key DROP NOT NULL,
    ALTER COLUMN blueprint_key DROP NOT NULL,
    ADD COLUMN authored_schema_revision SMALLINT,
    ADD COLUMN authored_number BIGINT,
    ADD COLUMN authored_base_revision_id TEXT,
    ADD COLUMN authored_principal TEXT,
    ADD COLUMN authored_run_id UUID REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    ADD COLUMN authored_instance TEXT,
    ADD COLUMN authored_dispatch_key TEXT,
    ADD COLUMN authored_input_sha256 TEXT,
    ADD CONSTRAINT cms_revision_page_identity_v1 UNIQUE(page_node_key,revision_id),
    ADD CONSTRAINT cms_authored_base_page_v1 FOREIGN KEY(page_node_key,authored_base_revision_id)
        REFERENCES site.cms_page_revisions(page_node_key,revision_id),
    ADD CONSTRAINT cms_revision_origin_v1 CHECK((
        (authored_schema_revision IS NULL
          AND page_draft_key IS NOT NULL AND page_brief_key IS NOT NULL AND blueprint_key IS NOT NULL
          AND authored_number IS NULL AND authored_base_revision_id IS NULL
          AND authored_principal IS NULL AND authored_run_id IS NULL AND authored_instance IS NULL
          AND authored_dispatch_key IS NULL AND authored_input_sha256 IS NULL)
        OR
        (authored_schema_revision=1
          AND page_draft_key IS NULL AND page_brief_key IS NULL AND blueprint_key IS NULL
          AND authored_number>0
          AND (authored_number=1 OR authored_base_revision_id IS NOT NULL)
          AND authored_base_revision_id IS DISTINCT FROM revision_id
          AND octet_length(authored_principal) BETWEEN 1 AND 256
          AND authored_run_id IS NOT NULL
          AND octet_length(authored_instance) BETWEEN 1 AND 128
          AND authored_dispatch_key COLLATE "C" ~ '^[0-9a-f]{64}$'
          AND authored_input_sha256 COLLATE "C" ~ '^[0-9a-f]{64}$'
          AND jsonb_typeof(body_payload)='object'
          AND jsonb_typeof(body_payload->'blocks')='array'
          AND jsonb_typeof(body_payload->'title')='string'
          AND title=body_payload->>'title'
          AND meta_description=coalesce(body_payload->>'meta_description','')
          AND octet_length(revision_reason) BETWEEN 1 AND 2048)
    ) IS TRUE);
CREATE UNIQUE INDEX cms_authored_revision_number_v1
    ON site.cms_page_revisions(page_node_key,authored_number DESC)
    WHERE authored_schema_revision IS NOT NULL;
CREATE UNIQUE INDEX cms_authored_dispatch_v1
    ON site.cms_page_revisions(authored_run_id,authored_instance)
    WHERE authored_schema_revision IS NOT NULL;

-- Only lifecycle metadata may change after an authored content snapshot
-- has been saved. A status transition is not a content update.
CREATE FUNCTION pipeline.guard_authored_cms_revision_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='DELETE' THEN
        IF OLD.authored_schema_revision IS NOT NULL THEN
            RAISE EXCEPTION 'authored CMS revision is immutable' USING ERRCODE='AV001';
        END IF;
        RETURN OLD;
    END IF;
    IF OLD.authored_schema_revision IS DISTINCT FROM NEW.authored_schema_revision
       OR (OLD.authored_schema_revision IS NOT NULL AND
         (to_jsonb(OLD)-ARRAY['revision_status','freshness_class','publish_notes','updated_at'])
         IS DISTINCT FROM
         (to_jsonb(NEW)-ARRAY['revision_status','freshness_class','publish_notes','updated_at']))
    THEN RAISE EXCEPTION 'authored CMS revision is immutable' USING ERRCODE='AV001'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_authored_cms_revision_v1() FROM PUBLIC;
CREATE TRIGGER guard_authored_cms_revision_v1
    BEFORE UPDATE OR DELETE ON site.cms_page_revisions
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_authored_cms_revision_v1();

-- Shared exact page lookup, not a new identity registry.
CREATE FUNCTION pipeline.authored_cms_page_scope_v1(p_site TEXT,p_page TEXT,p_tenant TEXT)
RETURNS TABLE(scope_signature TEXT,locale TEXT,context_key TEXT)
LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT s.scope_signature,s.locale,s.context_key
    FROM site.page_nodes n JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
    JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key AND o.tenant_id=p_tenant
    JOIN pipeline.tenant_context_ownership so ON so.context_key=p_site AND so.tenant_id=p_tenant
    WHERE n.page_node_key=p_page AND s.subject_kind='topic' AND 'site|'||s.site_key=p_site
      AND s.status='active' AND n.lifecycle_state<>'deprecated'
      AND EXISTS(SELECT 1 FROM site.site_topic_revisions_v1 t
          WHERE t.site_context=p_site AND t.topic_context=s.context_key)
      AND EXISTS(SELECT 1 FROM site.site_project_revisions_v1 pr WHERE pr.site_context=p_site)
$$;
REVOKE ALL ON FUNCTION pipeline.authored_cms_page_scope_v1(text,text,text) FROM PUBLIC;

-- Material is transient in the owner transaction, never another CMS registry.
CREATE FUNCTION pipeline.resolve_cms_content_evidence_v1(
    v_body JSONB,v_site TEXT,v_tenant TEXT,v_current BOOLEAN)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_ref JSONB;v_context TEXT;v_scope JSONB;v_material JSONB;
    v_result JSONB:='[]'::jsonb;v_count INTEGER:=0;
BEGIN
    FOR v_ref IN
        SELECT DISTINCT ref FROM (
            SELECT e.ref FROM jsonb_array_elements(v_body->'blocks') b
                CROSS JOIN LATERAL jsonb_array_elements(coalesce(b->'evidence','[]'::jsonb)) e(ref)
            UNION ALL
            SELECT b#>'{body,source}' FROM jsonb_array_elements(v_body->'blocks') b
                WHERE b#>>'{body,kind}'='quote'
        ) refs
    LOOP
        v_count:=v_count+1;
        IF v_count>16 THEN RAISE EXCEPTION 'CMS evidence limit exceeded' USING ERRCODE='AV004'; END IF;
        v_context:=v_ref->>'context_key';
        SELECT jsonb_build_object('tenant_id',v_tenant,'site_key',split_part(t.site_context,'|',2),
            'topic_key',split_part(t.topic_context,'|',3)) INTO v_scope
        FROM site.site_topic_revisions_v1 t
        JOIN pipeline.tenant_context_ownership o ON o.context_key=t.topic_context AND o.tenant_id=v_tenant
        WHERE t.site_context=v_site AND t.topic_context=v_context
        ORDER BY t.revision DESC LIMIT 1;
        IF v_scope IS NULL THEN RAISE EXCEPTION 'CMS evidence outside registered site' USING ERRCODE='AV001'; END IF;
        IF v_ref->>'kind'='knowledge' THEN
            IF coalesce(v_ref->>'revision','') !~ '^[1-9][0-9]{0,18}$'
               OR (v_ref->>'revision')::numeric>9223372036854775807
            THEN RAISE EXCEPTION 'CMS knowledge revision invalid' USING ERRCODE='AV001'; END IF;
            v_material:=pipeline.resolve_verified_knowledge_read_v1(v_context,v_tenant,
                v_ref->>'claim_key',CASE WHEN v_current THEN 'current' ELSE 'exact' END,
                (v_ref->>'revision')::bigint);
        ELSIF v_ref->>'kind'='source' THEN
            -- Author-supplied snapshots also require their original admitted
            -- import receipt, not just a row with a matching key.
            IF v_ref->>'source_key' LIKE 'authored:%' AND NOT EXISTS(
                SELECT 1 FROM pipeline.authored_source_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE r.context_key=v_context AND b.tenant_id=v_tenant
                  AND r.source_key=substring(v_ref->>'source_key' FROM 10)
                  AND r.snapshot_key=v_ref->>'snapshot_ref'
                  AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant))
            THEN RAISE EXCEPTION 'CMS source import lineage unavailable' USING ERRCODE='AV001'; END IF;
            v_material:=pipeline.resolve_knowledge_source_section_v1(v_context,v_tenant,v_scope,
                jsonb_build_object('source_key',v_ref->>'source_key',
                    'snapshot_ref',v_ref->>'snapshot_ref','section_id',v_ref->>'section_id'));
        ELSE RAISE EXCEPTION 'CMS evidence kind denied' USING ERRCODE='AV001';
        END IF;
        IF v_material IS NULL THEN RAISE EXCEPTION 'CMS evidence unavailable' USING ERRCODE='AV001'; END IF;
        v_result:=v_result||jsonb_build_array(jsonb_build_object(
            'reference',v_ref,'scope',v_scope,'material',jsonb_build_object(v_ref->>'kind',v_material)));
        IF octet_length(v_result::text)>8388608 THEN
            RAISE EXCEPTION 'CMS evidence material budget exceeded' USING ERRCODE='AV004';
        END IF;
    END LOOP;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_cms_content_evidence_v1(jsonb,text,text,boolean) FROM PUBLIC;

-- Typed owner validates the exact reconstructed evidence before committing its transaction.
CREATE FUNCTION pipeline.commit_cms_content_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,
    p_prepare BOOLEAN,p_content JSONB)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_body JSONB;v_base TEXT;v_reason TEXT;
    v_scope RECORD;v_node site.page_nodes%ROWTYPE;v_cms site.cms_pages%ROWTYPE;
    v_old site.cms_page_revisions%ROWTYPE;v_latest site.cms_page_revisions%ROWTYPE;
    v_number BIGINT;v_id TEXT;v_hash TEXT;v_actor TEXT;v_evidence JSONB;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 393216
    THEN RAISE EXCEPTION 'CMS content input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    v_body:=v_input->'content';v_base:=v_input->>'expected_revision_id';v_reason:=v_input->>'reason';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR p_prepare IS NULL
       OR (v_input ? 'content')=(v_input ? 'edits')
       OR (v_input ? 'edits' AND (v_base IS NULL
           OR jsonb_typeof(v_input->'edits') IS DISTINCT FROM 'array'))
       OR (v_input ? 'content' AND (p_prepare OR p_content IS NOT NULL))
       OR jsonb_typeof(v_input->'reason') IS DISTINCT FROM 'string'
       OR coalesce(octet_length(v_reason),0) NOT BETWEEN 1 AND 2048
       OR (v_input ? 'expected_revision_id'
           AND NOT coalesce(jsonb_typeof(v_input->'expected_revision_id') IN ('null','string'),FALSE))
    THEN RAISE EXCEPTION 'CMS content shape denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.commit','postgres_store','postgres.cms.content.commit','cms.content.commit_request');
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT policy_principal_id INTO STRICT v_actor FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant;
    -- The page lock serializes native edits with other page mutations.
    SELECT * INTO v_node FROM site.page_nodes WHERE page_node_key=v_key FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS page unavailable' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_scope FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant);
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS page scope denied' USING ERRCODE='AV001'; END IF;
    -- The trusted typed owner prepares only the exact immutable base, then
    -- materializes edits in Rust within this same locked transaction.
    IF p_prepare THEN
        IF NOT (v_input ? 'edits') OR p_content IS NOT NULL
           OR jsonb_array_length(v_input->'edits') NOT BETWEEN 1 AND 64
        THEN RAISE EXCEPTION 'CMS patch prepare denied' USING ERRCODE='AV001'; END IF;
        SELECT body_payload INTO v_body FROM site.cms_page_revisions
            WHERE page_node_key=v_key AND revision_id=v_base AND authored_schema_revision=1;
        IF NOT FOUND THEN RAISE EXCEPTION 'CMS patch base unavailable' USING ERRCODE='AV005'; END IF;
        RETURN v_body;
    END IF;
    IF v_input ? 'edits' THEN
        IF p_content IS NULL THEN RAISE EXCEPTION 'CMS patch material missing' USING ERRCODE='AV001'; END IF;
        v_body:=p_content;
    END IF;
    IF jsonb_typeof(v_body) IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_body->'title') IS DISTINCT FROM 'string'
       OR coalesce(octet_length(v_body->>'title'),0) NOT BETWEEN 1 AND 4096
       OR jsonb_typeof(v_body->'blocks') IS DISTINCT FROM 'array'
       OR octet_length(v_body::text)>524288
    THEN RAISE EXCEPTION 'CMS snapshot denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(v_body->'blocks')>128
    THEN RAISE EXCEPTION 'CMS block limit exceeded' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_old FROM site.cms_page_revisions
        WHERE authored_run_id=p_run AND authored_instance=p_instance;
    IF FOUND THEN
        IF v_old.page_node_key<>v_key OR v_old.authored_input_sha256<>v_hash
           OR v_old.authored_dispatch_key<>p_dispatch OR v_old.authored_principal<>v_actor
           OR v_old.body_payload IS DISTINCT FROM v_body
        THEN RAISE EXCEPTION 'CMS content receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN jsonb_build_object('receipt',jsonb_build_object('page',v_page,'revision_id',v_old.revision_id,
            'number',v_old.authored_number,'base_revision_id',v_old.authored_base_revision_id,
            'principal',v_old.authored_principal,'reason',v_old.revision_reason,
            'content',v_old.body_payload,'dispatch_key',p_dispatch,'input_sha256',v_hash),
            'evidence',pipeline.resolve_cms_content_evidence_v1(v_old.body_payload,v_site,v_tenant,FALSE));
    END IF;
    SELECT * INTO v_cms FROM site.cms_pages WHERE page_node_key=v_key FOR UPDATE;
    IF FOUND AND (v_cms.scope_signature<>v_scope.scope_signature OR v_cms.locale_code<>v_scope.locale)
    THEN RAISE EXCEPTION 'CMS stored page identity denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_latest FROM site.cms_page_revisions WHERE page_node_key=v_key
        AND authored_schema_revision=1 ORDER BY authored_number DESC LIMIT 1;
    IF v_latest.revision_id IS NULL AND (
        v_cms.current_revision_id IS NOT NULL
        OR EXISTS(SELECT 1 FROM site.cms_page_revisions WHERE page_node_key=v_key)
        OR EXISTS(SELECT 1 FROM site.page_drafts WHERE page_node_key=v_key))
    THEN
        -- Explicit replacement of the actual existing CMS revision, not an
        -- automatic Markdown conversion or inferred approval. Keep the
        -- old row, its draft/brief links and any public pointer unchanged.
        IF NOT (v_input ? 'content') OR v_base IS NULL
           OR v_cms.current_revision_id IS DISTINCT FROM v_base
        THEN RAISE EXCEPTION 'explicit legacy CMS adoption required' USING ERRCODE='AV005'; END IF;
        PERFORM 1 FROM site.cms_page_revisions WHERE page_node_key=v_key
            AND revision_id=v_base AND authored_schema_revision IS NULL FOR SHARE;
        IF NOT FOUND THEN RAISE EXCEPTION 'legacy CMS revision unavailable' USING ERRCODE='AV005'; END IF;
    ELSIF v_latest.revision_id IS DISTINCT FROM v_base THEN
        RAISE EXCEPTION 'CMS working revision changed' USING ERRCODE='AV005';
    END IF;
    -- Native page links resolve against actual registered pages in this site.
    -- Media owner validation is not yet installed.
    IF jsonb_path_exists(v_body,'$.blocks[*].body ? (@.kind == "media")')
       OR jsonb_path_exists(v_body,'$.blocks[*].body.cards[*].media ? (@ != null)')
    THEN RAISE EXCEPTION 'CMS media resolution not installed' USING ERRCODE='AV001'; END IF;
    v_evidence:=pipeline.resolve_cms_content_evidence_v1(v_body,v_site,v_tenant,FALSE);
    IF EXISTS(
        SELECT 1 FROM jsonb_path_query(v_body,'lax $.blocks[*].body.** ? (@.kind == "page")') target
        WHERE NOT EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(
            v_site,target->>'page_key',v_tenant))
    ) THEN RAISE EXCEPTION 'CMS linked page outside owned site or unavailable' USING ERRCODE='AV001'; END IF;
    v_number:=coalesce(v_latest.authored_number,0)+1;
    v_id:='cms-authored-'||encode(public.digest(convert_to(v_key||'|'||p_dispatch,'UTF8'),'sha256'),'hex');
    INSERT INTO site.cms_page_revisions(
        revision_id,page_node_key,title,meta_description,h1,body_payload,
        revision_status,freshness_class,revision_reason,authored_schema_revision,
        authored_number,authored_base_revision_id,authored_principal,authored_run_id,
        authored_instance,authored_dispatch_key,authored_input_sha256)
    VALUES(v_id,v_key,v_body->>'title',coalesce(v_body->>'meta_description',''),
        v_body->>'title',v_body,'draft','unknown',v_reason,1,
        v_number,v_base,v_actor,p_run,p_instance,p_dispatch,v_hash);
    INSERT INTO site.cms_pages(page_node_key,scope_signature,canonical_url_path,locale_code,
        page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status)
    VALUES(v_key,v_scope.scope_signature,v_node.canonical_url_path,v_scope.locale,
        v_node.page_type_key,v_node.dominant_intent,
        encode(public.digest(convert_to('cms-document|'||v_key,'UTF8'),'sha256'),'hex'),v_id,'draft_ready')
    ON CONFLICT(page_node_key) DO UPDATE SET
        current_revision_id=CASE WHEN site.cms_pages.published_at IS NOT NULL
            THEN site.cms_pages.current_revision_id ELSE EXCLUDED.current_revision_id END,
        current_status=CASE WHEN site.cms_pages.published_at IS NOT NULL
            THEN site.cms_pages.current_status ELSE 'draft_ready' END,
        updated_at=clock_timestamp();
    UPDATE site.page_nodes SET lifecycle_state='draft_ready',updated_at=clock_timestamp()
        WHERE page_node_key=v_key AND lifecycle_state<>'published'
          AND v_cms.published_at IS NULL;
    RETURN jsonb_build_object('receipt',jsonb_build_object('page',v_page,'revision_id',v_id,'number',v_number,
        'base_revision_id',v_base,'principal',v_actor,'reason',v_reason,'content',v_body,
        'dispatch_key',p_dispatch,'input_sha256',v_hash),'evidence',v_evidence);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_cms_content_v1(uuid,text,bytea,bytea,text,text,boolean,jsonb) FROM PUBLIC;

-- Independent read of exact authored content or the current working head.
-- Legacy rows are identified, not represented as invented typed blocks.
CREATE FUNCTION pipeline.read_cms_content_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_exact TEXT;
    v_latest TEXT;v_legacy TEXT;v_public TEXT;v_selection JSONB;v_review BIGINT;
    v_path TEXT;v_current_path TEXT;v_matches BIGINT;
    v_row site.cms_page_revisions%ROWTYPE;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 393216
    THEN RAISE EXCEPTION 'CMS content read denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    v_exact:=v_input->>'revision_id';v_path:=v_page->>'url_path';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR (v_key IS NULL)=(v_path IS NULL)
       OR (v_key IS NOT NULL AND octet_length(v_key) NOT BETWEEN 1 AND 128)
       OR (v_path IS NOT NULL AND (octet_length(v_path) NOT BETWEEN 1 AND 512
           OR left(v_path,1)<>'/' OR position('//' IN v_path)>0
           OR v_path ~ '[[:space:][:cntrl:]?#%]' OR position(chr(92) IN v_path)>0
           OR v_path ~ '(^|/)[.]{1,2}(/|$)'))
       OR (v_input ? 'revision_id'
           AND NOT coalesce(jsonb_typeof(v_input->'revision_id') IN ('null','string'),FALSE))
       OR (v_exact IS NOT NULL AND octet_length(v_exact) NOT BETWEEN 1 AND 128)
    THEN RAISE EXCEPTION 'CMS content selector denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.read','postgres_store','postgres.cms.content.read','cms.content.read_request');
    IF v_path IS NOT NULL THEN
        SELECT count(*),min(n.page_node_key) INTO v_matches,v_key
        FROM site.page_nodes n JOIN site.site_scopes s USING(scope_signature)
        WHERE s.subject_kind='topic' AND 'site|'||s.site_key=v_site
          AND rtrim(n.canonical_url_path,'/')=rtrim(v_path,'/')
          AND EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(v_site,n.page_node_key,v_tenant));
        IF v_matches<>1 THEN RAISE EXCEPTION 'CMS URL unavailable or ambiguous' USING ERRCODE='AV001'; END IF;
    END IF;
    -- Stabilize the observation against canonical page writes and return the
    -- stable selector. A concurrently moved URL is not silently accepted.
    SELECT canonical_url_path INTO v_current_path FROM site.page_nodes
        WHERE page_node_key=v_key FOR SHARE;
    IF NOT FOUND OR NOT EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant))
       OR (v_path IS NOT NULL AND rtrim(v_current_path,'/')<>rtrim(v_path,'/'))
    THEN RAISE EXCEPTION 'CMS page scope or URL denied' USING ERRCODE='AV001'; END IF;
    v_page:=jsonb_build_object('tenant_id',v_tenant,'site_key',v_page->>'site_key','page_key',v_key);
    SELECT revision_id INTO v_latest FROM site.cms_page_revisions
        WHERE page_node_key=v_key AND authored_schema_revision=1
        ORDER BY authored_number DESC LIMIT 1;
    SELECT c.current_revision_id INTO v_public FROM site.cms_pages c
        JOIN site.cms_page_revisions r ON r.page_node_key=c.page_node_key
            AND r.revision_id=c.current_revision_id
        WHERE c.page_node_key=v_key AND c.published_at IS NOT NULL
            AND r.revision_status='published';
    SELECT c.current_revision_id INTO v_legacy FROM site.cms_pages c
        JOIN site.cms_page_revisions r ON r.page_node_key=c.page_node_key
            AND r.revision_id=c.current_revision_id
        WHERE c.page_node_key=v_key AND r.authored_schema_revision IS NULL;
    IF coalesce(v_exact,v_latest,v_legacy) IS NOT NULL THEN
        SELECT * INTO v_row FROM site.cms_page_revisions
            WHERE page_node_key=v_key AND revision_id=coalesce(v_exact,v_latest,v_legacy);
        IF NOT FOUND THEN
            v_selection:=jsonb_build_object('kind','missing');
        ELSIF v_row.authored_schema_revision IS NULL THEN
            IF octet_length(v_row.title)>4096 OR octet_length(v_row.meta_description)>4096
               OR octet_length(coalesce(v_row.body_payload->>'markdown',''))>393216
            THEN RAISE EXCEPTION 'legacy CMS content exceeds read budget' USING ERRCODE='AV004'; END IF;
            v_selection:=jsonb_build_object('kind','legacy','revision_id',v_row.revision_id,
                'status',v_row.revision_status,'title',v_row.title,'meta_description',v_row.meta_description,
                'markdown',CASE WHEN jsonb_typeof(v_row.body_payload->'markdown')='string'
                    THEN v_row.body_payload->>'markdown' ELSE NULL END);
        ELSE
            SELECT coalesce(max((event_payload->>'review_number')::bigint),0) INTO v_review
            FROM site.cms_publish_events WHERE revision_id=v_row.revision_id
                AND payload_version='cms_authored_review@1';
            v_selection:=jsonb_build_object('kind','authored','status',v_row.revision_status,
                'review_number',v_review,
                'receipt',jsonb_build_object('page',v_page,'revision_id',v_row.revision_id,
                    'number',v_row.authored_number,'base_revision_id',v_row.authored_base_revision_id,
                    'principal',v_row.authored_principal,'reason',v_row.revision_reason,
                    'content',v_row.body_payload,'dispatch_key',v_row.authored_dispatch_key,
                    'input_sha256',v_row.authored_input_sha256));
        END IF;
    ELSIF EXISTS(SELECT 1 FROM site.cms_page_revisions WHERE page_node_key=v_key)
       OR EXISTS(SELECT 1 FROM site.page_drafts WHERE page_node_key=v_key) THEN
        v_selection:=jsonb_build_object('kind','legacy_history');
    ELSE
        v_selection:=jsonb_build_object('kind','empty');
    END IF;
    RETURN jsonb_build_object('page',v_page,'url_path',v_current_path,'latest_authored_revision_id',v_latest,
        'current_legacy_revision_id',v_legacy,'observed_published_revision_id',v_public,'selection',v_selection);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_cms_content_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

-- Compact keyset history on the same immutable snapshots. No new history table.
CREATE FUNCTION pipeline.list_cms_content_history_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;
    v_before BIGINT;v_limit INTEGER;v_entries JSONB;v_next BIGINT;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 393216
    THEN RAISE EXCEPTION 'CMS history input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
       OR jsonb_typeof(v_input->'limit') IS DISTINCT FROM 'number'
       OR coalesce(v_input->>'limit','') !~ '^[0-9]{1,2}$'
       OR (v_input->>'limit')::integer NOT BETWEEN 1 AND 50
       OR (v_input->>'before_number' IS NOT NULL AND (
           jsonb_typeof(v_input->'before_number') IS DISTINCT FROM 'number'
           OR v_input->>'before_number' !~ '^[1-9][0-9]{0,18}$'
           OR (v_input->>'before_number')::numeric>9223372036854775807))
    THEN RAISE EXCEPTION 'CMS history selector denied' USING ERRCODE='AV001'; END IF;
    v_before:=(v_input->>'before_number')::bigint;v_limit:=(v_input->>'limit')::integer;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.history','postgres_store','postgres.cms.content.history','cms.content.history_request');
    PERFORM 1 FROM site.page_nodes WHERE page_node_key=v_key FOR SHARE;
    IF NOT EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant))
    THEN RAISE EXCEPTION 'CMS history page scope denied' USING ERRCODE='AV001'; END IF;
    WITH selected AS (
        SELECT r.*,row_number() OVER (ORDER BY authored_number DESC) AS position
        FROM site.cms_page_revisions r
        WHERE page_node_key=v_key AND authored_schema_revision=1
          AND (v_before IS NULL OR authored_number<v_before)
        ORDER BY authored_number DESC LIMIT v_limit+1
    )
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'revision_id',revision_id,'number',authored_number,
        'base_revision_id',authored_base_revision_id,'principal',authored_principal,
        'reason',revision_reason,'title',title,'status',revision_status,
        'created_at_utc_seconds',floor(extract(epoch FROM created_at))::bigint,
        'dispatch_key',authored_dispatch_key,'input_sha256',authored_input_sha256)
        ORDER BY authored_number DESC) FILTER (WHERE position<=v_limit),'[]'::jsonb),
        CASE WHEN count(*)>v_limit THEN min(authored_number) FILTER (WHERE position<=v_limit) END
    INTO v_entries,v_next FROM selected;
    RETURN jsonb_build_object('page',v_page,'entries',v_entries,'next_before_number',v_next,
        'legacy_history',EXISTS(SELECT 1 FROM site.cms_page_revisions
            WHERE page_node_key=v_key AND authored_schema_revision IS NULL)
            OR EXISTS(SELECT 1 FROM site.page_drafts WHERE page_node_key=v_key));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.list_cms_content_history_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

-- Canonical CMS events are immutable receipts for authored review.
-- The existing approvals table remains a projection, never a public release permit.
CREATE FUNCTION pipeline.guard_authored_cms_review_event_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF OLD.payload_version='cms_authored_review@1' THEN
        RAISE EXCEPTION 'CMS authored review event is immutable' USING ERRCODE='AV001';
    END IF;
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    IF NEW.payload_version='cms_authored_review@1' THEN
        RAISE EXCEPTION 'CMS review event origin is immutable' USING ERRCODE='AV001';
    END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_authored_cms_review_event_v1() FROM PUBLIC;
CREATE TRIGGER guard_authored_cms_review_event_v1
    BEFORE UPDATE OR DELETE ON site.cms_publish_events
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_authored_cms_review_event_v1();
CREATE UNIQUE INDEX cms_authored_review_sequence_v1
    ON site.cms_publish_events(revision_id,((event_payload->>'review_number')::bigint))
    WHERE payload_version='cms_authored_review@1';

CREATE FUNCTION pipeline.review_cms_content_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_id TEXT;v_action TEXT;
    v_expected BIGINT;v_current BIGINT;v_reason TEXT;v_hash TEXT;v_actor TEXT;
    v_scope RECORD;v_row site.cms_page_revisions%ROWTYPE;v_previous site.cms_publish_events%ROWTYPE;
    v_status TEXT;v_event TEXT;v_decision TEXT;v_result JSONB;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 16384
    THEN RAISE EXCEPTION 'CMS review input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    v_id:=v_input->>'revision_id';v_action:=v_input->>'action';v_reason:=v_input->>'reason';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(v_id),0) NOT BETWEEN 1 AND 128
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_action,'') NOT IN ('request','approve','block','reopen')
       OR jsonb_typeof(v_input->'reason') IS DISTINCT FROM 'string'
       OR coalesce(octet_length(v_reason),0) NOT BETWEEN 1 AND 2048
       OR jsonb_typeof(v_input->'expected_review_number') IS DISTINCT FROM 'number'
       OR coalesce(v_input->>'expected_review_number','') !~ '^[0-9]{1,19}$'
       OR (v_input->>'expected_review_number')::numeric>=9223372036854775807
    THEN RAISE EXCEPTION 'CMS review shape denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_input->>'expected_review_number')::bigint;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.review','postgres_store','postgres.cms.content.review','cms.content.review_request');
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT policy_principal_id INTO STRICT v_actor FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant;
    PERFORM 1 FROM site.page_nodes WHERE page_node_key=v_key FOR UPDATE;
    SELECT * INTO v_scope FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant);
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS review scope denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_previous FROM site.cms_publish_events WHERE event_key=p_dispatch;
    IF FOUND THEN
        IF v_previous.payload_version<>'cms_authored_review@1'
           OR v_previous.page_node_key<>v_key OR v_previous.revision_id IS DISTINCT FROM v_id
           OR v_previous.event_payload->'request' IS DISTINCT FROM v_input
           OR v_previous.event_payload->>'input_sha256' IS DISTINCT FROM v_hash
           OR v_previous.event_payload->>'principal' IS DISTINCT FROM v_actor
        THEN RAISE EXCEPTION 'CMS review receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN v_previous.event_payload;
    END IF;
    SELECT * INTO v_row FROM site.cms_page_revisions
        WHERE page_node_key=v_key AND authored_schema_revision=1
        ORDER BY authored_number DESC LIMIT 1 FOR UPDATE;
    IF NOT FOUND OR v_row.revision_id<>v_id
    THEN RAISE EXCEPTION 'CMS review revision stale' USING ERRCODE='AV005'; END IF;
    SELECT coalesce(max((event_payload->>'review_number')::bigint),0) INTO v_current
        FROM site.cms_publish_events WHERE revision_id=v_id AND payload_version='cms_authored_review@1';
    IF v_expected<>v_current THEN RAISE EXCEPTION 'CMS review sequence stale' USING ERRCODE='AV005'; END IF;
    v_status:=CASE
        WHEN v_action='request' AND v_row.revision_status='draft' THEN 'review_required'
        WHEN v_action='approve' AND v_row.revision_status='review_required' THEN 'approved'
        WHEN v_action='block' AND v_row.revision_status IN ('review_required','approved') THEN 'blocked'
        WHEN v_action='reopen' AND v_row.revision_status IN ('approved','blocked') THEN 'review_required'
        ELSE NULL END;
    IF v_status IS NULL THEN RAISE EXCEPTION 'CMS review transition denied' USING ERRCODE='AV005'; END IF;
    v_result:=jsonb_build_object('request',v_input,'review_number',v_current+1,
        'previous_status',v_row.revision_status,'status',v_status,'principal',v_actor,
        'revision_input_sha256',v_row.authored_input_sha256,'dispatch_key',p_dispatch,'input_sha256',v_hash);
    v_event:=CASE v_action WHEN 'approve' THEN 'seo_page_approved'
        WHEN 'block' THEN 'seo_page_publish_blocked' ELSE 'seo_page_review_requested' END;
    INSERT INTO site.cms_publish_events(event_key,event_type,page_node_key,scope_signature,
        revision_id,actor_role,causal_step,payload_version,event_payload)
    VALUES(p_dispatch,v_event,v_key,v_scope.scope_signature,v_id,'authored_editor',
        'cms.content.review@1','cms_authored_review@1',v_result);
    IF v_action<>'request' THEN
        v_decision:=CASE v_action WHEN 'approve' THEN 'approved' WHEN 'block' THEN 'blocked' ELSE 'reopened' END;
        INSERT INTO site.cms_approval_decisions AS d(decision_key,page_node_key,revision_id,
            actor_role,decision,reason,decided_at,decision_payload)
        VALUES(p_dispatch,v_key,v_id,'authored_editor',v_decision,v_reason,clock_timestamp(),
            jsonb_build_object('review_event',p_dispatch,'principal_id',v_actor,
                'revision_input_sha256',v_row.authored_input_sha256,'editorial_only',true))
        ON CONFLICT(revision_id,actor_role,decision) DO UPDATE SET
            reason=EXCLUDED.reason,decided_at=EXCLUDED.decided_at,decision_payload=EXCLUDED.decision_payload
        WHERE d.page_node_key=EXCLUDED.page_node_key;
        IF NOT FOUND THEN RAISE EXCEPTION 'CMS review decision identity conflict' USING ERRCODE='AV003'; END IF;
    END IF;
    UPDATE site.cms_page_revisions SET revision_status=v_status,updated_at=clock_timestamp()
        WHERE revision_id=v_id;
    UPDATE site.cms_pages SET current_status=v_status,updated_at=clock_timestamp()
        WHERE page_node_key=v_key AND current_revision_id=v_id AND published_at IS NULL;
    UPDATE site.page_nodes SET lifecycle_state=v_status,updated_at=clock_timestamp()
        WHERE page_node_key=v_key AND lifecycle_state<>'published'
          AND NOT EXISTS(SELECT 1 FROM site.cms_pages WHERE page_node_key=v_key AND published_at IS NOT NULL);
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.review_cms_content_v1(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

-- Both read operations use the existing function-only reader and canonical
-- page scope. No comparison snapshot or review-history table is created.
CREATE FUNCTION pipeline.read_cms_content_comparison_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;
    v_from site.cms_page_revisions%ROWTYPE;v_to site.cms_page_revisions%ROWTYPE;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 16384
    THEN RAISE EXCEPTION 'CMS comparison input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(v_input->>'from_revision_id'),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(v_input->>'to_revision_id'),0) NOT BETWEEN 1 AND 128
    THEN RAISE EXCEPTION 'CMS comparison selector denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.compare','postgres_store','postgres.cms.content.compare','cms.content.compare_request');
    PERFORM 1 FROM site.page_nodes WHERE page_node_key=v_key FOR SHARE;
    IF NOT EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant))
    THEN RAISE EXCEPTION 'CMS comparison scope denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_from FROM site.cms_page_revisions WHERE page_node_key=v_key
        AND revision_id=v_input->>'from_revision_id' AND authored_schema_revision=1;
    SELECT * INTO v_to FROM site.cms_page_revisions WHERE page_node_key=v_key
        AND revision_id=v_input->>'to_revision_id' AND authored_schema_revision=1;
    IF v_from.revision_id IS NULL OR v_to.revision_id IS NULL
    THEN RAISE EXCEPTION 'CMS comparison revision unavailable' USING ERRCODE='AV005'; END IF;
    RETURN jsonb_build_object('request',v_input,'from_content',v_from.body_payload,'to_content',v_to.body_payload);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_cms_content_comparison_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

CREATE FUNCTION pipeline.list_cms_content_review_history_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_id TEXT;v_hash TEXT;
    v_before BIGINT;v_limit INTEGER;v_entries JSONB;v_next BIGINT;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 16384
    THEN RAISE EXCEPTION 'CMS review history input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    v_id:=v_input->>'revision_id';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(v_id),0) NOT BETWEEN 1 AND 128
       OR coalesce(v_input->>'limit','') !~ '^[0-9]{1,2}$'
       OR (v_input->>'limit')::integer NOT BETWEEN 1 AND 50
       OR (v_input->>'before_number' IS NOT NULL AND (
           v_input->>'before_number' !~ '^[1-9][0-9]{0,18}$'
           OR (v_input->>'before_number')::numeric>9223372036854775807))
    THEN RAISE EXCEPTION 'CMS review history selector denied' USING ERRCODE='AV001'; END IF;
    v_before:=(v_input->>'before_number')::bigint;v_limit:=(v_input->>'limit')::integer;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.review_history','postgres_store','postgres.cms.content.review_history','cms.content.review_history_request');
    PERFORM 1 FROM site.page_nodes WHERE page_node_key=v_key FOR SHARE;
    IF NOT EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant))
    THEN RAISE EXCEPTION 'CMS review history scope denied' USING ERRCODE='AV001'; END IF;
    SELECT authored_input_sha256 INTO v_hash FROM site.cms_page_revisions
        WHERE page_node_key=v_key AND revision_id=v_id AND authored_schema_revision=1;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS review history revision unavailable' USING ERRCODE='AV005'; END IF;
    WITH selected AS (
        SELECT event_payload,occurred_at,(event_payload->>'review_number')::bigint AS n
        FROM site.cms_publish_events WHERE page_node_key=v_key AND revision_id=v_id
          AND payload_version='cms_authored_review@1'
          AND (v_before IS NULL OR (event_payload->>'review_number')::bigint<v_before)
        ORDER BY n DESC LIMIT v_limit+1
    ), visible AS (SELECT * FROM selected ORDER BY n DESC LIMIT v_limit)
    SELECT coalesce((SELECT jsonb_agg(jsonb_build_object('receipt',event_payload,
        'occurred_at_utc_seconds',floor(extract(epoch FROM occurred_at))::bigint) ORDER BY n DESC)
        FROM visible),'[]'::jsonb),
        CASE WHEN (SELECT count(*) FROM selected)>v_limit THEN (SELECT min(n) FROM visible) END
    INTO v_entries,v_next;
    RETURN jsonb_build_object('page',v_page,'revision_id',v_id,'revision_input_sha256',v_hash,
        'entries',v_entries,'next_before_number',v_next);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.list_cms_content_review_history_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

-- Observe the exact latest approved revision and its current knowledge state.
-- Never create a release artifact or mutate editorial/public pointers here.
CREATE FUNCTION pipeline.select_cms_authored_approved_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_id TEXT;
    v_row site.cms_page_revisions%ROWTYPE;v_event site.cms_publish_events%ROWTYPE;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 16384
    THEN RAISE EXCEPTION 'CMS approved selector denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    v_id:=v_input->>'revision_id';
    IF v_page->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(octet_length(v_key),0) NOT BETWEEN 1 AND 128
       OR coalesce(octet_length(v_id),0) NOT BETWEEN 1 AND 128
    THEN RAISE EXCEPTION 'CMS approved selector shape denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.approved','postgres_store','postgres.cms.content.approved','cms.content.approved_request');
    PERFORM 1 FROM site.page_nodes WHERE page_node_key=v_key FOR SHARE;
    IF NOT EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant))
    THEN RAISE EXCEPTION 'CMS approved scope denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_row FROM site.cms_page_revisions
        WHERE page_node_key=v_key AND authored_schema_revision=1
        ORDER BY authored_number DESC LIMIT 1;
    IF NOT FOUND OR v_row.revision_id<>v_id OR v_row.revision_status<>'approved'
    THEN RAISE EXCEPTION 'CMS exact working revision not approved' USING ERRCODE='AV005'; END IF;
    SELECT * INTO v_event FROM site.cms_publish_events
        WHERE page_node_key=v_key AND revision_id=v_id AND payload_version='cms_authored_review@1'
        ORDER BY (event_payload->>'review_number')::bigint DESC LIMIT 1;
    IF NOT FOUND OR v_event.event_payload#>>'{request,action}' IS DISTINCT FROM 'approve'
       OR v_event.event_payload->>'status' IS DISTINCT FROM 'approved'
       OR v_event.event_payload->>'revision_input_sha256' IS DISTINCT FROM v_row.authored_input_sha256
       OR NOT EXISTS(SELECT 1 FROM site.cms_approval_decisions d
          WHERE d.page_node_key=v_key AND d.revision_id=v_id AND d.actor_role='authored_editor'
            AND d.decision='approved' AND d.decision_payload->>'review_event'=v_event.event_key
            AND d.decision_payload->>'principal_id'=v_event.event_payload->>'principal'
            AND d.decision_payload->>'revision_input_sha256'=v_row.authored_input_sha256)
    THEN RAISE EXCEPTION 'CMS approval receipt invalid' USING ERRCODE='AV003'; END IF;
    RETURN jsonb_build_object('revision',jsonb_build_object('page',v_page,'revision_id',v_id,
        'number',v_row.authored_number,'base_revision_id',v_row.authored_base_revision_id,
        'principal',v_row.authored_principal,'reason',v_row.revision_reason,'content',v_row.body_payload,
        'dispatch_key',v_row.authored_dispatch_key,'input_sha256',v_row.authored_input_sha256),
        'decision',v_event.event_payload,
        'evidence',pipeline.resolve_cms_content_evidence_v1(v_row.body_payload,v_site,v_tenant,TRUE));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.select_cms_authored_approved_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

COMMIT;
