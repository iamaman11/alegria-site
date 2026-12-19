-- Immutable, site-scoped page proofs. HTML stays in the private owner
-- directory. A failed dispatch is visible only to the same pinned snapshot.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.astro_render_pages_v1 (
    snapshot_key text NOT NULL REFERENCES pipeline.astro_snapshots_v1 ON DELETE CASCADE,
    dispatch_key text NOT NULL CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    dependency text NOT NULL CHECK(dependency ~ '^[0-9a-f]{64}$'),
    content_hash text NOT NULL CHECK(content_hash ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(dispatch_key,dependency)
);
CREATE INDEX astro_render_dependency_v1 ON pipeline.astro_render_pages_v1(dependency,snapshot_key);
CREATE INDEX astro_render_expiry_v1 ON pipeline.astro_render_pages_v1(snapshot_key);
REVOKE ALL ON pipeline.astro_render_pages_v1 FROM PUBLIC;

-- Avoid granting the renderer access to unrelated owner results.
CREATE VIEW pipeline.astro_render_sources_v1 AS
SELECT p.*,s.tenant_id,s.site_context,s.receipt->>'builder_source_sha' AS builder,
       s.expires_at,r.confirmed_at
FROM pipeline.astro_render_pages_v1 p
JOIN pipeline.astro_snapshots_v1 s USING(snapshot_key)
JOIN pipeline.publishing_owner_attempts_v1 a ON a.dispatch_key=p.dispatch_key
    AND a.authority->>'operation_id'='publishing.astro.build'
    AND a.authority->>'tenant_id'=s.tenant_id AND a.authority->>'context_key'=s.site_context
LEFT JOIN pipeline.publishing_owner_results_v1 r ON (r.run_id,r.dispatch_key)=(a.run_id,a.dispatch_key)
WHERE s.expires_at>statement_timestamp();
REVOKE ALL ON pipeline.astro_render_sources_v1 FROM PUBLIC;

-- An upload or verification without the committed site-wide CMS event
-- cannot select revisions. Historical finalizations remain selectable.
CREATE FUNCTION pipeline.astro_finalized_selection_v1(tenant text,subject text,delivery text)
RETURNS jsonb LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT a.approved_payload->'selection'
    FROM pipeline.publishing_finalizations_v1 f
    JOIN pipeline.publishing_verification_receipts_v1 v USING(delivery_key)
    JOIN pipeline.publishing_delivery_attempts_v1 d USING(delivery_key)
    JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
    WHERE f.delivery_key=delivery AND f.site_events_v1 IS NOT NULL
      AND a.tenant_id=tenant AND a.context_key=subject AND a.page_node_key IS NULL
      AND a.approved_payload#>>'{selection,scope,tenant_id}'=tenant
      AND 'site|'||(a.approved_payload#>>'{selection,scope,site_key}')=subject
      AND f.published_links_v1->>'verification_key'=v.verification_key
      AND f.published_links_v1->>'candidate_hash'=a.candidate_hash
      AND f.published_links_v1->>'delivery_key'=delivery
$$;
REVOKE ALL ON FUNCTION pipeline.astro_finalized_selection_v1(text,text,text) FROM PUBLIC;

-- STABLE fixes one MVCC view of the plan, authored heads, route history,
-- templates and media across every part. The admission itself requires
-- READ COMMITTED and runs before this owner-only statement.
CREATE OR REPLACE FUNCTION pipeline.astro_draft_parts_v1(
    tenant text,subject text,site_key text,plan_number bigint,design_number bigint,body jsonb)
RETURNS TABLE(part_index integer,part_bytes bytea,selected_pages integer)
LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE base jsonb; selection jsonb; page_count integer; edits integer;
BEGIN
    IF body->>'base_delivery_key' IS NOT NULL THEN
        base:=pipeline.astro_finalized_selection_v1(tenant,subject,body->>'base_delivery_key');
        IF jsonb_typeof(base->'pages') IS DISTINCT FROM 'array' THEN
            RAISE EXCEPTION 'No confirmed release in this scope' USING ERRCODE='AV001';
        END IF;
    END IF;
    -- The complete bound plan is authoritative. Never drop a page because a
    -- revision, edition or identity is missing, or accept an unused override.
    WITH planned AS (
        SELECT a.identities->(p->>'key')->>'page_node_key' AS id
        FROM site.site_design_revisions_v1 d JOIN site.architecture_revisions_v2 a
          ON (a.site_context,a.revision)=(d.site_context,d.plan_revision)
        CROSS JOIN LATERAL jsonb_array_elements(a.plan->'pages') p
        WHERE d.site_context=subject AND d.revision=design_number AND a.revision=plan_number
    )
    SELECT jsonb_agg(jsonb_build_object('page_key',id,'revision_id',coalesce(e->>'revision_id',
        CASE WHEN base IS NULL THEN r.revision_id ELSE b->>'revision_id' END))
           ORDER BY id COLLATE "C"),count(DISTINCT id),count(e)
    INTO selection,page_count,edits FROM planned
    LEFT JOIN jsonb_array_elements(body->'overrides') e ON e->>'page_key'=id
    LEFT JOIN jsonb_array_elements(base->'pages') b ON b->>'page_key'=id
    LEFT JOIN LATERAL (SELECT c.revision_id FROM site.cms_page_revisions c
        WHERE base IS NULL AND c.page_node_key=id AND c.authored_schema_revision=1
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

CREATE OR REPLACE FUNCTION pipeline.pin_astro_snapshot_v1(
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
    IF body->>'base_delivery_key' IS NOT NULL THEN
        result:=result||jsonb_build_object('base_delivery_key',body->>'base_delivery_key');
    END IF;
    UPDATE pipeline.astro_snapshots_v1 SET receipt=result WHERE snapshot_key=p_dispatch;
    RETURN result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.pin_astro_snapshot_v1(uuid,text,bytea,bytea,text,text,text) FROM PUBLIC;

COMMIT;
