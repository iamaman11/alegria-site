-- Pin the already-authored byte identity to an exact registered metadata revision.
-- The catalogue is owned by PostgreSQL; physical bytes stay with publication_runtime.
BEGIN;
SET LOCAL lock_timeout='5s';

-- A site policy names capabilities, not the number of effects in one run.
-- Keep the existing per-run dispatch limit and exact effect membership checks.
ALTER TABLE pipeline.site_architect_execution_policies_v1
    DROP CONSTRAINT site_architect_execution_policies_v1_allowed_effects_check,
    ADD CONSTRAINT site_architect_execution_policies_v1_allowed_effects_check
        CHECK(cardinality(allowed_effects) BETWEEN 1 AND 256);

ALTER TABLE site.cms_page_revisions ADD COLUMN media_bindings JSONB NOT NULL DEFAULT '[]'::jsonb
    CHECK(jsonb_typeof(media_bindings)='array');
ALTER TABLE site.site_design_revisions_v1 ADD COLUMN media_bindings JSONB NOT NULL DEFAULT '[]'::jsonb
    CHECK(jsonb_typeof(media_bindings)='array');

-- Serialize catalogue revisions with admission of references within the site.
-- Readers of a historical snapshot never acquire this lock or alter bindings.
CREATE FUNCTION pipeline.lock_media_library_site_v1(p_site TEXT)
RETURNS VOID LANGUAGE sql SET search_path=pg_catalog AS $$
    SELECT pg_advisory_xact_lock(hashtextextended('site-media-admission|'||p_site,0))
$$;
REVOKE ALL ON FUNCTION pipeline.lock_media_library_site_v1(text) FROM PUBLIC;

-- An authored statement is only a declaration of eligibility, not legal
-- certification. The release owner must recheck current rights and physical bytes.
CREATE FUNCTION pipeline.media_rights_eligible_v1(p_rights JSONB,p_utc BIGINT)
RETURNS BOOLEAN LANGUAGE sql IMMUTABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(p_utc>0 AND CASE p_rights->>'kind'
        WHEN 'owned' THEN coalesce(length(btrim(p_rights->>'evidence')),0)>0
        WHEN 'public_domain' THEN coalesce(length(btrim(p_rights->>'evidence')),0)>0
        WHEN 'licensed' THEN coalesce(length(btrim(p_rights->>'evidence')),0)>0
            AND coalesce(length(btrim(p_rights->>'license')),0)>0
            AND CASE WHEN p_rights->>'expires_at_utc_seconds' IS NULL THEN TRUE
                WHEN p_rights->>'expires_at_utc_seconds' ~ '^[1-9][0-9]{0,18}$'
                THEN (p_rights->>'expires_at_utc_seconds')::numeric>p_utc
                ELSE FALSE END
        ELSE FALSE END,FALSE)
$$;
REVOKE ALL ON FUNCTION pipeline.media_rights_eligible_v1(jsonb,bigint) FROM PUBLIC;

CREATE FUNCTION pipeline.resolve_site_media_binding_v1(
    p_site TEXT,p_tenant TEXT,p_key TEXT,p_hash TEXT,p_font BOOLEAN,p_utc BIGINT)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_binding JSONB;v_count BIGINT;v_rights JSONB;v_format TEXT;
BEGIN
    IF p_tenant IS NULL OR p_font IS NULL
       OR coalesce(octet_length(p_key),0) NOT BETWEEN 1 AND 512
       OR coalesce(p_hash,'') COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
           WHERE context_key=p_site AND tenant_id=p_tenant)
    THEN RAISE EXCEPTION 'Media binding identity denied' USING ERRCODE='AV007'; END IF;
    -- Match current records first, then rights. A second registration of the
    -- same bytes must not silently select a more permissive rights statement.
    WITH latest AS (
        SELECT DISTINCT ON (asset_key) r.* FROM site.media_library_revisions_v1 r
        WHERE site_context=p_site ORDER BY asset_key,revision DESC
    ), objects AS (
        SELECT r.asset_key,r.revision,r.receipt#>'{asset,draft,rights}' AS rights,
            'original'::text AS variant,r.receipt#>'{asset,original,manifest}' AS manifest FROM latest r
        UNION ALL
        SELECT r.asset_key,r.revision,r.receipt#>'{asset,draft,rights}',v.key,v.value->'manifest'
        FROM latest r CROSS JOIN LATERAL jsonb_each(r.receipt#>'{asset,variants}') v
    ), matches AS (
        SELECT * FROM objects WHERE manifest->>'storage_key'=p_key
            AND manifest#>>'{inspection,content_hash}'=p_hash
    )
    SELECT count(*), (jsonb_agg(jsonb_build_object('asset_key',asset_key,'revision',revision,
        'variant',variant,'storage_key',p_key,'content_hash',p_hash)))->0,
        (jsonb_agg(rights))->0, min(manifest#>>'{inspection,format}')
    INTO v_count,v_binding,v_rights,v_format FROM matches;
    IF v_count<>1 OR NOT pipeline.media_rights_eligible_v1(v_rights,p_utc)
       OR (p_font AND v_format NOT IN ('woff','woff2'))
       OR (NOT p_font AND v_format NOT IN ('png','jpeg','gif','webp','avif','pdf','wave','ogg','iso_base_media'))
       OR v_format IS NULL
    THEN RAISE EXCEPTION 'Media binding unavailable, ambiguous, format or rights denied' USING ERRCODE='AV007'; END IF;
    RETURN v_binding;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_site_media_binding_v1(text,text,text,text,boolean,bigint) FROM PUBLIC;

CREATE FUNCTION pipeline.resolve_cms_media_bindings_v1(p_content JSONB,p_site TEXT,p_tenant TEXT)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_ref JSONB;v_bindings JSONB:='[]'::jsonb;
    v_now BIGINT:=floor(extract(epoch FROM statement_timestamp()))::bigint;
BEGIN
    PERFORM pipeline.lock_media_library_site_v1(p_site);
    FOR v_ref IN
        SELECT DISTINCT ref FROM (
            SELECT b#>'{body,media}' AS ref FROM jsonb_array_elements(p_content->'blocks') b
                WHERE b#>>'{body,kind}'='media'
            UNION ALL
            SELECT card->'media' FROM jsonb_array_elements(p_content->'blocks') b
                CROSS JOIN LATERAL jsonb_array_elements(
                    CASE WHEN b#>>'{body,kind}'='cards' THEN b#>'{body,cards}' ELSE '[]'::jsonb END) card
                WHERE card->'media' IS NOT NULL AND card->'media'<>'null'::jsonb
        ) refs
        ORDER BY ref
    LOOP
        IF jsonb_array_length(v_bindings)>=256
        THEN RAISE EXCEPTION 'CMS media binding count exceeded' USING ERRCODE='AV004'; END IF;
        v_bindings:=v_bindings||jsonb_build_array(pipeline.resolve_site_media_binding_v1(
            p_site,p_tenant,v_ref->>'storage_key',v_ref->>'content_hash',FALSE,v_now));
    END LOOP;
    RETURN v_bindings;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_cms_media_bindings_v1(jsonb,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.resolve_design_media_bindings_v1(p_design JSONB,p_site TEXT,p_tenant TEXT)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_font RECORD;v_bindings JSONB:='[]'::jsonb;
    v_now BIGINT:=floor(extract(epoch FROM statement_timestamp()))::bigint;
BEGIN
    PERFORM pipeline.lock_media_library_site_v1(p_site);
    FOR v_font IN SELECT key,value FROM jsonb_each(p_design->'fonts') ORDER BY key COLLATE "C" LOOP
        IF v_font.value->>'kind'='asset' THEN
            v_bindings:=v_bindings||jsonb_build_array(pipeline.resolve_site_media_binding_v1(
                p_site,p_tenant,v_font.value->>'storage_key',v_font.value->>'content_hash',TRUE,v_now)
                ||jsonb_build_object('font',v_font.key));
        ELSIF v_font.value->>'kind' IS DISTINCT FROM 'system' THEN
            RAISE EXCEPTION 'Design font kind denied' USING ERRCODE='AV007';
        END IF;
    END LOOP;
    RETURN v_bindings;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_design_media_bindings_v1(jsonb,text,text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.commit_cms_content_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,
    p_prepare BOOLEAN,p_content JSONB)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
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

CREATE OR REPLACE FUNCTION pipeline.commit_site_design_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site TEXT;v_input JSONB;v_expected BIGINT;v_current BIGINT;
    v_actor TEXT;v_hash TEXT;v_media JSONB;v_row site.site_design_revisions_v1%ROWTYPE;
BEGIN
    v_site:=pipeline.require_site_design_scope_v1(p_run,p_parent_run,p_parent,p_input,p_instance,
        'design.site_spec.commit','postgres.design.site_spec.commit','design.site_spec.commit_request');
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    IF coalesce(p_dispatch,'') COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR coalesce(v_input->>'expected_revision','') !~ '^[0-9]{1,19}$'
       OR (v_input->>'expected_revision')::numeric>=9223372036854775807
       OR jsonb_typeof(v_input->'reason') IS DISTINCT FROM 'string'
       OR coalesce(octet_length(v_input->>'reason'),0) NOT BETWEEN 1 AND 2048
       OR btrim(v_input->>'reason')=''
       OR (v_input->>'reason') ~ '[[:cntrl:]]'
       OR jsonb_typeof(v_input->'design') IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_input#>'{design,fonts}') IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Design commit shape denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_input->>'expected_revision')::bigint;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT policy_principal_id INTO STRICT v_actor FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run;
    PERFORM pg_advisory_xact_lock(hashtextextended('site-design|'||v_site,0));
    SELECT * INTO v_row FROM site.site_design_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.site_context<>v_site OR v_row.dispatch_key<>p_dispatch OR v_row.input_sha256<>v_hash
        THEN RAISE EXCEPTION 'Design receipt conflict' USING ERRCODE='AV003'; END IF;
    ELSE
        SELECT coalesce(max(revision),0) INTO v_current FROM site.site_design_revisions_v1 WHERE site_context=v_site;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Design stale revision' USING ERRCODE='AV005'; END IF;
        v_media:=pipeline.resolve_design_media_bindings_v1(v_input->'design',v_site,
            pipeline.current_session_tenant_v1());
        INSERT INTO site.site_design_revisions_v1(
            site_context,revision,design,reason,principal,run_id,instance,dispatch_key,input_sha256,media_bindings)
        VALUES(v_site,v_current+1,v_input->'design',v_input->>'reason',v_actor,p_run,p_instance,p_dispatch,v_hash,v_media)
        RETURNING * INTO v_row;
    END IF;
    RETURN jsonb_build_object('scope',v_input->'scope','summary',pipeline.site_design_summary_v1(v_row),
        'design',v_row.design);
END;
$$;

COMMIT;
