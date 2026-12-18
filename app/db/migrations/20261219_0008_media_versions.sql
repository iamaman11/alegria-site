-- One immutable catalogue for both protocol versions. Existing receipts and
-- pinned Astro snapshots retain their exact wire shape.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE site.media_library_revisions_v1
    ADD COLUMN purpose text CHECK(purpose COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,63}$'),
    ADD COLUMN locale text CHECK(octet_length(locale) BETWEEN 2 AND 35),
    ADD COLUMN allow_derivatives boolean NOT NULL DEFAULT false;

CREATE FUNCTION pipeline.require_media_library_scope_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_operation TEXT,p_effect TEXT,p_schema TEXT)
RETURNS TEXT LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();v_input JSONB;v_site TEXT;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Media library input denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    IF p_operation='media.library.commit' THEN v_input:=v_input->'draft'; END IF;
    v_site:='site|'||(v_input#>>'{site,site_key}');
    IF v_input#>>'{site,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM site.site_project_revisions_v1 r
           JOIN pipeline.tenant_context_ownership o ON o.context_key=r.site_context
           WHERE r.site_context=v_site AND o.tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Media library site scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_site,p_operation,'postgres_store',p_effect,p_schema,2,1);
    RETURN v_site;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_media_library_scope_v2(uuid,text,bytea,bytea,text,text,text,text) FROM PUBLIC;


-- Only a current, explicitly transformable original may enter the new
-- publication route. The signed request must carry its exact manifest.
CREATE OR REPLACE FUNCTION pipeline.require_site_media_start_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS JSONB LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();v_parent JSONB;
    v_node JSONB;v_payload JSONB;v_bytes BYTEA;v_input JSONB;
    v_site TEXT;v_effect TEXT;v_schema TEXT;v_instance TEXT;v_artifact TEXT;v_revision INTEGER:=2;
BEGIN
    IF v_tenant IS NULL OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR jsonb_typeof(p_sources) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Site media identity denied' USING ERRCODE='AV001'; END IF;
    CASE p_operation
        WHEN 'media.asset.inspect' THEN
            v_effect:='publication.media.inspect';v_schema:='media.asset.inspect_request';
        WHEN 'media.asset.materialize' THEN
            v_effect:='publication.media.materialize';v_schema:='media.asset.materialize_request';
        WHEN 'media.asset.rendition' THEN
            v_effect:='publication.media.rendition';v_schema:='media.asset.rendition_request';v_revision:=1;
        WHEN 'publishing.preview.build' THEN
            v_effect:='publication.preview.build';v_schema:='publishing.preview.build_request';v_revision:=1;
        WHEN 'publishing.preview.read' THEN
            v_effect:='publication.preview.read';v_schema:='publishing.preview.read_request';v_revision:=1;
        WHEN 'quality.browser.observe_private' THEN
            v_effect:='publication.browser.observe_private';v_schema:='quality.browser.private_request';v_revision:=1;
        WHEN 'publishing.release.prepare' THEN
            v_effect:='publication.release.prepare';v_schema:='publishing.release.prepare_request';v_revision:=1;
        WHEN 'publishing.release.check_astro' THEN
            v_effect:='publication.release.check_astro';v_schema:='publishing.release.astro_check_request';v_revision:=1;
        WHEN 'publishing.release.deliver_astro' THEN
            v_effect:='publication.deliver';v_schema:='publishing.release.astro_admission';v_revision:=1;
        WHEN 'publishing.release.verify_astro' THEN
            v_effect:='publication.readback';v_schema:='publishing.release.astro_delivery';v_revision:=1;
        ELSE RAISE EXCEPTION 'Site media operation denied' USING ERRCODE='AV001';
    END CASE;
    v_instance:=p_sources->>'instance';
    v_payload:=p_sources#>'{ports,input}';
    IF p_sources IS DISTINCT FROM jsonb_build_object('instance',v_instance,
            'ports',jsonb_build_object('input',v_payload))
       OR v_instance IS NULL OR octet_length(v_instance) NOT BETWEEN 1 AND 128
       OR jsonb_typeof(v_payload) IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_payload) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Site media exact input denied' USING ERRCODE='AV001'; END IF;
    IF EXISTS(SELECT 1 FROM jsonb_array_elements(v_payload) b
         WHERE jsonb_typeof(b) IS DISTINCT FROM 'number'
            OR b::text !~ '^[0-9]{1,3}$' OR b::text::integer>255)
    THEN RAISE EXCEPTION 'Site media input bytes denied' USING ERRCODE='AV001'; END IF;
    SELECT decode(string_agg(lpad(to_hex(b::text::integer),2,'0'),'' ORDER BY ord),'hex')
        INTO v_bytes FROM jsonb_array_elements(v_payload) WITH ORDINALITY AS x(b,ord);
    v_input:=convert_from(v_bytes,'UTF8')::jsonb;
    IF p_operation='publishing.release.verify_astro' THEN
        v_site:='site|'||(v_input#>>'{admission,request,prepared,scope,site_key}');
        IF v_input#>>'{admission,request,prepared,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Astro verification tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation='media.asset.rendition' AND v_input ? 'transform' THEN
        v_effect:='publication.media.rendition_v2'; v_revision:=2;
        v_site:='site|'||(v_input#>>'{transform,site,site_key}');
        IF v_input#>>'{transform,site,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Variant tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation='publishing.release.deliver_astro' THEN
        v_site:='site|'||(v_input#>>'{request,prepared,scope,site_key}');
        IF v_input#>>'{request,prepared,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Astro delivery tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation='publishing.release.check_astro' THEN
        v_site:='site|'||(v_input#>>'{prepared,scope,site_key}');
        IF v_input#>>'{prepared,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Astro release tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation='quality.browser.observe_private' THEN
        v_site:='site|'||(v_input#>>'{page,scope,site_key}');
        IF v_input#>>'{page,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Private Astro browser tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation IN ('publishing.preview.build','publishing.preview.read','publishing.release.prepare') THEN
        v_site:='site|'||(v_input#>>'{scope,site_key}');
        IF v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Private Astro tenant denied' USING ERRCODE='AV001'; END IF;
    ELSE
        v_site:='site|'||(v_input#>>'{site,site_key}');
        IF v_input#>>'{site,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Site media tenant denied' USING ERRCODE='AV001'; END IF;
    END IF;
    IF coalesce(v_site,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM site.site_project_revisions_v1 r
            JOIN pipeline.tenant_context_ownership o ON o.context_key=r.site_context
            WHERE r.site_context=v_site AND o.tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Site media registered site denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    IF jsonb_typeof(v_parent#>'{plan,nodes}') IS DISTINCT FROM 'array'
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
           WHERE n->>'instance'=v_instance)<>1
    THEN RAISE EXCEPTION 'Site media exact instance denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent#>'{plan,nodes}') n
        WHERE n->>'instance'=v_instance;
    v_artifact:=v_node#>>'{inputs,input,artifact}';
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,v_bytes,v_instance,v_site,p_operation,'publication_runtime',
        v_effect,v_schema,v_revision,v_revision);
    IF v_effect='publication.media.rendition_v2' THEN
        PERFORM pipeline.lock_media_library_site_v1(v_site);
        IF NOT EXISTS (
            SELECT FROM site.media_library_revisions_v1 r
            WHERE r.site_context=v_site AND r.asset_key=v_input->>'asset_key'
              AND r.revision=(v_input->>'asset_revision')::bigint
              AND r.receipt#>'{asset,original,manifest}'=v_input#>'{transform,original}'
              AND r.allow_derivatives
              AND pipeline.media_rights_eligible_v1(r.receipt#>'{asset,draft,rights}',
                  floor(extract(epoch FROM clock_timestamp()))::bigint)
              AND NOT EXISTS(SELECT FROM site.media_library_revisions_v1 n
                   WHERE (n.site_context,n.asset_key)=(r.site_context,r.asset_key) AND n.revision>r.revision))
        THEN RAISE EXCEPTION 'Variant permission or original denied' USING ERRCODE='AV001'; END IF;
    END IF;
    RETURN jsonb_build_object('tenant_id',v_tenant,'context_key',v_site,
        'run_id',p_run::text,'parent_run_id',p_parent_run,'operation_id',p_operation,
        'source_payload_hashes',jsonb_build_object(v_artifact,encode(public.digest(v_bytes,'sha256'),'hex')),
        'command_hash',encode(public.digest(convert_to('{}','UTF8'),'sha256'),'hex'),'site_media',TRUE);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_site_media_start_v2(uuid,text,bytea,text,jsonb) FROM PUBLIC;

-- Keep the existing revision-one receipt reader strict. Only a confirmed
-- revision-two rendition for this site can prove a new variant relationship.
CREATE FUNCTION pipeline.read_confirmed_variant_v2(p_ref JSONB,p_site TEXT,p_tenant TEXT)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_run UUID;v_dispatch TEXT;v_result JSONB;v_output JSONB;v_payload BYTEA;v_manifest JSONB;
BEGIN
    IF jsonb_typeof(p_ref) IS DISTINCT FROM 'object'
       OR coalesce(p_ref->>'run_id','') COLLATE "C" !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
       OR coalesce(p_ref->>'dispatch_key','') COLLATE "C" !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Media materialization reference denied' USING ERRCODE='AV006'; END IF;
    v_run:=(p_ref->>'run_id')::uuid;v_dispatch:=p_ref->>'dispatch_key';
    SELECT convert_from(r.result_bytes,'UTF8')::jsonb INTO v_result
    FROM pipeline.publishing_owner_attempts_v1 a
    JOIN pipeline.publishing_owner_results_v1 r ON r.run_id=a.run_id AND r.dispatch_key=a.dispatch_key
    WHERE a.run_id=v_run AND a.dispatch_key=v_dispatch
      AND a.authority->>'tenant_id'=p_tenant AND a.authority->>'context_key'=p_site
      AND a.authority->>'operation_id'='media.asset.rendition'
      AND a.authority->>'run_id'=v_run::text
      AND r.confirmed_by=a.started_by;
    IF NOT FOUND THEN RAISE EXCEPTION 'Confirmed scoped media materialization unavailable' USING ERRCODE='AV006'; END IF;
    v_output:=v_result#>'{outputs,output}';
    IF v_result->>'dispatch_execution_key' IS DISTINCT FROM v_dispatch
       OR v_output#>>'{schema,id}' IS DISTINCT FROM 'media.asset.rendition'
       OR v_output#>>'{schema,revision}' IS DISTINCT FROM '2'
       OR v_output#>>'{scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_output#>>'{scope,run_id}' IS DISTINCT FROM v_run::text
       OR jsonb_typeof(v_result->'outputs') IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_result->'outputs'))<>1
       OR jsonb_typeof(v_result->'receipt_bytes') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_result->'receipt_bytes')=0
       OR jsonb_typeof(v_output->'payload') IS DISTINCT FROM 'array'
       OR jsonb_array_length(v_output->'payload') NOT BETWEEN 1 AND 16384
    THEN RAISE EXCEPTION 'Media owner receipt invalid' USING ERRCODE='AV003'; END IF;
    IF EXISTS(SELECT 1 FROM jsonb_array_elements(v_output->'payload') b
         WHERE jsonb_typeof(b) IS DISTINCT FROM 'number'
            OR b::text !~ '^[0-9]{1,3}$' OR b::text::integer>255)
    THEN RAISE EXCEPTION 'Media owner receipt bytes invalid' USING ERRCODE='AV003'; END IF;
    SELECT decode(string_agg(lpad(to_hex(b::text::integer),2,'0'),'' ORDER BY ord),'hex')
        INTO v_payload FROM jsonb_array_elements(v_output->'payload') WITH ORDINALITY AS x(b,ord);
    v_manifest:=convert_from(v_payload,'UTF8')::jsonb;
    IF jsonb_typeof(v_manifest->'image') IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Invalid variant receipt' USING ERRCODE='AV003'; END IF;
    RETURN v_manifest;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_confirmed_variant_v2(jsonb,text,text) FROM PUBLIC;

CREATE FUNCTION pipeline.commit_media_library_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_site TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();v_input JSONB;
    v_key TEXT;v_expected BIGINT;v_current BIGINT;v_hash TEXT;v_actor TEXT;
    registration JSONB:=convert_from(p_input,'UTF8')::jsonb;
    variant record; proof jsonb; prior jsonb;
    v_original JSONB;v_variants JSONB;v_receipt JSONB;v_row site.media_library_revisions_v1%ROWTYPE;
BEGIN
    v_site:=pipeline.require_media_library_scope_v2(p_run,p_parent_run,p_parent,p_input,p_instance,
        'media.library.commit','postgres.media.library.commit_v2','media.library.registration');
    v_input:=registration->'draft';v_key:=v_input->>'asset_key';
    IF coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(p_dispatch,'') COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR coalesce(v_input->>'expected_revision','') !~ '^[0-9]{1,19}$'
       OR (v_input->>'expected_revision')::numeric>=9223372036854775807
       OR jsonb_typeof(v_input->'variants') IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input->'variants'))>16
       OR jsonb_typeof(v_input->'rights') IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Media library commit shape denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_input->>'expected_revision')::bigint;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('site-media-admission|'||v_site,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('site-media|'||v_site||'|'||v_key,0));
    SELECT * INTO v_row FROM site.media_library_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.site_context<>v_site OR v_row.asset_key<>v_key
           OR v_row.dispatch_key<>p_dispatch OR v_row.input_sha256<>v_hash
        THEN RAISE EXCEPTION 'Media library receipt conflict' USING ERRCODE='AV003'; END IF;
        RETURN v_row.receipt;
    END IF;
    SELECT coalesce(max(revision),0) INTO v_current FROM site.media_library_revisions_v1
        WHERE site_context=v_site AND asset_key=v_key;
    IF v_current<>v_expected THEN RAISE EXCEPTION 'Media library stale revision' USING ERRCODE='AV005'; END IF;
    v_original:=pipeline.resolve_media_library_material_v1(v_input->'original',v_site,v_tenant);
    IF registration->'inspection' IS DISTINCT FROM v_original#>'{manifest,inspection}'
       OR registration#>>'{inspection,level}'='unrecognized'
       OR registration->>'purpose' IS NULL
       OR jsonb_typeof(registration->'allow_derivatives') IS DISTINCT FROM 'boolean'
    THEN RAISE EXCEPTION 'Confirmed inspection differs' USING ERRCODE='AV003'; END IF;
    SELECT receipt INTO prior FROM site.media_library_revisions_v1
      WHERE site_context=v_site AND asset_key=v_key AND revision=v_expected;
    v_variants:='{}'::jsonb;
    FOR variant IN SELECT key,value FROM jsonb_each(v_input->'variants') LOOP
        -- A rights-only edit, including revocation, may keep pinned variants.
        IF prior#>'{asset,original}'=v_original AND prior#>ARRAY['asset','draft','variants',variant.key]=variant.value THEN
            v_variants:=v_variants||jsonb_build_object(variant.key,prior#>ARRAY['asset','variants',variant.key]);
            CONTINUE;
        END IF;
        proof:=pipeline.read_confirmed_variant_v2(variant.value,v_site,v_tenant);
        IF proof->>'asset_key' IS DISTINCT FROM v_key
           OR (proof->>'asset_revision')::bigint IS DISTINCT FROM v_expected
           OR proof#>'{image,request,original}' IS DISTINCT FROM v_original->'manifest'
           OR proof#>'{image,request,site}' IS DISTINCT FROM v_input->'site'
           OR NOT (registration->>'allow_derivatives')::boolean
           OR NOT pipeline.media_rights_eligible_v1(v_input->'rights',floor(extract(epoch FROM clock_timestamp()))::bigint)
        THEN RAISE EXCEPTION 'Variant source or rights differ' USING ERRCODE='AV006'; END IF;
        v_variants:=v_variants||jsonb_build_object(variant.key,jsonb_build_object(
            'reference',variant.value,'manifest',proof#>'{image,rendition}'));
    END LOOP;
    IF EXISTS (SELECT FROM jsonb_each(v_variants) v
               WHERE v.value#>>'{manifest,storage_key}'=v_original#>>'{manifest,storage_key}')
       OR EXISTS (SELECT FROM jsonb_each(v_variants) v GROUP BY v.value#>>'{manifest,storage_key}' HAVING count(*)>1)
    THEN RAISE EXCEPTION 'Duplicate rendition' USING ERRCODE='AV006'; END IF;
    SELECT policy_principal_id INTO STRICT v_actor FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    v_receipt:=jsonb_build_object('asset',jsonb_build_object('draft',v_input,'revision',v_current+1,
        'original',v_original,'variants',v_variants),'principal',v_actor,'dispatch_key',p_dispatch,'input_sha256',v_hash);
    IF octet_length(v_receipt::text)>262144 THEN RAISE EXCEPTION 'Media library receipt too large' USING ERRCODE='AV004'; END IF;
    INSERT INTO site.media_library_revisions_v1(site_context,asset_key,revision,receipt,run_id,instance,dispatch_key,input_sha256,purpose,locale,allow_derivatives)
        VALUES(v_site,v_key,v_current+1,v_receipt,p_run,p_instance,p_dispatch,v_hash,
            registration->>'purpose',registration->>'locale',(registration->>'allow_derivatives')::boolean);
    RETURN v_receipt;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_media_library_v2(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

-- Choose the latest revision before filtering. A revoked item must never
-- fall back to an older matching license.
CREATE FUNCTION pipeline.list_media_library_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_instance text)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    q jsonb:=convert_from(p_input,'UTF8')::jsonb;
    subject text; n int:=(q->>'limit')::int;
    observed bigint:=floor(extract(epoch FROM statement_timestamp()))::bigint;
    page jsonb;
BEGIN
    subject:=pipeline.require_media_library_scope_v2(p_run,p_parent_run,p_parent,p_input,p_instance,
        'media.library.list','postgres.media.library.list_v2','media.library.filter');
    IF n IS NULL OR n NOT BETWEEN 1 AND 50 THEN RAISE EXCEPTION 'Invalid library limit' USING ERRCODE='AV001'; END IF;
    WITH latest AS (
        SELECT DISTINCT ON (asset_key) asset_key,revision,purpose,locale,allow_derivatives,
            receipt#>'{asset,draft,rights}' rights,receipt#>'{asset,original,manifest,inspection}' inspection,
            receipt#>>'{asset,draft,title}' title,receipt#>'{asset,variants}' variants
        FROM site.media_library_revisions_v1
        WHERE site_context=subject AND asset_key COLLATE "C">coalesce(q->>'after','')
        ORDER BY asset_key,revision DESC
    ), filtered AS (
        SELECT *,pipeline.media_rights_eligible_v1(rights,observed) eligible FROM latest
        WHERE (q->>'purpose' IS NULL OR purpose=q->>'purpose')
          AND (q->>'locale' IS NULL OR locale=q->>'locale')
          AND (q->>'format' IS NULL OR inspection->>'format'=q->>'format')
          AND (q->>'content_hash' IS NULL OR inspection->>'content_hash'=q->>'content_hash')
          AND (q->>'has_variants' IS NULL OR (variants<>'{}'::jsonb)=(q->>'has_variants')::boolean)
          AND (q->>'variant' IS NULL OR variants ? (q->>'variant'))
    ), matches AS (
        SELECT * FROM filtered WHERE q->>'rights' IS NULL OR CASE q->>'rights'
            WHEN 'eligible' THEN eligible
            WHEN 'blocked' THEN NOT eligible
            WHEN 'expired' THEN rights->>'kind'='licensed' AND (rights->>'expires_at_utc_seconds')::bigint<=observed
            ELSE rights->>'kind'=q->>'rights' END
        ORDER BY asset_key COLLATE "C" LIMIT n+1
    ), visible AS (
        SELECT * FROM matches ORDER BY asset_key COLLATE "C" LIMIT n
    )
    SELECT jsonb_build_object('site',q->'site','observed_at_utc_seconds',observed,
        'entries',coalesce(jsonb_agg((to_jsonb(v)-'variants')||jsonb_build_object('variants',
            ARRAY(SELECT k FROM jsonb_object_keys(v.variants) k ORDER BY k COLLATE "C"))
            ORDER BY asset_key COLLATE "C"),'[]'::jsonb),
        'next',CASE WHEN (SELECT count(*) FROM matches)>n THEN max(asset_key COLLATE "C") END)
        INTO page FROM visible v;
    IF octet_length(page::text)>262144 THEN RAISE EXCEPTION 'Library page too large' USING ERRCODE='AV004'; END IF;
    RETURN page;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.list_media_library_v2(uuid,text,bytea,bytea,text) FROM PUBLIC;

-- Recover block/card positions from the immutable body. Only confirmed
-- finalizations add release rows. A preview or reservation is insufficient.
CREATE FUNCTION pipeline.read_media_usage_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_instance text)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    q jsonb:=convert_from(p_input,'UTF8')::jsonb;
    subject text; tenant text:=pipeline.current_session_tenant_v1();
    pin jsonb:=jsonb_build_object('asset_key',q->'asset_key','revision',q->'asset_revision');
    n int:=(q->>'limit')::int; latest bigint; permitted boolean; page jsonb;
BEGIN
    subject:=pipeline.require_media_library_scope_v2(p_run,p_parent_run,p_parent,p_input,p_instance,
        'media.library.usage','postgres.media.library.usage_v2','media.library.version_query');
    IF n IS NULL OR n NOT BETWEEN 1 AND 50 THEN RAISE EXCEPTION 'Invalid usage limit' USING ERRCODE='AV001'; END IF;
    IF q->>'variant' IS NOT NULL THEN pin:=pin||jsonb_build_object('variant',q->'variant'); END IF;
    SELECT revision,revision=(q->>'asset_revision')::bigint AND pipeline.media_rights_eligible_v1(
        receipt#>'{asset,draft,rights}',floor(extract(epoch FROM statement_timestamp()))::bigint)
        INTO latest,permitted FROM site.media_library_revisions_v1
        WHERE site_context=subject AND asset_key=q->>'asset_key' ORDER BY revision DESC LIMIT 1;
    IF NOT EXISTS(SELECT FROM site.media_library_revisions_v1 WHERE site_context=subject
          AND asset_key=q->>'asset_key' AND revision=(q->>'asset_revision')::bigint
          AND (q->>'variant' IS NULL OR q->>'variant'='original' OR receipt#>'{asset,variants}' ? (q->>'variant')))
    THEN RAISE EXCEPTION 'Version unavailable' USING ERRCODE='AV006'; END IF;
    WITH placements AS (
        SELECT CASE WHEN ref.pos IS NULL THEN 'block' ELSE 'card' END placement,
            r.page_node_key page_key,r.revision_id cms_revision_id,b->>'key' block_key,ref.pos card_number,
            NULL::bigint design_revision,NULL::text font,ARRAY[]::text[] templates,binding->>'variant' variant,
            NOT EXISTS(SELECT FROM site.cms_page_revisions newer WHERE newer.page_node_key=r.page_node_key
                AND newer.authored_schema_revision=1 AND newer.authored_number>r.authored_number) current_authored
        FROM site.cms_page_revisions r JOIN site.page_nodes pn USING(page_node_key)
        JOIN site.site_scopes s USING(scope_signature)
        JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key AND o.tenant_id=tenant
        CROSS JOIN LATERAL jsonb_array_elements(r.media_bindings) binding
        CROSS JOIN LATERAL jsonb_array_elements(r.body_payload->'blocks') b
        CROSS JOIN LATERAL (
            SELECT b#>'{body,media}' media,NULL::bigint pos WHERE b#>>'{body,kind}'='media'
            UNION ALL
            SELECT card->'media',ord FROM jsonb_array_elements(CASE WHEN b#>>'{body,kind}'='cards'
              THEN b#>'{body,cards}' ELSE '[]'::jsonb END) WITH ORDINALITY AS c(card,ord)
        ) ref
        WHERE r.authored_schema_revision=1 AND s.subject_kind='topic' AND s.site_key=q#>>'{site,site_key}'
          AND r.media_bindings @> jsonb_build_array(pin) AND binding @> pin
          AND ref.media->>'storage_key'=binding->>'storage_key' AND ref.media->>'content_hash'=binding->>'content_hash'
        UNION ALL
        SELECT 'font',NULL,NULL,NULL,NULL,r.revision,b->>'font',
            ARRAY(SELECT t.key FROM jsonb_each(r.design->'templates') t
                WHERE r.design#>>ARRAY['typography',t.value->>'body_typography','font']=b->>'font'
                   OR EXISTS(SELECT FROM jsonb_each((r.design->'components')||coalesce(t.value->'components','{}'::jsonb)) c
                       WHERE r.design#>>ARRAY['typography',c.value->>'typography','font']=b->>'font')
                ORDER BY t.key COLLATE "C"),b->>'variant',
            NOT EXISTS(SELECT FROM site.site_design_revisions_v1 newer
                       WHERE newer.site_context=subject AND newer.revision>r.revision)
        FROM site.site_design_revisions_v1 r CROSS JOIN LATERAL jsonb_array_elements(r.media_bindings) b
        WHERE r.site_context=subject AND r.media_bindings @> jsonb_build_array(pin) AND b @> pin
    ), releases AS (
        SELECT f.delivery_key,a.page_node_key,a.revision_id,a.approved_payload->'selection' selection
        FROM pipeline.publishing_finalizations_v1 f JOIN pipeline.publishing_delivery_attempts_v1 d USING(delivery_key)
        JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
        WHERE a.tenant_id=tenant AND (a.context_key=subject OR a.page_node_key IS NOT NULL)
    ), items AS (
        SELECT to_jsonb(p)||jsonb_build_object('delivery_key',NULL) entry FROM placements p
        UNION ALL
        SELECT to_jsonb(p)||jsonb_build_object('delivery_key',r.delivery_key)
        FROM placements p JOIN releases r ON
            (p.placement='font' AND r.page_node_key IS NULL AND (r.selection->>'design_revision')::bigint=p.design_revision)
            OR (p.placement<>'font' AND ((r.page_node_key,r.revision_id)=(p.page_key,p.cms_revision_id) OR
                (r.page_node_key IS NULL AND r.selection->'pages' @> jsonb_build_array(jsonb_build_object(
                    'page_key',p.page_key,'revision_id',p.cms_revision_id)))))
    ), keyed AS (
        SELECT entry,encode(public.digest((pin||(entry-'current_authored'))::text,'sha256'),'hex') COLLATE "C" cursor_key
        FROM items
    ), matches AS (
        SELECT * FROM keyed WHERE cursor_key>coalesce(q->>'after','') ORDER BY cursor_key LIMIT n+1
    ), visible AS (SELECT * FROM matches ORDER BY cursor_key LIMIT n)
    SELECT jsonb_build_object('site',q->'site','asset_key',q->'asset_key','asset_revision',q->'asset_revision',
        'latest_revision',latest,'eligible_for_new_release',permitted,
        'entries',coalesce(jsonb_agg(entry ORDER BY cursor_key),'[]'::jsonb),
        'next',CASE WHEN (SELECT count(*) FROM matches)>n THEN max(cursor_key) END)
        INTO page FROM visible;
    IF octet_length(page::text)>262144 THEN RAISE EXCEPTION 'Usage page too large' USING ERRCODE='AV004'; END IF;
    RETURN page;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_media_usage_v2(uuid,text,bytea,bytea,text) FROM PUBLIC;
COMMIT;
