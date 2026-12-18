-- A single design history. The v1 reader still returns the exact design document.
BEGIN;
SET LOCAL lock_timeout='5s';

ALTER TABLE site.site_design_revisions_v1
    ADD COLUMN plan_revision bigint,
    ADD COLUMN assignments jsonb NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(assignments)='array' AND jsonb_array_length(assignments)<=256),
    ADD FOREIGN KEY (site_context,plan_revision)
        REFERENCES site.architecture_revisions_v2(site_context,revision);

-- A legacy client cannot silently erase assignments it cannot represent.
CREATE FUNCTION pipeline.guard_design_assignments_v2()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF NEW.plan_revision IS NULL AND EXISTS (
        SELECT FROM site.site_design_revisions_v1
        WHERE site_context=NEW.site_context AND revision=NEW.revision-1 AND assignments<>'[]'::jsonb)
    THEN RAISE EXCEPTION 'Design assignments require a versioned edit' USING ERRCODE='AV005'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_design_assignments_v2() FROM PUBLIC;
CREATE TRIGGER preserve_design_assignments BEFORE INSERT ON site.site_design_revisions_v1
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_design_assignments_v2();

-- Only the restricted owner functions below can select this projection.
CREATE FUNCTION pipeline.design_basis_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_instance text,writing boolean)
RETURNS jsonb LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    tenant text:=pipeline.current_session_tenant_v1();
    subject text:='site|'||(body#>>'{scope,site_key}');
    base bigint; plan_number bigint:=(body->>'plan_revision')::bigint;
    previous site.site_design_revisions_v1%ROWTYPE;
    pages jsonb;
BEGIN
    IF tenant IS NULL OR body#>>'{scope,tenant_id}' IS DISTINCT FROM tenant
       OR coalesce(subject,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT FROM site.site_project_revisions_v1 r
           JOIN pipeline.tenant_context_ownership o ON o.context_key=r.site_context
           WHERE r.site_context=subject AND o.tenant_id=tenant)
    THEN RAISE EXCEPTION 'Design site denied' USING ERRCODE='AV001'; END IF;
    IF writing THEN
        PERFORM pipeline.require_site_architect_single_external_v2(
            p_run,p_parent_run,p_parent,p_input,p_instance,subject,
            'design.site_spec.commit','postgres_store','postgres.design.site_spec.commit_v2',
            'design.site_spec.patch',2,1);
        base:=(body->>'expected_revision')::bigint;
    ELSE
        PERFORM pipeline.require_site_architect_single_external_v2(
            p_run,p_parent_run,p_parent,p_input,p_instance,subject,
            'design.site_spec.resolve','postgres_store','postgres.design.site_spec.resolve',
            'design.site_spec.query',1,1);
        base:=(body->>'revision')::bigint;
    END IF;
    SELECT * INTO previous FROM site.site_design_revisions_v1
        WHERE site_context=subject AND revision=base;
    IF NOT FOUND AND base<>0 THEN RAISE EXCEPTION 'Missing design' USING ERRCODE='AV005'; END IF;
    IF NOT writing AND plan_number IS NULL THEN plan_number:=previous.plan_revision; END IF;
    IF base IS NULL OR base<0 OR plan_number IS NULL OR plan_number<1
    THEN RAISE EXCEPTION 'Design revision absent' USING ERRCODE='AV001'; END IF;
    SELECT jsonb_agg(jsonb_build_object('key',p->>'key','locale',p->>'locale',
        'kind',p->>'kind','parent',p->>'parent') ORDER BY ord)
        INTO pages FROM site.architecture_revisions_v2 a,
        LATERAL jsonb_array_elements(a.plan->'pages') WITH ORDINALITY AS page(p,ord)
        WHERE a.site_context=subject AND a.revision=plan_number;
    IF pages IS NULL THEN RAISE EXCEPTION 'Missing plan' USING ERRCODE='AV005'; END IF;
    RETURN jsonb_build_object('pages',pages,'design',previous.design,
        'assignments',coalesce(previous.assignments,'[]'::jsonb),'bound_plan',previous.plan_revision);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.design_basis_v2(uuid,text,bytea,bytea,text,boolean) FROM PUBLIC;

CREATE FUNCTION pipeline.resolve_site_design_v1(uuid,text,bytea,bytea,text)
RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
    SELECT pipeline.design_basis_v2($1,$2,$3,$4,$5,false)
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_site_design_v1(uuid,text,bytea,bytea,text) FROM PUBLIC;

-- Read immutable versions before deriving the typed assignment
-- patch. The second call stores only the independently reconstructed result.
CREATE FUNCTION pipeline.commit_site_design_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_dispatch text,p_instance text,
    p_assignments jsonb)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    subject text:='site|'||(body#>>'{scope,site_key}');
    base bigint:=(body->>'expected_revision')::bigint;
    plan_number bigint:=(body->>'plan_revision')::bigint;
    digest text:=encode(public.digest(p_input,'sha256'),'hex');
    r site.site_design_revisions_v1%ROWTYPE;
    basis jsonb; actor text; derived jsonb;
BEGIN
    basis:=pipeline.design_basis_v2(p_run,p_parent_run,p_parent,p_input,p_instance,true);
    IF coalesce(p_dispatch,'') COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR jsonb_typeof(body->'set') IS DISTINCT FROM 'array'
       OR jsonb_typeof(body->'remove') IS DISTINCT FROM 'array'
       OR jsonb_typeof(body#>'{design,fonts}') IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'Invalid design edit' USING ERRCODE='AV001'; END IF;
    IF p_assignments IS NULL THEN RETURN basis; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('site-project|'||subject,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('site-design|'||subject,0));
    SELECT * INTO r FROM site.site_design_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF r.site_context<>subject OR r.input_sha256<>digest OR r.dispatch_key<>p_dispatch
            OR r.assignments<>p_assignments OR r.plan_revision IS DISTINCT FROM plan_number
        THEN RAISE EXCEPTION 'Design receipt mismatch' USING ERRCODE='AV003'; END IF;
    ELSE
        IF base<>coalesce((SELECT max(revision) FROM site.site_design_revisions_v1 WHERE site_context=subject),0)
            OR plan_number IS DISTINCT FROM (SELECT max(revision) FROM site.architecture_revisions_v2 WHERE site_context=subject)
        THEN RAISE EXCEPTION 'Stale design or plan' USING ERRCODE='AV005'; END IF;
        WITH existing AS (
            SELECT a,ord FROM jsonb_array_elements(basis->'assignments') WITH ORDINALITY x(a,ord)
        ), edits AS (
            SELECT a,ord FROM jsonb_array_elements(body->'set') WITH ORDINALITY x(a,ord)
        ), merged AS (
            SELECT coalesce(e.a,o.a) rule, o.ord old_position, e.ord new_position
            FROM existing o FULL JOIN edits e ON o.a->'target'=e.a->'target'
            WHERE NOT EXISTS(SELECT FROM jsonb_array_elements(body->'remove') t WHERE t=o.a->'target')
        )
        SELECT coalesce(jsonb_agg(rule ORDER BY old_position,new_position),'[]'::jsonb) INTO derived FROM merged;
        IF derived IS DISTINCT FROM p_assignments OR EXISTS(
            SELECT FROM jsonb_array_elements(derived) a
                WHERE NOT coalesce((body#>'{design,templates}') ? (a->>'template'),false))
        THEN RAISE EXCEPTION 'Assignment mismatch' USING ERRCODE='AV003'; END IF;
        SELECT policy_principal_id INTO STRICT actor FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
        INSERT INTO site.site_design_revisions_v1(site_context,revision,design,reason,principal,run_id,
            instance,dispatch_key,input_sha256,media_bindings,plan_revision,assignments)
        VALUES(subject,base+1,body->'design',body->>'reason',actor,p_run,p_instance,p_dispatch,digest,
            pipeline.resolve_design_media_bindings_v1(body->'design',subject,pipeline.current_session_tenant_v1()),
            plan_number,derived) RETURNING * INTO r;
    END IF;
    RETURN jsonb_build_object('scope',body->'scope','summary',pipeline.site_design_summary_v1(r),
        'plan_revision',r.plan_revision,'assignments',r.assignments);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_site_design_v2(uuid,text,bytea,bytea,text,text,jsonb) FROM PUBLIC;

-- Resolve the pinned plan, including parents outside a partial preview.
-- Each page inherits the nearest branch rule. An exact exception wins.
CREATE FUNCTION pipeline.design_templates_v2(p_site text,p_revision bigint)
RETURNS jsonb LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    WITH RECURSIVE selected AS (
        SELECT d.assignments,a.plan,a.identities,d.design->>'default_template' AS fallback
        FROM site.site_design_revisions_v1 d JOIN site.architecture_revisions_v2 a
          ON (a.site_context,a.revision)=(d.site_context,d.plan_revision)
        WHERE d.site_context=p_site AND d.revision=p_revision
    ), rules AS (
        SELECT x#>>'{target,by}' AS selector, x->'target' AS target, x->>'template' AS template
        FROM selected, LATERAL jsonb_array_elements(assignments) x
    ), nodes AS (
        SELECT p->>'key' AS key,p->>'parent' AS parent,p->>'locale' AS locale,p->>'kind' AS kind,
            identities->(p->>'key')->>'page_node_key' AS id, fallback
        FROM selected, LATERAL jsonb_array_elements(plan->'pages') p
    ), tree AS (
        SELECT n.*,b.template AS inherited FROM nodes n LEFT JOIN rules b
            ON b.selector='branch' AND b.target->>'root'=n.key WHERE n.parent IS NULL
        UNION ALL
        SELECT n.*,coalesce(b.template,t.inherited) FROM tree t JOIN nodes n ON n.parent=t.key
            LEFT JOIN rules b ON b.selector='branch' AND b.target->>'root'=n.key
    )
    SELECT jsonb_object_agg(t.id,coalesce(p.template,t.inherited,l.template,k.template,t.fallback))
        FROM tree t
        LEFT JOIN rules p ON p.selector='page' AND p.target->>'key'=t.key
        LEFT JOIN rules l ON l.selector='locale' AND l.target->>'locale'=t.locale
        LEFT JOIN rules k ON k.selector='kind' AND k.target->>'kind'=t.kind
$$;
REVOKE ALL ON FUNCTION pipeline.design_templates_v2(text,bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.read_astro_snapshot_v1(
    p_tenant TEXT,p_site_key TEXT,p_design_revision BIGINT,p_pages JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_site TEXT:='site|'||p_site_key;
    v_scope JSONB;v_design JSONB;v_design_media JSONB;v_templates JSONB;v_bound_plan BIGINT;
    v_pages JSONB;v_media JSONB;v_routes JSONB;v_history JSONB;v_result JSONB;
    v_requested BIGINT;v_resolved BIGINT;v_assets BIGINT;v_found BIGINT;
BEGIN
    IF coalesce(octet_length(p_tenant),0) NOT BETWEEN 1 AND 128
       OR coalesce(p_site_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(p_design_revision,0)<1
       OR jsonb_typeof(p_pages) IS DISTINCT FROM 'array'
       OR jsonb_array_length(p_pages) NOT BETWEEN 1 AND 512
       OR octet_length(p_pages::text)>262144
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
            JOIN site.site_project_revisions_v1 r ON r.site_context=o.context_key
            WHERE o.tenant_id=p_tenant AND o.context_key=v_site)
    THEN RAISE EXCEPTION 'Astro snapshot scope or selection denied' USING ERRCODE='AV001'; END IF;
    IF EXISTS(SELECT 1 FROM jsonb_array_elements(p_pages) s
        WHERE jsonb_typeof(s) IS DISTINCT FROM 'object'
           OR s IS DISTINCT FROM jsonb_build_object('page_key',s->'page_key','revision_id',s->'revision_id')
           OR jsonb_typeof(s->'page_key') IS DISTINCT FROM 'string'
           OR jsonb_typeof(s->'revision_id') IS DISTINCT FROM 'string'
           OR coalesce(octet_length(s->>'page_key'),0) NOT BETWEEN 1 AND 128
           OR coalesce(octet_length(s->>'revision_id'),0) NOT BETWEEN 1 AND 128)
    THEN RAISE EXCEPTION 'Astro exact page selection denied' USING ERRCODE='AV001'; END IF;
    v_requested:=jsonb_array_length(p_pages);
    IF (SELECT count(DISTINCT s->>'page_key') FROM jsonb_array_elements(p_pages) s)<>v_requested
    THEN RAISE EXCEPTION 'Astro duplicate page selection' USING ERRCODE='AV001'; END IF;
    v_scope:=jsonb_build_object('tenant_id',p_tenant,'site_key',p_site_key);
    SELECT jsonb_build_object('scope',v_scope,'summary',pipeline.site_design_summary_v1(d),'design',d.design),
           d.media_bindings,d.plan_revision
        INTO v_design,v_design_media,v_bound_plan
        FROM site.site_design_revisions_v1 d
        WHERE d.site_context=v_site AND d.revision=p_design_revision;
    IF NOT FOUND THEN RAISE EXCEPTION 'Astro design revision unavailable' USING ERRCODE='AV005'; END IF;
    IF v_bound_plan IS NOT NULL THEN
        v_templates:=pipeline.design_templates_v2(v_site,p_design_revision);
        IF v_templates IS NULL OR EXISTS(
            SELECT FROM jsonb_array_elements(p_pages) s WHERE NOT (v_templates ? (s->>'page_key')))
        THEN RAISE EXCEPTION 'Selected page outside design plan' USING ERRCODE='AV005'; END IF;
    END IF;
    -- Recover only applied decisions from the existing finalized release
    -- ledger; a planning row or upload acknowledgement alone is not history.
    SELECT coalesce(jsonb_agg(h.receipt ORDER BY
        (h.receipt#>>'{page,page_key}') COLLATE "C",
        (h.receipt#>>'{plan,revision}')::bigint),'[]'::jsonb)
        INTO v_history
        FROM (
            SELECT DISTINCT route.value AS receipt
            FROM pipeline.publishing_finalizations_v1 f
            JOIN pipeline.publishing_delivery_attempts_v1 d USING(delivery_key)
            JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
            CROSS JOIN LATERAL jsonb_array_elements(a.approved_payload->'route_plans') route
            WHERE a.tenant_id=p_tenant AND a.context_key=v_site AND a.page_node_key IS NULL
              AND route.value#>>'{plan,action,kind}' IN ('move','retire')
        ) h;
    SELECT count(*),coalesce(jsonb_agg(jsonb_build_object(
        'url_path',effective.url_path,'locale',scope.locale,
        'template',v_templates->>n.page_node_key,'revision',jsonb_build_object(
            'page',v_scope||jsonb_build_object('page_key',n.page_node_key),
            'revision_id',r.revision_id,'number',r.authored_number,
            'base_revision_id',r.authored_base_revision_id,'principal',r.authored_principal,
            'reason',r.revision_reason,'content',r.body_payload,
            'dispatch_key',r.authored_dispatch_key,'input_sha256',r.authored_input_sha256),
        'media_bindings',coalesce((
            SELECT jsonb_agg(jsonb_build_object('font',NULL) || binding.value ORDER BY binding.position)
            FROM jsonb_array_elements(r.media_bindings) WITH ORDINALITY AS binding(value,position)
        ),'[]'::jsonb))
        ORDER BY effective.url_path COLLATE "C",n.page_node_key COLLATE "C"),'[]'::jsonb)
        INTO v_resolved,v_pages
        FROM jsonb_array_elements(p_pages) s
        JOIN site.page_nodes n ON n.page_node_key=s->>'page_key'
        JOIN site.cms_page_revisions r ON r.page_node_key=n.page_node_key
            AND r.revision_id=s->>'revision_id' AND r.authored_schema_revision=1
        CROSS JOIN LATERAL pipeline.authored_cms_page_scope_v1(v_site,n.page_node_key,p_tenant) scope
        LEFT JOIN LATERAL (
            SELECT m.revision,m.public_path,m.content_revision,m.action
            FROM site.page_route_revisions_v1 m
            WHERE m.site_context=v_site AND m.page_key=n.page_node_key
            ORDER BY m.revision DESC LIMIT 1
        ) route ON NOT EXISTS(SELECT 1 FROM jsonb_array_elements(v_history) h
            WHERE h#>>'{page,page_key}'=n.page_node_key
              AND (h#>>'{plan,revision}')::bigint=route.revision)
        CROSS JOIN LATERAL (
            SELECT rtrim(CASE WHEN route.action->>'kind'='move'
                THEN route.action->>'to_path' ELSE n.canonical_url_path END,'/')||'/' AS url_path
        ) effective
        -- A move projects the planned destination in the private preview,
        -- but only from the same authoritative live base. No public pointer
        -- is changed. Selected retired pages can still be inspected privately.
        WHERE route.action->>'kind' IS DISTINCT FROM 'move'
           OR EXISTS(SELECT 1 FROM pipeline.page_route_public_state_v1(
                v_site,n.page_node_key,p_tenant) live
                WHERE live.public_path=route.public_path
                  AND live.content_revision=route.content_revision);
    IF v_resolved<>v_requested
    THEN RAISE EXCEPTION 'Astro exact scoped authored revision unavailable' USING ERRCODE='AV005'; END IF;
    WITH pins AS (
        SELECT b->>'asset_key' AS asset_key,(b->>'revision')::bigint AS revision
            FROM jsonb_array_elements(v_design_media) b
        UNION
        SELECT b->>'asset_key',(b->>'revision')::bigint
            FROM jsonb_array_elements(v_pages) p
            CROSS JOIN LATERAL jsonb_array_elements(p->'media_bindings') b
    )
    SELECT count(*),count(m.receipt),
           coalesce(jsonb_agg(m.receipt ORDER BY pins.asset_key COLLATE "C",pins.revision)
               FILTER (WHERE m.receipt IS NOT NULL),'[]'::jsonb)
        INTO v_assets,v_found,v_media
        FROM pins LEFT JOIN site.media_library_revisions_v1 m
            ON m.site_context=v_site AND m.asset_key=pins.asset_key AND m.revision=pins.revision;
    IF v_assets<>v_found
    THEN RAISE EXCEPTION 'Astro pinned asset revision unavailable' USING ERRCODE='AV006'; END IF;
    -- Preserve the latest exact planning receipt for every affected page in
    -- this site, even when it is absent from the selected preview. This makes
    -- an intervening route decision change the same snapshot hash used by
    -- preparation, admission and delivery. Rendering is still independent.
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'page',v_scope||jsonb_build_object('page_key',r.page_key),
        'plan',jsonb_build_object('revision',r.revision,'public_path',r.public_path,
            'content_revision',r.content_revision,'action',r.action),
        'dispatch_key',r.dispatch_key) ORDER BY r.page_key COLLATE "C"),'[]'::jsonb)
        INTO v_routes
        FROM (
            SELECT DISTINCT ON (page_key COLLATE "C")
                page_key,revision,public_path,content_revision,action,dispatch_key
            FROM site.page_route_revisions_v1 WHERE site_context=v_site
            ORDER BY page_key COLLATE "C",revision DESC
        ) r
        WHERE NOT EXISTS(SELECT 1 FROM jsonb_array_elements(v_history) h
            WHERE h#>>'{page,page_key}'=r.page_key
              AND (h#>>'{plan,revision}')::bigint=r.revision);
    v_result:=jsonb_build_object('design',v_design,'design_media',v_design_media,
        'pages',v_pages,'media',v_media,'route_plans',v_routes,
        'published_route_plans',v_history);
    IF octet_length(v_result::text)>16777216
    THEN RAISE EXCEPTION 'Astro snapshot exceeds private build budget' USING ERRCODE='AV004'; END IF;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_astro_snapshot_v1(text,text,bigint,jsonb) FROM PUBLIC;

COMMIT;
