-- Read receipts, like the knowledge windows. No authored or live pointers.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.astro_snapshots_v1 (
    snapshot_key text PRIMARY KEY CHECK (snapshot_key ~ '^[0-9a-f]{64}$'),
    run_id uuid NOT NULL, instance text NOT NULL, tenant_id text NOT NULL, site_context text NOT NULL,
    input_sha256 bytea NOT NULL, receipt jsonb NOT NULL,
    expires_at timestamptz NOT NULL, UNIQUE(run_id,instance)
);
CREATE TABLE pipeline.astro_snapshot_parts_v1 (
    snapshot_key text REFERENCES pipeline.astro_snapshots_v1 ON DELETE CASCADE,
    position integer CHECK(position BETWEEN 0 AND 195),
    payload bytea NOT NULL CHECK(octet_length(payload) BETWEEN 1 AND 16777216),
    PRIMARY KEY (snapshot_key,position)
);
REVOKE ALL ON pipeline.astro_snapshots_v1,pipeline.astro_snapshot_parts_v1 FROM PUBLIC;

-- STABLE fixes one MVCC view of the plan, authored heads, route history,
-- templates and media across every part. The admission itself requires
-- READ COMMITTED and runs before this owner-only statement.
CREATE FUNCTION pipeline.astro_draft_parts_v1(
    tenant text,subject text,site_key text,plan_number bigint,design_number bigint,body jsonb)
RETURNS TABLE(part_index integer,part_bytes bytea,selected_pages integer)
LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE selection jsonb; page_count integer; edits integer;
BEGIN
    -- The complete bound plan is authoritative. Never drop a page because a
    -- revision, edition or identity is missing, or accept an unused override.
    WITH planned AS (
        SELECT a.identities->(p->>'key')->>'page_node_key' AS id
        FROM site.site_design_revisions_v1 d JOIN site.architecture_revisions_v2 a
          ON (a.site_context,a.revision)=(d.site_context,d.plan_revision)
        CROSS JOIN LATERAL jsonb_array_elements(a.plan->'pages') p
        WHERE d.site_context=subject AND d.revision=design_number AND a.revision=plan_number
    )
    SELECT jsonb_agg(jsonb_build_object('page_key',id,'revision_id',coalesce(e->>'revision_id',r.revision_id))
           ORDER BY id COLLATE "C"),count(DISTINCT id),count(e)
    INTO selection,page_count,edits FROM planned
    LEFT JOIN jsonb_array_elements(body->'overrides') e ON e->>'page_key'=id
    LEFT JOIN LATERAL (SELECT c.revision_id FROM site.cms_page_revisions c
        WHERE c.page_node_key=id AND c.authored_schema_revision=1
        ORDER BY c.authored_number DESC LIMIT 1) r ON true;
    IF page_count NOT BETWEEN 1 AND 100000 OR page_count<>jsonb_array_length(selection)
       OR edits IS DISTINCT FROM jsonb_array_length(body->'overrides')
       OR EXISTS(SELECT FROM jsonb_array_elements(selection) s WHERE s->>'revision_id' IS NULL)
    THEN RAISE EXCEPTION 'Incomplete Astro plan or selection' USING ERRCODE='AV005'; END IF;
    RETURN QUERY
        SELECT ((n-1)/512)::integer,
            convert_to(pipeline.read_astro_snapshot_v1(tenant,site_key,design_number,jsonb_agg(s ORDER BY n))::text,'UTF8'),
            page_count
        FROM jsonb_array_elements(selection) WITH ORDINALITY AS x(s,n) GROUP BY 1 ORDER BY 1;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.astro_draft_parts_v1(text,text,text,bigint,bigint,jsonb) FROM PUBLIC;

CREATE FUNCTION pipeline.pin_astro_snapshot_v1(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_dispatch text,p_instance text,p_build text)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    tenant text:=pipeline.current_session_tenant_v1();
    site_key text:=body#>>'{scope,site_key}';
    subject text:='site|'||site_key;
    plan_number bigint:=(body->>'plan_revision')::bigint;
    design_number bigint:=(body->>'design_revision')::bigint;
    prior pipeline.astro_snapshots_v1%ROWTYPE;
    page_count integer; batch record;
    part bytea; hashes bytea:=''::bytea; total bigint:=0; result jsonb;
    deadline timestamptz:=date_trunc('second',clock_timestamp())+interval '24 hours';
BEGIN
    IF tenant IS NULL OR body#>>'{scope,tenant_id}' IS DISTINCT FROM tenant
       OR coalesce(site_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(p_build,'') !~ '^[0-9a-f]{40}$'
       OR NOT EXISTS(SELECT FROM pipeline.tenant_context_ownership o
            WHERE o.tenant_id=tenant AND o.context_key=subject)
    THEN RAISE EXCEPTION 'Snapshot scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,subject,
        'publishing.snapshot.read','postgres_store','postgres.publishing.snapshot.read',
        'publishing.snapshot.selection',1,1);
    SELECT * INTO prior FROM pipeline.astro_snapshots_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF prior.tenant_id<>tenant OR prior.site_context<>subject OR prior.snapshot_key<>p_dispatch
           OR prior.input_sha256<>public.digest(p_input,'sha256')
           OR prior.receipt->>'builder_source_sha'<>p_build
        THEN RAISE EXCEPTION 'Snapshot replay mismatch' USING ERRCODE='AV001'; END IF;
        RETURN prior.receipt;
    END IF;
    INSERT INTO pipeline.astro_snapshots_v1 VALUES(p_dispatch,p_run,p_instance,tenant,subject,
        public.digest(p_input,'sha256'),'{}',deadline);
    FOR batch IN SELECT * FROM pipeline.astro_draft_parts_v1(
        tenant,subject,site_key,plan_number,design_number,body) ORDER BY part_index
    LOOP
        page_count:=batch.selected_pages;
        part:=batch.part_bytes;
        total:=total+octet_length(part);
        IF total>268435456 THEN RAISE EXCEPTION 'Snapshot budget exceeded' USING ERRCODE='AV004'; END IF;
        hashes:=hashes||public.digest(part,'sha256');
        INSERT INTO pipeline.astro_snapshot_parts_v1 VALUES(p_dispatch,batch.part_index,part);
    END LOOP;
    result:=jsonb_build_object('scope',body->'scope','design_revision',design_number,
        'plan_revision',plan_number,'snapshot_key',p_dispatch,'pages',page_count,'parts',(page_count+511)/512,
        'parts_sha256',encode(public.digest(hashes,'sha256'),'hex'),
        'expires_at_utc_seconds',extract(epoch FROM deadline)::bigint,'astro_version','7.5.0',
        'builder_source_sha',p_build);
    UPDATE pipeline.astro_snapshots_v1 SET receipt=result WHERE snapshot_key=p_dispatch;
    RETURN result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.pin_astro_snapshot_v1(uuid,text,bytea,bytea,text,text,text) FROM PUBLIC;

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
        WHEN 'publishing.astro.build' THEN
            v_effect:='publication.astro.build';v_schema:='publishing.snapshot.pinned';v_revision:=1;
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
    ELSIF p_operation='publishing.preview.read' AND v_input ? 'page' THEN
        v_effect:='publication.preview.read_v2'; v_revision:=2;
        v_site:='site|'||(v_input#>>'{page,scope,site_key}');
        IF v_input#>>'{page,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Preview tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation='quality.browser.observe_private' THEN
        v_site:='site|'||(v_input#>>'{page,scope,site_key}');
        IF v_input#>>'{page,scope,tenant_id}' IS DISTINCT FROM v_tenant
        THEN RAISE EXCEPTION 'Private Astro browser tenant denied' USING ERRCODE='AV001'; END IF;
    ELSIF p_operation IN ('publishing.astro.build','publishing.preview.build','publishing.preview.read','publishing.release.prepare') THEN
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

CREATE OR REPLACE FUNCTION pipeline.begin_publishing_owner_v1(
    p_run UUID,p_parent_run TEXT,p_child_run TEXT,p_dispatch TEXT,p_parent BYTEA,p_operation TEXT,p_sources JSONB)
RETURNS TABLE(authority JSONB,send_permit UUID,result_bytes BYTEA,result_sha256 TEXT,reconcile_only BOOLEAN)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_authority JSONB;v_attempt pipeline.publishing_owner_attempts_v1%ROWTYPE;
    v_policy pipeline.web_owner_policies_v1%ROWTYPE;v_seconds INTEGER;v_instance TEXT;
BEGIN
    IF p_child_run IS NULL OR octet_length(p_child_run) NOT BETWEEN 1 AND 128
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Publishing execution identity denied' USING ERRCODE='AV001'; END IF;
    IF p_operation IN ('media.asset.inspect','media.asset.materialize','media.asset.rendition','publishing.astro.build','publishing.preview.build','publishing.preview.read','quality.browser.observe_private','publishing.release.prepare','publishing.release.check_astro','publishing.release.deliver_astro','publishing.release.verify_astro') THEN
        v_authority:=pipeline.require_site_media_start_v2(p_run,p_parent_run,p_parent,p_operation,p_sources);
        v_instance:=p_sources->>'instance';
    ELSIF p_operation='quality.browser.observe' THEN
        v_authority:=pipeline.require_publishing_start_v1(p_run,p_parent_run,p_parent,p_operation,p_sources);
        v_instance:=convert_from(p_parent,'UTF8')::jsonb#>>'{plan,nodes,0,instance}';
    ELSE
        RAISE EXCEPTION 'Superseded or unknown Publishing effect denied' USING ERRCODE='AV001';
    END IF;
    IF v_instance IS NULL OR octet_length(v_instance) NOT BETWEEN 1 AND 128
    THEN RAISE EXCEPTION 'Publishing instance denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO v_attempt FROM pipeline.publishing_owner_attempts_v1 a
        WHERE a.run_id=p_run AND (a.instance=v_instance OR a.instance IS NULL);
    IF FOUND THEN
        IF v_attempt.parent_run IS DISTINCT FROM p_parent_run
           OR v_attempt.child_run IS DISTINCT FROM p_child_run
           OR v_attempt.dispatch_key IS DISTINCT FROM p_dispatch
           OR (v_attempt.authority - 'browser_egress') IS DISTINCT FROM v_authority
           OR v_attempt.started_by<>session_user
        THEN RAISE EXCEPTION 'Publishing attempt identity differs' USING ERRCODE='AV001'; END IF;
        -- Only these operations have a durable reservation/readback core.
        -- The original nonce can confirm the result, but reconcile_only
        -- explicitly prohibits a new reservation or a provider upload.
        RETURN QUERY SELECT v_attempt.authority,
            CASE WHEN r.result_bytes IS NULL AND p_operation IN
                ('publishing.release.deliver_astro','publishing.release.verify_astro')
                THEN v_attempt.send_nonce ELSE NULL::uuid END,
            r.result_bytes,r.result_sha256,
            (r.result_bytes IS NULL AND p_operation IN
                ('publishing.release.deliver_astro','publishing.release.verify_astro'))
            FROM pipeline.publishing_owner_attempts_v1 a
            LEFT JOIN pipeline.publishing_owner_results_v1 r
                ON r.run_id=a.run_id AND r.dispatch_key=a.dispatch_key
            WHERE a.run_id=p_run AND a.dispatch_key=p_dispatch;
        RETURN;
    END IF;
    -- Only a DBA-provisioned existing Web egress policy can authorize this
    -- owner. Caller-controlled input is not a network admission.
    IF p_operation='quality.browser.observe' THEN
        SELECT * INTO v_policy FROM pipeline.web_owner_policies_v1 p
        WHERE p.role_name=session_user
          AND p.tenant_id=v_authority->>'tenant_id'
          AND p.operation_id='quality.browser.observe'
          AND p.expires_at>clock_timestamp() FOR SHARE;
        IF FOUND THEN
            v_seconds:=LEAST(v_policy.timeout_seconds,v_policy.max_total_seconds,
                floor(extract(epoch FROM v_policy.expires_at-clock_timestamp()))::integer);
            IF v_seconds>0 THEN
                v_authority:=v_authority||jsonb_build_object('browser_egress',jsonb_build_object(
                    'allowed_hosts',v_policy.allowed_hosts,
                    'max_response_bytes',LEAST(v_policy.max_response_bytes,v_policy.max_total_bytes),
                    'max_redirects',v_policy.max_redirects,'timeout_seconds',v_seconds));
            END IF;
        END IF;
    END IF;
    INSERT INTO pipeline.publishing_owner_attempts_v1(run_id,instance,parent_run,child_run,dispatch_key,authority)
        VALUES(p_run,v_instance,p_parent_run,p_child_run,p_dispatch,v_authority) RETURNING * INTO v_attempt;
    RETURN QUERY SELECT v_authority,v_attempt.send_nonce,NULL::bytea,NULL::text,FALSE;
END;
$$;
COMMIT;
