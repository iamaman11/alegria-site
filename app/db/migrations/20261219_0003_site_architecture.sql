-- A site revision binds the editorial decisions, stable page identities and
-- desired routes. Observed CMS addresses are changed only by publication.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE site.architecture_revisions_v2 (
    site_context text NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    revision bigint NOT NULL CHECK (revision>0),
    plan jsonb NOT NULL,
    identities jsonb NOT NULL,
    reason text NOT NULL,
    route jsonb,
    checksum text NOT NULL,
    run_id uuid NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance text NOT NULL,
    dispatch_key text NOT NULL,
    input_sha256 text NOT NULL,
    PRIMARY KEY (site_context,revision),
    UNIQUE (run_id,instance)
);
ALTER TABLE site.architecture_revisions_v2 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON site.architecture_revisions_v2 FROM PUBLIC;
CREATE TRIGGER architecture_immutable BEFORE UPDATE OR DELETE OR TRUNCATE ON site.architecture_revisions_v2
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.deny_tenant_ownership_mutation_v1();

-- A cursor must see the same V1 pages and CMS observations even after an
-- editor commits again. Cache bounded, expiring, content-addressed selections.
CREATE TABLE site.inventory_windows_v2 (
    site_context text NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    checksum text NOT NULL,
    revision bigint NOT NULL,
    filters jsonb NOT NULL,
    items jsonb NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (site_context,checksum)
);
ALTER TABLE site.inventory_windows_v2 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON site.inventory_windows_v2 FROM PUBLIC;

CREATE FUNCTION pipeline.architecture_subject_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_instance text,
    op text,artifact text)
RETURNS text LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    tenant text:=pipeline.current_session_tenant_v1();
    subject text:='site|'||(body->>'site_key');
    workspace text;
BEGIN
    SELECT context_key INTO workspace FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=tenant;
    IF tenant IS NULL OR body->>'tenant_id' IS DISTINCT FROM tenant
       OR coalesce(subject,'') COLLATE "C" !~ '^site[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR pipeline.site_architect_policy_context_matches_v1(workspace,subject,tenant) IS NOT TRUE
       OR NOT EXISTS(SELECT FROM site.site_project_revisions_v1 WHERE site_context=subject)
    THEN RAISE EXCEPTION 'Invalid site scope' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,subject,
        'planning.'||op,'postgres_store','postgres.'||op||'_v2','planning.'||artifact,2,1);
    RETURN subject;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.architecture_subject_v2(uuid,text,bytea,bytea,text,text,text) FROM PUBLIC;

-- Both function-only and legacy writers must provision exactly an owned topic.
CREATE OR REPLACE FUNCTION site.guard_topic_scope_identity_v1()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF TG_OP='UPDATE' AND (OLD.subject_kind='topic' OR NEW.subject_kind='topic') THEN
        IF (OLD.scope_signature,OLD.subject_kind,OLD.context_key,OLD.market,OLD.locale,
            OLD.site_key,OLD.topic_key,OLD.country_code,OLD.visa_type,OLD.applicant_profile)
           IS DISTINCT FROM
           (NEW.scope_signature,NEW.subject_kind,NEW.context_key,NEW.market,NEW.locale,
            NEW.site_key,NEW.topic_key,NEW.country_code,NEW.visa_type,NEW.applicant_profile)
        THEN RAISE EXCEPTION 'topic site scope identity is immutable' USING ERRCODE='AV001'; END IF;
    ELSIF TG_OP='INSERT' AND NEW.subject_kind='topic' THEN
        IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname=session_user AND (rolsuper OR rolcreaterole))
        THEN RETURN NEW; END IF;
        IF current_user=session_user
           OR NOT EXISTS(SELECT FROM pg_proc WHERE oid IN (
               'pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text)'::regprocedure,
               'pipeline.commit_site_plan_v2(uuid,text,bytea,bytea,text,text,jsonb)'::regprocedure)
               AND pg_get_userbyid(proowner)=current_user AND has_function_privilege(session_user,oid,'EXECUTE'))
           OR has_column_privilege(session_user,'site.site_scopes','context_key','INSERT')
           OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
              WHERE o.context_key=NEW.context_key AND o.tenant_id=pipeline.current_session_tenant_v1())
           OR NOT EXISTS(SELECT 1 FROM site.site_topic_revisions_v1 t
              JOIN LATERAL (SELECT s.project FROM site.site_project_revisions_v1 s
                  WHERE s.site_context=t.site_context ORDER BY s.revision DESC LIMIT 1) p ON TRUE
              WHERE t.topic_context=NEW.context_key AND p.project->'locales' ? NEW.locale)
        THEN RAISE EXCEPTION 'topic site scope provisioning denied' USING ERRCODE='AV001'; END IF;
    END IF;
    RETURN NEW;
END;
$$;

-- Serialize with legacy plan and published-route writers. Never move or
-- remove a page as a side effect of a title, menu or assignment edit.
CREATE FUNCTION pipeline.project_site_plan_v2(subject text, body jsonb, ids jsonb, prior jsonb, prior_ids jsonb)
RETURNS void LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    pages jsonb:=body#>'{plan,pages}';
    p jsonb; ident jsonb; k text; ctx text; project jsonb; markets jsonb;
    v_scope text; v_node text; parent_node text; depth int; path text;
    old_node site.page_nodes%ROWTYPE;
BEGIN
    SELECT s.project,s.brief->'markets' INTO project,markets FROM site.site_project_revisions_v1 s
        WHERE site_context=subject ORDER BY revision DESC LIMIT 1;
    IF jsonb_typeof(pages) IS DISTINCT FROM 'array' OR ids IS NULL
       OR jsonb_array_length(pages) NOT BETWEEN 1 AND 1000 OR jsonb_array_length(pages)<>(SELECT count(*) FROM jsonb_object_keys(ids))
       OR EXISTS(SELECT FROM jsonb_each(prior_ids) old WHERE ids->old.key IS DISTINCT FROM old.value)
       OR EXISTS(SELECT FROM jsonb_array_elements(prior->'pages') old
           WHERE NOT EXISTS(SELECT FROM jsonb_array_elements(pages) n
             WHERE n->>'key'=old->>'key' AND n->>'path'=old->>'path'))
    THEN RAISE EXCEPTION 'Page identity or path changed' USING ERRCODE='AV005'; END IF;
    IF EXISTS(SELECT FROM jsonb_array_elements(body#>'{plan,assignments}') a
        WHERE NOT (project->'locales' ? (a->>'locale')) OR (markets IS NOT NULL AND NOT markets ? (a->>'market')))
    THEN RAISE EXCEPTION 'Unknown target edition' USING ERRCODE='AV001'; END IF;

    -- Walk from roots so that each parent exists when a child is inserted.
    FOR p,depth IN
        WITH RECURSIVE tree(item,d) AS (
            SELECT x,1 FROM jsonb_array_elements(pages) x WHERE x->>'parent' IS NULL
            UNION ALL
            SELECT x,t.d+1 FROM tree t JOIN jsonb_array_elements(pages) x ON x->>'parent'=t.item->>'key'
            WHERE t.d<1000
        ) SELECT item,d FROM tree ORDER BY d,item->>'key'
    LOOP
        k:=p->>'key'; ident:=ids->k; v_scope:=ident->>'scope'; v_node:=ident->>'page_node_key';
        ctx:='topic|'||(body->>'site_key')||'|'||(p->>'topic_key');
        -- V1 snapshots contain a single scope. Keep cross-topic edges in
        -- the whole-site document and mount each subtree at its real depth.
        parent_node:=CASE WHEN ids->(p->>'parent')->>'scope'=v_scope
            THEN ids->(p->>'parent')->>'page_node_key' END;
        path:=lower(rtrim(p->>'path','/'));
        IF NOT (project->'locales' ? (p->>'locale')) OR (markets IS NOT NULL AND NOT markets ? (p->>'market'))
           OR NOT EXISTS(SELECT FROM site.site_topic_revisions_v1 t
               JOIN pipeline.tenant_context_ownership o ON t.topic_context=o.context_key
               WHERE t.site_context=subject AND t.topic_context=ctx AND o.tenant_id=body->>'tenant_id')
        THEN RAISE EXCEPTION 'Unknown plan topic or edition' USING ERRCODE='AV001'; END IF;

        INSERT INTO site.site_scopes(scope_signature,market,locale,subject_kind,site_key,topic_key,context_key)
        VALUES(v_scope,lower(p->>'market'),p->>'locale','topic',body->>'site_key',p->>'topic_key',ctx)
        ON CONFLICT (scope_signature) DO NOTHING;
        IF NOT EXISTS(SELECT FROM site.site_scopes s WHERE s.scope_signature=v_scope AND s.context_key=ctx
            AND s.market=lower(p->>'market') AND s.locale=p->>'locale' AND s.status='active')
        THEN RAISE EXCEPTION 'Invalid plan scope' USING ERRCODE='AV001'; END IF;
        IF EXISTS(SELECT FROM site.page_nodes n JOIN site.site_scopes s USING(scope_signature)
            WHERE s.site_key=body->>'site_key' AND n.page_node_key<>v_node
              AND lower(rtrim(n.canonical_url_path,'/'))=path)
           OR EXISTS(SELECT FROM site.page_route_revisions_v1 r WHERE r.site_context=subject
              AND r.action->>'kind'='move' AND lower(rtrim(r.action->>'to_path','/'))=path
              AND NOT EXISTS(SELECT FROM site.page_route_revisions_v1 newer
                  WHERE newer.page_key=r.page_key AND newer.revision>r.revision))
           OR EXISTS(SELECT FROM site.architecture_revisions_v2 r WHERE r.site_context=subject
              AND lower(rtrim(r.route->>'destination','/'))=path AND r.route->>'page_key'<>k
              AND r.route#>>'{action,kind}'='move')
        THEN RAISE EXCEPTION 'Path already reserved' USING ERRCODE='AV005'; END IF;

        SELECT * INTO old_node FROM site.page_nodes WHERE page_node_key=v_node;
        IF FOUND AND (old_node.scope_signature<>v_scope OR old_node.canonical_url_path<>p->>'path'
            OR old_node.derivation_version<>'site_plan@2'
            OR (old_node.lifecycle_state<>'planned' AND
                 (old_node.parent_page_node_key IS DISTINCT FROM parent_node OR old_node.hierarchy_depth<>depth)))
        THEN RAISE EXCEPTION 'Page changed outside plan' USING ERRCODE='AV005'; END IF;
        INSERT INTO site.page_nodes(page_node_key,scope_signature,page_type_key,dominant_intent,
            canonical_slug,canonical_url_path,parent_page_node_key,hierarchy_depth,menu_group,
            canonical_url_family,lifecycle_state,derivation_version)
        VALUES(v_node,v_scope,ident->>'page_type',ident->>'intent',ident->>'slug',p->>'path',
            parent_node,depth,coalesce(p#>>'{menu,group}','site'),
            CASE WHEN parent_node IS NULL THEN 'site_root' ELSE 'site_child' END,'planned','site_plan@2')
        ON CONFLICT (page_node_key) DO UPDATE SET parent_page_node_key=excluded.parent_page_node_key,
            hierarchy_depth=excluded.hierarchy_depth,menu_group=excluded.menu_group,
            canonical_url_family=excluded.canonical_url_family,updated_at=now();
    END LOOP;
    IF EXISTS(SELECT FROM jsonb_each(ids) i WHERE NOT EXISTS(
        SELECT FROM site.page_nodes n WHERE n.page_node_key=i.value->>'page_node_key'
        AND n.scope_signature=i.value->>'scope'))
    THEN RAISE EXCEPTION 'Incomplete site tree' USING ERRCODE='AV005'; END IF;
    UPDATE site.site_scopes s SET page_count=(SELECT count(*) FROM site.page_nodes n
        WHERE n.scope_signature=s.scope_signature),updated_at=now()
        WHERE s.site_key=body->>'site_key' AND s.scope_signature IN (SELECT value->>'scope' FROM jsonb_each(ids));
END;
$$;
REVOKE ALL ON FUNCTION pipeline.project_site_plan_v2(text,jsonb,jsonb,jsonb,jsonb) FROM PUBLIC;

CREATE FUNCTION pipeline.plan_route_decision_v2(
    subject text,body jsonb,plan jsonb,ids jsonb)
RETURNS jsonb LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    k text:=body->>'page_key'; node text:=ids->k->>'page_node_key';
    act jsonb:=body->'action'; target text:=act->>'target'; destination text;
    original text; content text; links jsonb;
BEGIN
    SELECT p.canonical_url_path,c.current_revision_id INTO original,content
    FROM site.page_nodes p JOIN site.site_scopes s USING(scope_signature)
    LEFT JOIN site.cms_pages c ON c.page_node_key=p.page_node_key
    WHERE p.page_node_key=node AND s.site_key=body->>'site_key'
      AND p.scope_signature=ids->k->>'scope' AND s.status='active';
    IF NOT FOUND OR original IS DISTINCT FROM body->>'expected_path'
        OR content IS DISTINCT FROM body->>'expected_content_revision'
        OR EXISTS(SELECT FROM site.page_route_revisions_v1 r WHERE r.page_key=node
            AND r.action->>'kind'<>'keep' AND NOT EXISTS(SELECT FROM site.page_route_revisions_v1 n
                WHERE n.page_key=r.page_key AND n.revision>r.revision))
        OR EXISTS(SELECT FROM site.architecture_revisions_v2 r WHERE r.site_context=subject
            AND (r.route->>'page_key'=k OR r.route#>>'{action,target}'=k))
    THEN RAISE EXCEPTION 'Stale or chained route' USING ERRCODE='AV005'; END IF;
    CASE act->>'kind'
    WHEN 'move' THEN
        destination:=act->>'path';
        IF EXISTS(SELECT FROM site.page_nodes n JOIN site.site_scopes s USING(scope_signature)
                 WHERE s.site_key=body->>'site_key' AND lower(rtrim(n.canonical_url_path,'/'))=lower(rtrim(destination,'/')))
           OR EXISTS(SELECT FROM site.architecture_revisions_v2 r WHERE r.site_context=subject
                 AND lower(rtrim(r.route->>'destination','/'))=lower(rtrim(destination,'/')))
           OR EXISTS(SELECT FROM site.page_route_revisions_v1 r WHERE r.site_context=subject
                 AND lower(rtrim(r.action->>'to_path','/'))=lower(rtrim(destination,'/')))
        THEN RAISE EXCEPTION 'Destination reserved' USING ERRCODE='AV005'; END IF;
    WHEN 'merge' THEN
        SELECT n.canonical_url_path INTO destination FROM site.page_nodes n JOIN site.site_scopes s USING(scope_signature)
            WHERE n.page_node_key=ids->target->>'page_node_key' AND s.site_key=body->>'site_key'
            AND n.lifecycle_state NOT IN ('deprecated','blocked');
        IF destination IS NULL OR target=k OR EXISTS(
            SELECT FROM site.page_route_revisions_v1 m WHERE m.page_key=ids->target->>'page_node_key'
              AND m.action->>'kind'<>'keep' AND NOT EXISTS(SELECT FROM site.page_route_revisions_v1 newer
                  WHERE newer.page_key=m.page_key AND newer.revision>m.revision))
           OR EXISTS(SELECT FROM site.architecture_revisions_v2 r
            WHERE r.site_context=subject AND r.route->>'page_key'=target)
        THEN RAISE EXCEPTION 'Merge target missing or redirected' USING ERRCODE='AV005'; END IF;
    WHEN 'retire' THEN destination:=NULL;
    ELSE RAISE EXCEPTION 'Unknown route' USING ERRCODE='AV001';
    END CASE;
    WITH incoming AS (
        SELECT p->>'key' AS source FROM jsonb_array_elements(plan->'pages') p
            WHERE p->'links' ? k OR p->>'parent'=k
        UNION
        SELECT coalesce(i.key,l.source_page_key) FROM site.link_recommendations l
            JOIN site.page_nodes n ON n.page_node_key=l.source_page_key
            JOIN site.site_scopes s ON s.scope_signature=n.scope_signature
            LEFT JOIN jsonb_each(ids) i ON i.value->>'page_node_key'=n.page_node_key
            WHERE s.site_key=body->>'site_key' AND l.target_page_key=node
              AND l.status IN ('accepted','applied')
    ) SELECT coalesce(jsonb_agg(source ORDER BY source),'[]') INTO links FROM incoming;
    RETURN jsonb_build_object('page_key',k,'old_path',original,'action',act,'destination',destination,
        'response',CASE WHEN destination IS NULL THEN 410 ELSE 301 END,
        'affected_links',links,'content_revision',content);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.plan_route_decision_v2(text,jsonb,jsonb,jsonb) FROM PUBLIC;

CREATE FUNCTION pipeline.write_architecture_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_dispatch text,p_instance text,
    projection jsonb,is_route boolean)
RETURNS jsonb LANGUAGE plpgsql SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    subject text; expected bigint:=(body->>'expected_revision')::bigint;
    r site.architecture_revisions_v2%ROWTYPE;
    digest text:=encode(public.digest(p_input,'sha256'),'hex');
    ids jsonb; doc jsonb; decision jsonb; checksum text;
BEGIN
    IF coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$' OR expected IS NULL OR expected<0
       OR coalesce(octet_length(body->>'reason'),0) NOT BETWEEN 1 AND 2048
    THEN RAISE EXCEPTION 'Invalid plan request' USING ERRCODE='AV001'; END IF;
    subject:=pipeline.architecture_subject_v2(p_run,p_parent_run,p_parent,p_input,p_instance,
        CASE WHEN is_route THEN 'page_route.commit' ELSE 'site_plan.commit' END,
        CASE WHEN is_route THEN 'route_change' ELSE 'plan_change' END);
    PERFORM pg_advisory_xact_lock(hashtextextended('site-project|'||subject,0));
    LOCK TABLE site.site_scopes,site.page_nodes,site.cms_pages,site.link_recommendations,site.page_route_revisions_v1
        IN SHARE ROW EXCLUSIVE MODE;
    SELECT * INTO r FROM site.architecture_revisions_v2 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF r.site_context<>subject OR r.dispatch_key<>p_dispatch OR r.input_sha256<>digest
            OR (r.route IS NOT NULL)<>is_route OR r.revision<>expected+1
        THEN RAISE EXCEPTION 'Plan receipt mismatch' USING ERRCODE='AV003'; END IF;
    ELSE
        SELECT * INTO r FROM site.architecture_revisions_v2 WHERE site_context=subject ORDER BY revision DESC LIMIT 1;
        IF coalesce(r.revision,0)<>expected OR (is_route AND expected=0)
        THEN RAISE EXCEPTION 'Plan revision changed' USING ERRCODE='AV005'; END IF;
        IF is_route THEN
            ids:=r.identities; doc:=r.plan;
            decision:=pipeline.plan_route_decision_v2(subject,body,doc,ids);
        ELSE
            doc:=body->'plan';
            SELECT jsonb_object_agg(p->>'key', projection->(ord::int-1)) INTO ids
                FROM jsonb_array_elements(doc->'pages') WITH ORDINALITY AS pages(p,ord);
            PERFORM pipeline.project_site_plan_v2(subject,body,ids,r.plan,r.identities);
        END IF;
        checksum:=encode(public.digest(convert_to(jsonb_build_array(subject,expected+1,r.checksum,body,ids,decision)::text,
            'UTF8'),'sha256'),'hex');
        INSERT INTO site.architecture_revisions_v2(site_context,revision,plan,identities,reason,route,checksum,
            run_id,instance,dispatch_key,input_sha256)
        VALUES(subject,expected+1,doc,ids,body->>'reason',decision,checksum,p_run,p_instance,p_dispatch,digest)
        RETURNING * INTO r;
    END IF;
    RETURN jsonb_build_object('tenant_id',body->>'tenant_id','site_key',body->>'site_key',
        'revision',r.revision,'dispatch_key',p_dispatch,'checksum',r.checksum,'route',r.route);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.write_architecture_v2(uuid,text,bytea,bytea,text,text,jsonb,boolean) FROM PUBLIC;

CREATE FUNCTION pipeline.commit_site_plan_v2(uuid,text,bytea,bytea,text,text,jsonb)
RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT pipeline.write_architecture_v2($1,$2,$3,$4,$5,$6,$7,false)
$$;
CREATE FUNCTION pipeline.commit_page_route_v2(uuid,text,bytea,bytea,text,text)
RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT pipeline.write_architecture_v2($1,$2,$3,$4,$5,$6,NULL,true)
$$;
REVOKE ALL ON FUNCTION pipeline.commit_site_plan_v2(uuid,text,bytea,bytea,text,text,jsonb),
    pipeline.commit_page_route_v2(uuid,text,bytea,bytea,text,text) FROM PUBLIC;

-- Enforce the desired URL namespace in the other direction as well.
CREATE FUNCTION site.check_architecture_route_v2() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE subject text; path text; node text;
BEGIN
    IF TG_TABLE_NAME='page_nodes' THEN
        IF TG_OP='UPDATE' AND OLD.derivation_version='site_plan@2'
           AND (OLD.scope_signature,OLD.canonical_url_path,OLD.parent_page_node_key,OLD.menu_group,
                OLD.page_type_key,OLD.dominant_intent,OLD.hierarchy_depth)
           IS DISTINCT FROM
               (NEW.scope_signature,NEW.canonical_url_path,NEW.parent_page_node_key,NEW.menu_group,
                NEW.page_type_key,NEW.dominant_intent,NEW.hierarchy_depth)
           AND NOT has_function_privilege(session_user,
                'pipeline.commit_site_plan_v2(uuid,text,bytea,bytea,text,text,jsonb)','EXECUTE')
        THEN RAISE EXCEPTION 'Revisioned page requires a site plan change' USING ERRCODE='AV005'; END IF;
        SELECT 'site|'||s.site_key INTO subject FROM site.site_scopes s WHERE s.scope_signature=NEW.scope_signature;
        path:=NEW.canonical_url_path;
    ELSE
        subject:=NEW.site_context; path:=NEW.action->>'to_path'; node:=NEW.page_key;
    END IF;
    IF EXISTS(SELECT FROM site.architecture_revisions_v2 r WHERE r.site_context=subject AND r.route IS NOT NULL
       AND ((r.route#>>'{action,kind}'='move' AND lower(rtrim(r.route->>'destination','/'))=lower(rtrim(path,'/')))
          OR r.identities->(r.route->>'page_key')->>'page_node_key'=node
          OR r.identities->(r.route#>>'{action,target}')->>'page_node_key'=node))
    THEN RAISE EXCEPTION 'Reserved route' USING ERRCODE='AV005'; END IF;
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION site.check_architecture_route_v2() FROM PUBLIC;
CREATE TRIGGER architecture_path_v2 BEFORE INSERT OR UPDATE OF canonical_url_path,scope_signature,parent_page_node_key,menu_group,
    page_type_key,dominant_intent,hierarchy_depth ON site.page_nodes
    FOR EACH ROW EXECUTE FUNCTION site.check_architecture_route_v2();
CREATE TRIGGER architecture_route_v2 BEFORE INSERT ON site.page_route_revisions_v1
    FOR EACH ROW EXECUTE FUNCTION site.check_architecture_route_v2();

CREATE FUNCTION pipeline.architecture_page_v2(body jsonb,rev bigint,checksum text,rows_json jsonb)
RETURNS jsonb LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    start_at bigint:=(body->>'offset')::bigint; n int:=(body->>'limit')::int;
    total int:=jsonb_array_length(rows_json);
    ref jsonb:=jsonb_build_object('revision',rev,'checksum',checksum);
    items jsonb;
BEGIN
    IF n IS NULL OR n NOT BETWEEN 1 AND 50 OR start_at IS NULL OR start_at NOT BETWEEN 0 AND total
       OR (start_at>0 AND body#>>'{snapshot,checksum}' IS NULL)
       OR (body->>'snapshot' IS NOT NULL AND body->'snapshot'<>ref)
    THEN RAISE EXCEPTION 'Invalid or stale selection' USING ERRCODE='AV005'; END IF;
    SELECT coalesce(jsonb_agg(x ORDER BY ord),'[]') INTO items
        FROM jsonb_array_elements(rows_json) WITH ORDINALITY AS selection(x,ord)
        WHERE ord>start_at AND ord<=start_at+n;
    IF octet_length(items::text)>524288 THEN RAISE EXCEPTION 'Reduce page limit' USING ERRCODE='AV004'; END IF;
    RETURN jsonb_build_object('tenant_id',body->>'tenant_id','site_key',body->>'site_key',
        'snapshot',ref,'total',total,'items',items,
        'next_offset',CASE WHEN start_at+n<total THEN start_at+n END);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.architecture_page_v2(jsonb,bigint,text,jsonb) FROM PUBLIC;

CREATE FUNCTION pipeline.read_site_plan_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_instance text)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    subject text; selection jsonb; page jsonb; field text; hash text;
    rev bigint:=coalesce(body#>>'{snapshot,revision}',body->>'revision')::bigint;
    r site.architecture_revisions_v2%ROWTYPE;
BEGIN
    subject:=pipeline.architecture_subject_v2(p_run,p_parent_run,p_parent,p_input,p_instance,'site_plan.read','view_query');
    SELECT * INTO r FROM site.architecture_revisions_v2 a WHERE a.site_context=subject
        AND (rev IS NULL OR a.revision=rev) ORDER BY a.revision DESC LIMIT 1;
    IF NOT FOUND AND coalesce(rev,0)<>0 THEN RAISE EXCEPTION 'Unknown site revision' USING ERRCODE='AV005'; END IF;
    rev:=coalesce(r.revision,0);
    CASE body->>'view'
    WHEN 'pages' THEN field:='pages'; selection:=r.plan->'pages';
    WHEN 'menu' THEN
        field:='pages';
        SELECT jsonb_agg(p ORDER BY p->>'market',p->>'locale',p#>>'{menu,group}',
            (p#>>'{menu,pinned}')::boolean DESC,(p#>>'{menu,position}')::int,p->>'key') INTO selection
            FROM jsonb_array_elements(r.plan->'pages') p WHERE p->>'menu' IS NOT NULL;
    WHEN 'assignments' THEN field:='assignments'; selection:=r.plan->'assignments';
    WHEN 'deferred' THEN
        field:='assignments';
        SELECT jsonb_agg(a ORDER BY a->>'group') INTO selection FROM jsonb_array_elements(r.plan->'assignments') a
            WHERE a->>'page' IS NULL;
    WHEN 'routes' THEN
        field:='routes';
        SELECT jsonb_agg(a.route ORDER BY a.revision) INTO selection FROM site.architecture_revisions_v2 a
            WHERE a.site_context=subject AND a.revision<=rev AND a.route IS NOT NULL;
    WHEN 'history' THEN
        field:='history';
        SELECT jsonb_agg(jsonb_build_object('revision',a.revision,'reason',a.reason,'checksum',a.checksum,
            'route',a.route) ORDER BY a.revision DESC) INTO selection FROM site.architecture_revisions_v2 a
            WHERE a.site_context=subject AND a.revision<=rev;
    ELSE RAISE EXCEPTION 'Invalid view' USING ERRCODE='AV001';
    END CASE;
    hash:=encode(public.digest(convert_to(jsonb_build_array(subject,r.checksum,body->>'view')::text,'UTF8'),'sha256'),'hex');
    page:=pipeline.architecture_page_v2(body,rev,hash,coalesce(selection,'[]'));
    RETURN (page-'items') || jsonb_build_object('reason',r.reason,'experiment',r.plan->'experiment',
        'exceptions',coalesce(r.plan->'exceptions','[]'),'pages','[]'::jsonb,'assignments','[]'::jsonb,
        'routes','[]'::jsonb,'history','[]'::jsonb) || jsonb_build_object(field,page->'items');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_site_plan_v2(uuid,text,bytea,bytea,text) FROM PUBLIC;

CREATE FUNCTION pipeline.read_site_inventory_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_instance text)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    subject text; selection jsonb; rev bigint; hash text:=body#>>'{snapshot,checksum}';
    v_filters jsonb:=jsonb_build_array(body->>'topic_key',body->>'market',body->>'locale');
BEGIN
    subject:=pipeline.architecture_subject_v2(p_run,p_parent_run,p_parent,p_input,p_instance,'site_inventory.read','inventory_query');
    IF body->>'topic_key' IS NOT NULL AND NOT EXISTS(SELECT FROM site.site_topic_revisions_v1 t
        WHERE t.site_context=subject AND t.topic_context='topic|'||(body->>'site_key')||'|'||(body->>'topic_key'))
    THEN RAISE EXCEPTION 'Unknown topic' USING ERRCODE='AV001'; END IF;
    IF hash IS NOT NULL THEN
        SELECT w.revision,w.items INTO rev,selection FROM site.inventory_windows_v2 w
            WHERE w.site_context=subject AND w.checksum=hash AND w.filters=v_filters
              AND w.expires_at>now();
        IF NOT FOUND THEN RAISE EXCEPTION 'Inventory reference expired or mismatched' USING ERRCODE='AV005'; END IF;
    ELSE
        PERFORM pg_advisory_xact_lock(hashtextextended('site-inventory|'||subject,0));
        DELETE FROM site.inventory_windows_v2 WHERE site_context=subject AND expires_at<=now();
        WITH latest AS (
            SELECT revision,identities,plan FROM site.architecture_revisions_v2 WHERE site_context=subject
                ORDER BY revision DESC LIMIT 1
        ), authored AS (
            SELECT i.key,i.value->>'page_node_key' AS id,p->>'market' AS market,p->>'parent' AS parent
            FROM latest l,jsonb_each(l.identities) i,jsonb_array_elements(l.plan->'pages') p WHERE p->>'key'=i.key
        ), visible AS (
            SELECT n.page_node_key AS id,jsonb_build_object('key',coalesce(a.key,n.page_node_key),
                'page_node_key',n.page_node_key,'topic_key',s.topic_key,'market',coalesce(a.market,s.market),
                'locale',s.locale,'path',n.canonical_url_path,'parent',coalesce(a.parent,n.parent_page_node_key),
                'lifecycle',n.lifecycle_state,'content_revision',c.current_revision_id) AS item
            FROM site.site_scopes s JOIN site.page_nodes n USING(scope_signature)
            JOIN pipeline.tenant_context_ownership o ON o.context_key=s.context_key AND o.tenant_id=body->>'tenant_id'
            LEFT JOIN authored a ON a.id=n.page_node_key
            LEFT JOIN site.cms_pages c ON c.page_node_key=n.page_node_key AND c.scope_signature=s.scope_signature
            WHERE s.site_key=body->>'site_key' AND s.subject_kind='topic'
              AND (body->>'topic_key' IS NULL OR s.topic_key=body->>'topic_key')
              AND (body->>'locale' IS NULL OR s.locale=body->>'locale')
              AND (body->>'market' IS NULL OR coalesce(a.market,s.market)=body->>'market')
            LIMIT 10001
        )
        SELECT coalesce((SELECT revision FROM latest),0),coalesce(jsonb_agg(item ORDER BY id COLLATE "C"),'[]')
            INTO rev,selection FROM visible;
        hash:=encode(public.digest(convert_to(jsonb_build_array(subject,rev,v_filters,selection)::text,'UTF8'),'sha256'),'hex');
        IF jsonb_array_length(selection)>10000 OR octet_length(selection::text)>16777216
           OR (SELECT count(*) FROM site.inventory_windows_v2 w WHERE w.site_context=subject AND w.checksum<>hash)>=32
        THEN RAISE EXCEPTION 'Narrow selection or wait for expiry' USING ERRCODE='AV004'; END IF;
        INSERT INTO site.inventory_windows_v2 VALUES(subject,hash,rev,v_filters,selection,now()+interval '24 hours')
            ON CONFLICT DO NOTHING;
    END IF;
    RETURN pipeline.architecture_page_v2(body,rev,hash,selection);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_site_inventory_v2(uuid,text,bytea,bytea,text) FROM PUBLIC;
COMMIT;
