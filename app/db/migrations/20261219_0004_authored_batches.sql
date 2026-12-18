-- Batch receipts are durable even for excluded and stale items. The
-- authoritative revision and all publishing prerequisites stay in the CMS.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE site.cms_batch_items_v2 (
    site_context text NOT NULL,
    batch_id text NOT NULL CHECK(octet_length(batch_id) BETWEEN 1 AND 128),
    page_key text NOT NULL REFERENCES site.page_nodes(page_node_key),
    item_sha256 text NOT NULL CHECK(item_sha256 ~ '^[0-9a-f]{64}$'),
    revision_id text UNIQUE,
    context jsonb NOT NULL,
    outcome jsonb NOT NULL,
    run_id uuid NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance text NOT NULL,
    dispatch_key text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (site_context,batch_id,page_key),
    FOREIGN KEY (page_key,revision_id) REFERENCES site.cms_page_revisions(page_node_key,revision_id),
    CHECK ((outcome->>'outcome'='saved')=(revision_id IS NOT NULL))
);
ALTER TABLE site.cms_batch_items_v2 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON site.cms_batch_items_v2 FROM PUBLIC;
CREATE FUNCTION site.guard_cms_batch_item_v2() RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Immutable batch outcome' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION site.guard_cms_batch_item_v2() FROM PUBLIC;
CREATE TRIGGER guard_cms_batch_item_v2 BEFORE UPDATE OR DELETE ON site.cms_batch_items_v2
    FOR EACH ROW EXECUTE FUNCTION site.guard_cms_batch_item_v2();

-- Shared body of the existing media-aware CMS writer. Only the two
-- policy-checked entry points below may call this invoker function.
CREATE FUNCTION pipeline.persist_authored_item_v2(
    p_run UUID,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,
    p_prepare BOOLEAN,p_content JSONB)
RETURNS JSONB LANGUAGE plpgsql
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_body JSONB;v_base TEXT;v_reason TEXT;
    v_scope RECORD;v_node site.page_nodes%ROWTYPE;v_cms site.cms_pages%ROWTYPE;
    v_old site.cms_page_revisions%ROWTYPE;v_latest site.cms_page_revisions%ROWTYPE;
    v_number BIGINT;v_id TEXT;v_hash TEXT;v_actor TEXT;v_evidence JSONB;v_media JSONB;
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
    -- Resolve only independently registered, currently eligible site media.
    -- Pin the metadata revision alongside the existing exact byte identity.
    v_media:=pipeline.resolve_cms_media_bindings_v1(v_body,v_site,v_tenant);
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
        authored_instance,authored_dispatch_key,authored_input_sha256,media_bindings)
    VALUES(v_id,v_key,v_body->>'title',coalesce(v_body->>'meta_description',''),
        v_body->>'title',v_body,'draft','unknown',v_reason,1,
        v_number,v_base,v_actor,p_run,p_instance,p_dispatch,v_hash,v_media);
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
REVOKE ALL ON FUNCTION pipeline.persist_authored_item_v2(uuid,bytea,text,text,boolean,jsonb) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.commit_cms_content_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,
    p_prepare BOOLEAN,p_content JSONB)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site text:='site|'||(convert_from(p_input,'UTF8')::jsonb#>>'{page,site_key}');
BEGIN
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.commit','postgres_store','postgres.cms.content.commit','cms.content.commit_request');
    RETURN pipeline.persist_authored_item_v2(p_run,p_input,p_dispatch,p_instance,p_prepare,p_content);
END;
$$;

CREATE FUNCTION pipeline.commit_cms_content_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_dispatch text,p_instance text,
    p_patches jsonb)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    tenant text:=pipeline.current_session_tenant_v1();
    subject text:='site|'||(body->>'site_key');
    batch text:=body->>'batch_id';
    items jsonb:=body->'items';
    item jsonb; change jsonb; ctx jsonb; src jsonb; k text; item_hash text;
    ordinal integer; loc text; current_id text; is_manual boolean;
    saved site.cms_batch_items_v2%ROWTYPE;
    result jsonb:='[]'; outcome jsonb; evidence jsonb; state jsonb; child text; base jsonb;
BEGIN
    IF tenant IS NULL OR body->>'tenant_id' IS DISTINCT FROM tenant
       OR coalesce(subject,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
       OR coalesce(octet_length(batch),0) NOT BETWEEN 1 AND 128
       OR jsonb_typeof(items) IS DISTINCT FROM 'array' OR jsonb_array_length(items) NOT BETWEEN 1 AND 25
       OR jsonb_array_length(items)<>(SELECT count(DISTINCT x#>>'{change,page,page_key}') FROM jsonb_array_elements(items) x)
       OR (p_patches IS NOT NULL AND jsonb_array_length(p_patches)<>jsonb_array_length(items))
    THEN RAISE EXCEPTION 'Invalid CMS batch' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,subject,
        'cms.content.commit','postgres_store','postgres.cms.content.commit_v2','cms.content.batch',2,1);

    -- Lock in page order even when two users submitted opposite item orders.
    PERFORM 1 FROM site.page_nodes WHERE page_node_key IN
        (SELECT x#>>'{change,page,page_key}' FROM jsonb_array_elements(items) x)
        ORDER BY page_node_key FOR UPDATE;
    FOR item,ordinal IN SELECT x,n::int FROM jsonb_array_elements(items) WITH ORDINALITY t(x,n)
    LOOP
        change:=item->'change'; k:=change#>>'{page,page_key}'; ctx:=item->'context'; src:=ctx->'original';
        SELECT locale INTO loc FROM pipeline.authored_cms_page_scope_v1(subject,k,tenant);
        IF NOT FOUND OR change#>>'{page,tenant_id}' IS DISTINCT FROM tenant
           OR change#>>'{page,site_key}' IS DISTINCT FROM body->>'site_key'
           OR ctx->>'locale' IS DISTINCT FROM loc OR jsonb_typeof(ctx->'manual') IS DISTINCT FROM 'boolean'
        THEN RAISE EXCEPTION 'Batch page scope denied' USING ERRCODE='AV001'; END IF;
        IF src IS NOT NULL AND src<>'null'::jsonb AND NOT EXISTS(
            SELECT FROM pipeline.authored_cms_page_scope_v1(subject,src->>'page_key',tenant) s
            JOIN site.cms_page_revisions r ON r.page_node_key=src->>'page_key'
            WHERE r.revision_id=src->>'revision_id' AND r.authored_schema_revision=1 AND s.locale<>loc)
        THEN RAISE EXCEPTION 'Original unavailable' USING ERRCODE='AV001'; END IF;
        item_hash:=encode(public.digest(convert_to(item::text,'UTF8'),'sha256'),'hex');
        SELECT * INTO saved FROM site.cms_batch_items_v2
            WHERE site_context=subject AND batch_id=batch AND page_key=k;
        IF FOUND THEN
            IF saved.item_sha256<>item_hash OR (saved.run_id=p_run AND saved.instance=p_instance
              AND saved.dispatch_key<>p_dispatch)
            THEN RAISE EXCEPTION 'Changed batch item' USING ERRCODE='AV005'; END IF;
            result:=result||jsonb_build_array(CASE WHEN p_patches IS NOT NULL THEN
                jsonb_build_object('outcome',saved.outcome,'evidence',NULL,'reused',true) END);
            CONTINUE;
        END IF;

        -- V1 and legacy edits are manual unless an immutable origin says otherwise.
        SELECT r.revision_id,coalesce((b.context->>'manual')::boolean,true)
        INTO current_id,is_manual FROM site.cms_page_revisions r
        LEFT JOIN site.cms_batch_items_v2 b ON b.revision_id=r.revision_id
        WHERE r.page_node_key=k AND r.authored_schema_revision=1
        ORDER BY r.authored_number DESC LIMIT 1;
        IF NOT FOUND THEN
            SELECT current_revision_id INTO current_id FROM site.cms_pages WHERE page_node_key=k;
            is_manual:=current_id IS NOT NULL;
        END IF;
        child:=encode(public.digest(convert_to(p_dispatch||'|'||k,'UTF8'),'sha256'),'hex');
        IF p_patches IS NULL THEN
            base:=NULL;
            IF change ? 'edits' AND current_id=change->>'expected_revision_id'
               AND (NOT is_manual OR (ctx->>'manual')::boolean) THEN
                SELECT body_payload INTO base FROM site.cms_page_revisions WHERE revision_id=current_id
                    AND page_node_key=k AND authored_schema_revision=1;
            END IF;
            result:=result||jsonb_build_array(base);
            CONTINUE;
        END IF;
        evidence:=NULL;
        IF current_id IS DISTINCT FROM change->>'expected_revision_id' THEN
            outcome:=jsonb_build_object('outcome','conflict','reason','revision_changed');
        ELSIF is_manual AND NOT (ctx->>'manual')::boolean THEN
            outcome:=jsonb_build_object('outcome','excluded','reason','manual_edit');
        ELSIF change ? 'edits' AND NOT EXISTS(SELECT FROM site.cms_page_revisions
                WHERE revision_id=current_id AND page_node_key=k AND authored_schema_revision=1) THEN
            outcome:=jsonb_build_object('outcome','conflict','reason','base_unavailable');
        ELSE
            -- A stale legacy adoption cannot invalidate successful sibling items.
            BEGIN
                state:=pipeline.persist_authored_item_v2(p_run,convert_to(change::text,'UTF8'),
                    child,child,false,nullif(p_patches->(ordinal-1),'null'::jsonb));
                current_id:=state#>>'{receipt,revision_id}';
                evidence:=state->'evidence';
                outcome:=jsonb_build_object('outcome','saved','reason',change->>'reason');
            EXCEPTION WHEN SQLSTATE 'AV005' THEN
                outcome:=jsonb_build_object('outcome','conflict','reason','base_unavailable');
            END;
        END IF;
        outcome:=outcome||jsonb_build_object('page_key',k,'item_sha256',item_hash,'revision_id',current_id);
        INSERT INTO site.cms_batch_items_v2(site_context,batch_id,page_key,item_sha256,revision_id,
            context,outcome,run_id,instance,dispatch_key)
        VALUES(subject,batch,k,item_hash,CASE WHEN outcome->>'outcome'='saved' THEN current_id END,
            ctx,outcome,p_run,p_instance,p_dispatch);
        result:=result||jsonb_build_array(jsonb_build_object('outcome',outcome,'evidence',evidence,'reused',false));
    END LOOP;
    RETURN result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_cms_content_v2(uuid,text,bytea,bytea,text,text,jsonb) FROM PUBLIC;

-- Keep both legacy history functions and their wire schemas unchanged.
CREATE FUNCTION pipeline.list_cms_content_history_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;
    v_before BIGINT;v_limit INTEGER;v_entries JSONB;v_next BIGINT;v_meta JSONB;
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
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.history','postgres_store','postgres.cms.content.history','cms.content.history_request',2,1);
    PERFORM 1 FROM site.page_nodes WHERE page_node_key=v_key FOR SHARE;
    IF NOT EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant))
    THEN RAISE EXCEPTION 'CMS history page scope denied' USING ERRCODE='AV001'; END IF;
    WITH selected AS (
        SELECT r.*,(
            SELECT jsonb_build_object('batch_id',b.batch_id,'context',b.context)
            FROM site.cms_batch_items_v2 b WHERE b.revision_id=r.revision_id
        ) AS origin,row_number() OVER (ORDER BY authored_number DESC) AS position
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
        coalesce(jsonb_object_agg(revision_id,origin) FILTER (WHERE position<=v_limit AND origin IS NOT NULL),'{}'),
        CASE WHEN count(*)>v_limit THEN min(authored_number) FILTER (WHERE position<=v_limit) END
    INTO v_entries,v_meta,v_next FROM selected;
    RETURN jsonb_build_object('origins',v_meta,'history',jsonb_build_object('page',v_page,'entries',v_entries,'next_before_number',v_next,
        'legacy_history',EXISTS(SELECT 1 FROM site.cms_page_revisions
            WHERE page_node_key=v_key AND authored_schema_revision IS NULL)
            OR EXISTS(SELECT 1 FROM site.page_drafts WHERE page_node_key=v_key)));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.list_cms_content_history_v2(uuid,text,bytea,bytea,text) FROM PUBLIC;

ALTER TABLE site.cms_publish_events ADD COLUMN review_context jsonb;
CREATE FUNCTION pipeline.apply_cms_review_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,p_mode text)
RETURNS JSONB LANGUAGE plpgsql
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_id TEXT;v_action TEXT;
    v_expected BIGINT;v_current BIGINT;v_reason TEXT;v_hash TEXT;v_actor TEXT;
    v_scope RECORD;v_row site.cms_page_revisions%ROWTYPE;v_previous site.cms_publish_events%ROWTYPE;
    v_status TEXT;v_event TEXT;v_decision TEXT;v_result JSONB;v_details jsonb;v_raw jsonb;v_causal text;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 16384
    THEN RAISE EXCEPTION 'CMS review input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_page:=v_input->'page';v_site:='site|'||(v_page->>'site_key');v_key:=v_page->>'page_key';
    v_raw:=v_input;
    IF p_mode='request' THEN
        v_causal:='cms.content.request_review@1';
        PERFORM pipeline.require_site_architect_single_external_v2(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
            'cms.content.request_review','postgres_store','postgres.cms.content.request_review','cms.content.assessment',1,1);
        v_details:=jsonb_build_object('authorized_role','requester','assessment_refs',v_input->'assessment_refs',
            'comments',v_input->'comments','previous_event',NULL);
        v_input:=(v_input-'assessment_refs'-'comments')||jsonb_build_object('action','request','expected_review_number',0);
    ELSIF p_mode='decision' THEN
        v_causal:='cms.content.review@2';
        PERFORM pipeline.require_site_architect_single_external_v2(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
            'cms.content.review','postgres_store','postgres.cms.content.review_v2','cms.content.decision',2,1);
        IF v_input->>'action'='request' OR coalesce(v_input->>'previous_event','') !~ '^[0-9a-f]{64}$'
        THEN RAISE EXCEPTION 'Missing review event' USING ERRCODE='AV001'; END IF;
        v_details:=jsonb_build_object('authorized_role','reviewer','previous_event',v_input->>'previous_event',
            'comments','[]'::jsonb,'assessment_refs','[]'::jsonb);
        v_input:=v_input-'previous_event';
    ELSE
        v_causal:='cms.content.review@1';
    END IF;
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
    IF p_mode='legacy' THEN
        PERFORM pipeline.require_site_architect_single_external_v1(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
            'cms.content.review','postgres_store','postgres.cms.content.review','cms.content.review_request');
    END IF;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT policy_principal_id INTO STRICT v_actor FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant;
    PERFORM 1 FROM site.page_nodes WHERE page_node_key=v_key FOR UPDATE;
    SELECT * INTO v_scope FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant);
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS review scope denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_previous FROM site.cms_publish_events WHERE event_key=p_dispatch;
    IF FOUND THEN
        IF v_previous.review_context IS DISTINCT FROM v_details OR v_previous.payload_version<>'cms_authored_review@1'
           OR v_previous.page_node_key<>v_key OR v_previous.revision_id IS DISTINCT FROM v_id
           OR v_previous.event_payload->'request' IS DISTINCT FROM v_input
           OR v_previous.event_payload->>'input_sha256' IS DISTINCT FROM v_hash
           OR v_previous.event_payload->>'principal' IS DISTINCT FROM v_actor
        THEN RAISE EXCEPTION 'CMS review receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN CASE WHEN p_mode='legacy' THEN v_previous.event_payload ELSE
            jsonb_build_object('receipt',v_previous.event_payload,'context',v_details) END;
    END IF;
    SELECT * INTO v_row FROM site.cms_page_revisions
        WHERE page_node_key=v_key AND authored_schema_revision=1
        ORDER BY authored_number DESC LIMIT 1 FOR UPDATE;
    IF NOT FOUND OR v_row.revision_id<>v_id
    THEN RAISE EXCEPTION 'CMS review revision stale' USING ERRCODE='AV005'; END IF;
    SELECT coalesce(max((event_payload->>'review_number')::bigint),0) INTO v_current
        FROM site.cms_publish_events WHERE revision_id=v_id AND payload_version='cms_authored_review@1';
    IF v_expected<>v_current THEN RAISE EXCEPTION 'CMS review sequence stale' USING ERRCODE='AV005'; END IF;
    -- A legacy grant must not implicitly grant the new decision authority.
    IF p_mode='legacy' AND (EXISTS(SELECT FROM site.cms_batch_items_v2 WHERE revision_id=v_id)
        OR EXISTS(SELECT FROM site.cms_publish_events WHERE revision_id=v_id AND review_context IS NOT NULL))
    THEN RAISE EXCEPTION 'Split review authority required' USING ERRCODE='AV001'; END IF;
    IF p_mode='decision' AND NOT EXISTS(
        SELECT FROM site.cms_publish_events WHERE event_key=v_raw->>'previous_event'
            AND page_node_key=v_key AND revision_id=v_id AND payload_version='cms_authored_review@1'
            AND (event_payload->>'review_number')::bigint=v_current
            AND event_payload->>'revision_input_sha256'=v_row.authored_input_sha256)
    THEN RAISE EXCEPTION 'Decision predecessor changed' USING ERRCODE='AV005'; END IF;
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
        revision_id,actor_role,causal_step,payload_version,event_payload,review_context)
    VALUES(p_dispatch,v_event,v_key,v_scope.scope_signature,v_id,'authored_editor',
        v_causal,'cms_authored_review@1',v_result,v_details);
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
    RETURN CASE WHEN p_mode='legacy' THEN v_result ELSE
        jsonb_build_object('receipt',v_result,'context',v_details) END;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.apply_cms_review_v2(uuid,text,bytea,bytea,text,text,text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.review_cms_content_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
    SELECT pipeline.apply_cms_review_v2($1,$2,$3,$4,$5,$6,'legacy')
$$;
REVOKE ALL ON FUNCTION pipeline.review_cms_content_v1(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.request_cms_review_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
    SELECT pipeline.apply_cms_review_v2($1,$2,$3,$4,$5,$6,'request')
$$;
REVOKE ALL ON FUNCTION pipeline.request_cms_review_v1(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.review_cms_content_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
    SELECT pipeline.apply_cms_review_v2($1,$2,$3,$4,$5,$6,'decision')
$$;
REVOKE ALL ON FUNCTION pipeline.review_cms_content_v2(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.list_cms_content_review_history_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_page JSONB;v_site TEXT;v_key TEXT;v_id TEXT;v_hash TEXT;
    v_before BIGINT;v_limit INTEGER;v_entries JSONB;v_next BIGINT;v_meta JSONB;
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
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,
        'cms.content.review_history','postgres_store','postgres.cms.content.review_history','cms.content.review_history_request',2,1);
    PERFORM 1 FROM site.page_nodes WHERE page_node_key=v_key FOR SHARE;
    IF NOT EXISTS(SELECT 1 FROM pipeline.authored_cms_page_scope_v1(v_site,v_key,v_tenant))
    THEN RAISE EXCEPTION 'CMS review history scope denied' USING ERRCODE='AV001'; END IF;
    SELECT authored_input_sha256 INTO v_hash FROM site.cms_page_revisions
        WHERE page_node_key=v_key AND revision_id=v_id AND authored_schema_revision=1;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS review history revision unavailable' USING ERRCODE='AV005'; END IF;
    WITH selected AS (
        SELECT review_context,event_payload,occurred_at,(event_payload->>'review_number')::bigint AS n
        FROM site.cms_publish_events WHERE page_node_key=v_key AND revision_id=v_id
          AND payload_version='cms_authored_review@1'
          AND (v_before IS NULL OR (event_payload->>'review_number')::bigint<v_before)
        ORDER BY n DESC LIMIT v_limit+1
    ), visible AS (SELECT * FROM selected ORDER BY n DESC LIMIT v_limit)
    SELECT coalesce((SELECT jsonb_agg(jsonb_build_object('receipt',event_payload,
        'occurred_at_utc_seconds',floor(extract(epoch FROM occurred_at))::bigint) ORDER BY n DESC)
        FROM visible),'[]'::jsonb),
        coalesce((SELECT jsonb_object_agg(event_payload->>'dispatch_key',review_context)
            FROM visible WHERE review_context IS NOT NULL),'{}'),
        CASE WHEN (SELECT count(*) FROM selected)>v_limit THEN (SELECT min(n) FROM visible) END
    INTO v_entries,v_meta,v_next;
    RETURN jsonb_build_object('contexts',v_meta,'history',jsonb_build_object('page',v_page,'revision_id',v_id,'revision_input_sha256',v_hash,
        'entries',v_entries,'next_before_number',v_next));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.list_cms_content_review_history_v2(uuid,text,bytea,bytea,text) FROM PUBLIC;

-- Resolve both references under one authorized site read. The pure Rust
-- comparator consumes these snapshots locally. Only the diff leaves the owner.
CREATE FUNCTION pipeline.compare_saved_content_v1(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_instance text)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    tenant text:=pipeline.current_session_tenant_v1();
    subject text:='site|'||(body->>'site_key');
    pair jsonb;
BEGIN
    IF tenant IS NULL OR body->>'tenant_id' IS DISTINCT FROM tenant
       OR coalesce(subject,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
    THEN RAISE EXCEPTION 'Invalid comparison scope' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,subject,
        'cms.content.compare_saved','postgres_store','postgres.cms.content.compare_saved','cms.content.saved_pair',1,1);
    SELECT jsonb_object_agg(side,jsonb_build_object(
        'revision',jsonb_build_object('page',jsonb_build_object('tenant_id',tenant,'site_key',body->>'site_key',
            'page_key',r.page_node_key),'content',r.body_payload)||common.fields,
        'history',jsonb_build_object('title',r.title,'status',r.revision_status,
            'created_at_utc_seconds',floor(extract(epoch FROM r.created_at))::bigint)||common.fields,
        'origin',CASE WHEN b.batch_id IS NOT NULL THEN jsonb_build_object('batch_id',b.batch_id,'context',b.context) END))
    INTO pair FROM (VALUES ('from'),('to')) sides(side)
    JOIN site.cms_page_revisions r ON r.page_node_key=body->side->>'page_key'
        AND r.revision_id=body->side->>'revision_id' AND r.authored_schema_revision=1
    LEFT JOIN site.cms_batch_items_v2 b ON b.revision_id=r.revision_id
    CROSS JOIN LATERAL (SELECT jsonb_build_object('revision_id',r.revision_id,'number',r.authored_number,
        'base_revision_id',r.authored_base_revision_id,'principal',r.authored_principal,'reason',r.revision_reason,
        'dispatch_key',r.authored_dispatch_key,'input_sha256',r.authored_input_sha256) AS fields) common
    WHERE EXISTS(SELECT FROM pipeline.authored_cms_page_scope_v1(subject,r.page_node_key,tenant));
    IF (pair ?& ARRAY['from','to']) IS NOT TRUE
    THEN RAISE EXCEPTION 'Comparison unavailable' USING ERRCODE='AV001'; END IF;
    RETURN pair;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.compare_saved_content_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;
COMMIT;
