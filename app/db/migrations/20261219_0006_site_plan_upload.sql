-- Uploads never touch the visible plan until the normal revision writer succeeds.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE site.plan_parts_v1 (
    site_context text NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    workspace text NOT NULL,
    principal text NOT NULL,
    base_revision bigint NOT NULL CHECK (base_revision >= 0),
    upload_id text NOT NULL,
    part_index int NOT NULL,
    part_count int NOT NULL CHECK (part_count BETWEEN 1 AND 64),
    CHECK (part_index >= 0 AND part_index < part_count),
    part_sha256 text NOT NULL,
    pages jsonb NOT NULL,
    assignments jsonb NOT NULL,
    expires_at timestamptz NOT NULL DEFAULT (now()+interval '24 hours'),
    PRIMARY KEY (site_context,workspace,principal,base_revision,upload_id,part_index)
);
ALTER TABLE site.plan_parts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON site.plan_parts_v1 FROM PUBLIC;

-- One private revision writer for inline plans, uploads and route changes.
-- Its callers have authenticated the exact Temporal input and site.
CREATE FUNCTION pipeline.apply_architecture_v2(
    subject text,body jsonb,p_run uuid,p_instance text,p_dispatch text,digest text,
    projection jsonb,is_route boolean)
RETURNS jsonb LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE
    expected bigint:=(body->>'expected_revision')::bigint;
    r site.architecture_revisions_v2%ROWTYPE;
    ids jsonb; doc jsonb; decision jsonb; checksum text;
BEGIN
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
REVOKE ALL ON FUNCTION pipeline.apply_architecture_v2(text,jsonb,uuid,text,text,text,jsonb,boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.write_architecture_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_dispatch text,p_instance text,
    projection jsonb,is_route boolean)
RETURNS jsonb LANGUAGE plpgsql SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    subject text; expected bigint:=(body->>'expected_revision')::bigint;
    digest text:=encode(public.digest(p_input,'sha256'),'hex');
BEGIN
    IF coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$' OR expected IS NULL OR expected<0
       OR coalesce(octet_length(body->>'reason'),0) NOT BETWEEN 1 AND 2048
    THEN RAISE EXCEPTION 'Invalid plan request' USING ERRCODE='AV001'; END IF;
    subject:=pipeline.architecture_subject_v2(p_run,p_parent_run,p_parent,p_input,p_instance,
        CASE WHEN is_route THEN 'page_route.commit' ELSE 'site_plan.commit' END,
        CASE WHEN is_route THEN 'route_change' ELSE 'plan_change' END);
    RETURN pipeline.apply_architecture_v2(subject,body,p_run,p_instance,p_dispatch,digest,projection,is_route);
END;
$$;

-- First call stages a part or returns a complete document to the Rust owner.
-- The owner validates across all parts and supplies the projection in the same
-- transaction. Rebuild from the pinned rows, never from caller-supplied pages.
CREATE FUNCTION pipeline.upload_site_plan_v1(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_dispatch text,p_instance text,
    projection jsonb)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    body jsonb:=convert_from(p_input,'UTF8')::jsonb;
    act jsonb:=body->'action';
    subject text:='site|'||(body->>'site_key');
    tenant text:=pipeline.current_session_tenant_v1();
    ctx text; actor text;
    base bigint:=(body->>'expected_revision')::bigint;
    batch text:=body->>'upload_id';
    total int:=(body->>'part_count')::int;
    idx int:=(act->>'index')::int;
    hash text:=encode(public.digest(p_input,'sha256'),'hex');
    changes jsonb; receipt jsonb;
    chunks site.plan_parts_v1[];
BEGIN
    SELECT context_key,policy_principal_id INTO ctx,actor FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=tenant;
    IF actor IS NULL OR body->>'tenant_id' IS DISTINCT FROM tenant
       OR pipeline.site_architect_policy_context_matches_v1(ctx,subject,tenant) IS NOT TRUE
       OR NOT EXISTS(SELECT FROM site.site_project_revisions_v1 WHERE site_context=subject)
       OR coalesce(batch,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(total,0) NOT BETWEEN 1 AND 64 OR coalesce(base,-1)<0
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Invalid upload scope' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,subject,'planning.site_plan.upload',
        'postgres_store','postgres.site_plan.commit_v2','planning.plan_upload',1,1);
    PERFORM pg_advisory_xact_lock(hashtextextended('site-project|'||subject,0));
    -- A lost final response is recoverable after the staged data is gone.
    IF act->>'kind'='commit' AND EXISTS(SELECT FROM site.architecture_revisions_v2
        WHERE run_id=p_run AND instance=p_instance) THEN
        receipt:=pipeline.apply_architecture_v2(subject,body,p_run,p_instance,p_dispatch,hash,NULL,false);
        RETURN jsonb_build_object('status','committed','revision',receipt);
    END IF;
    IF coalesce((SELECT max(revision) FROM site.architecture_revisions_v2 WHERE site_context=subject),0)<>base
    THEN RAISE EXCEPTION 'Plan revision changed' USING ERRCODE='AV005'; END IF;
    DELETE FROM site.plan_parts_v1 WHERE site_context=subject AND (expires_at<=now() OR base_revision<base);

    IF act->>'kind'='part' THEN
        IF coalesce(idx,-1) NOT BETWEEN 0 AND total-1 OR projection IS NOT NULL
           OR jsonb_typeof(act->'pages') IS DISTINCT FROM 'array'
           OR jsonb_typeof(act->'assignments') IS DISTINCT FROM 'array'
        THEN RAISE EXCEPTION 'Invalid part' USING ERRCODE='AV001'; END IF;
        IF EXISTS(SELECT FROM site.plan_parts_v1 WHERE site_context=subject AND workspace=ctx
            AND principal=actor AND base_revision=base AND upload_id=batch
            AND (part_count<>total OR (part_index=idx AND part_sha256<>hash)))
        THEN RAISE EXCEPTION 'Part conflict' USING ERRCODE='AV005'; END IF;
        INSERT INTO site.plan_parts_v1(site_context,workspace,principal,base_revision,upload_id,
            part_index,part_count,part_sha256,pages,assignments)
        VALUES(subject,ctx,actor,base,batch,idx,total,hash,act->'pages',act->'assignments')
        ON CONFLICT DO NOTHING;
        IF (SELECT count(*) FROM site.plan_parts_v1 WHERE site_context=subject)>128
        THEN RAISE EXCEPTION 'Active upload capacity reached' USING ERRCODE='AV004'; END IF;
        RETURN jsonb_build_object('status','staged','upload_id',batch,'index',idx,'checksum',hash);
    END IF;

    IF act->>'kind' IS DISTINCT FROM 'commit' OR coalesce(octet_length(act->>'reason'),0) NOT BETWEEN 1 AND 2048
    THEN RAISE EXCEPTION 'Invalid upload action' USING ERRCODE='AV001'; END IF;
    SELECT array_agg(p ORDER BY part_index) INTO chunks FROM site.plan_parts_v1 p
        WHERE site_context=subject AND workspace=ctx AND principal=actor AND base_revision=base
            AND upload_id=batch AND part_count=total;
    IF cardinality(chunks) IS DISTINCT FROM total OR act->'checksums' IS DISTINCT FROM
        (SELECT jsonb_agg(part_sha256 ORDER BY part_index) FROM unnest(chunks))
    THEN RAISE EXCEPTION 'Parts missing or mismatched' USING ERRCODE='AV005'; END IF;
    IF (SELECT sum(jsonb_array_length(pages)) NOT BETWEEN 1 AND 1000
            OR sum(jsonb_array_length(assignments))>2000 FROM unnest(chunks))
    THEN RAISE EXCEPTION 'Plan capacity exceeded' USING ERRCODE='AV004'; END IF;
    changes:=jsonb_build_object('tenant_id',tenant,'site_key',body->>'site_key','expected_revision',base,
        'reason',act->>'reason','plan',jsonb_build_object(
            'pages',(SELECT jsonb_agg(item ORDER BY part_index,ord) FROM unnest(chunks),
                jsonb_array_elements(pages) WITH ORDINALITY AS x(item,ord)),
            'assignments',coalesce((SELECT jsonb_agg(item ORDER BY part_index,ord) FROM unnest(chunks),
                jsonb_array_elements(assignments) WITH ORDINALITY AS x(item,ord)),'[]'::jsonb),
            'experiment',act->'experiment','exceptions',act->'exceptions'));
    IF projection IS NULL THEN RETURN jsonb_build_object('changes',changes); END IF;
    receipt:=pipeline.apply_architecture_v2(subject,changes,p_run,p_instance,p_dispatch,hash,projection,false);
    DELETE FROM site.plan_parts_v1 WHERE site_context=subject AND base_revision=base;
    RETURN jsonb_build_object('status','committed','revision',receipt);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.upload_site_plan_v1(uuid,text,bytea,bytea,text,text,jsonb) FROM PUBLIC;
COMMIT;
