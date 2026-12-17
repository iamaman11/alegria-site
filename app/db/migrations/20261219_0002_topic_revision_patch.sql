BEGIN;
SET LOCAL lock_timeout='5s';

-- V1 and V2 share a revision stream and a per-topic lock. Neither can
-- overwrite a concurrent change made using the other contract.
CREATE FUNCTION pipeline.commit_site_topic_v2(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_dispatch text,p_instance text)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    v_tenant text:=pipeline.current_session_tenant_v1();
    v_workspace text; v_site text; v_context text; v_hash text;
    body jsonb; delta jsonb; v_topic jsonb; expected bigint;
    r site.site_topic_revisions_v1%ROWTYPE;
BEGIN
    IF octet_length(p_input)>65536 OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Invalid topic input' USING ERRCODE='AV001'; END IF;
    body:=convert_from(p_input,'UTF8')::jsonb;
    SELECT context_key INTO v_workspace FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant;
    IF v_tenant IS NULL OR body->>'tenant_id' IS DISTINCT FROM v_tenant
       OR jsonb_typeof(body->'tenant_id') IS DISTINCT FROM 'string'
       OR coalesce(v_workspace,'') COLLATE "C" !~ '^workspace[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR jsonb_typeof(body->'site_key') IS DISTINCT FROM 'string'
       OR (body->>'site_key') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR jsonb_typeof(body->'topic_key') IS DISTINCT FROM 'string'
       OR (body->>'topic_key') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
    THEN RAISE EXCEPTION 'Invalid topic identity' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_workspace,
        'site.topic.commit','postgres_store','postgres.site.topic.edit','site.topic.revision_patch',2,1);
    v_site:='site|'||(body->>'site_key');
    v_context:='topic|'||(body->>'site_key')||'|'||(body->>'topic_key');
    IF NOT pipeline.site_architect_policy_context_matches_v1(v_workspace,v_site,v_tenant)
    THEN RAISE EXCEPTION 'Topic site denied' USING ERRCODE='AV001'; END IF;

    delta:=body-ARRAY['tenant_id','site_key','topic_key','expected_revision'];
    IF jsonb_typeof(body->'expected_revision') IS DISTINCT FROM 'number'
       OR (body->>'expected_revision') !~ '^[0-9]{1,19}$'
       OR (body->>'expected_revision')::numeric>=9223372036854775807
       OR delta-ARRAY['title','purpose']<>'{}'::jsonb
       OR jsonb_strip_nulls(delta)='{}'::jsonb
    THEN RAISE EXCEPTION 'Invalid topic patch' USING ERRCODE='AV001'; END IF;
    expected:=(body->>'expected_revision')::bigint;
    v_hash:=encode(public.digest(p_input,'sha256'),'hex');
    PERFORM pg_advisory_xact_lock(hashtextextended('site-topic|'||v_context,0));
    SELECT * INTO r FROM site.site_topic_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF r.topic_context<>v_context OR r.site_context<>v_site OR r.input_sha256<>v_hash
           OR r.dispatch_key<>p_dispatch OR r.revision<>expected+1
        THEN RAISE EXCEPTION 'Topic receipt conflict' USING ERRCODE='AV003'; END IF;
        v_topic:=r.topic;
    ELSE
        SELECT * INTO r FROM site.site_topic_revisions_v1
            WHERE topic_context=v_context AND site_context=v_site ORDER BY revision DESC LIMIT 1;
        IF coalesce(r.revision,0)<>expected
        THEN RAISE EXCEPTION 'Stale topic revision' USING ERRCODE='AV005'; END IF;
        IF expected>0 AND NOT pipeline.site_architect_policy_context_matches_v1(v_workspace,v_context,v_tenant)
        THEN RAISE EXCEPTION 'Topic scope denied' USING ERRCODE='AV001'; END IF;
        v_topic:=coalesce(r.topic,'{}'::jsonb) || jsonb_strip_nulls(delta) ||
            jsonb_build_object('site_key',body->>'site_key','topic_key',body->>'topic_key','revision',expected+1);
        IF jsonb_typeof(v_topic->'title') IS DISTINCT FROM 'string'
           OR octet_length(v_topic->>'title') NOT BETWEEN 1 AND 256
           OR btrim(v_topic->>'title') IS DISTINCT FROM v_topic->>'title'
           OR (v_topic->>'title') ~ '[[:cntrl:]]'
           OR jsonb_typeof(v_topic->'purpose') IS DISTINCT FROM 'string'
           OR octet_length(v_topic->>'purpose') NOT BETWEEN 1 AND 2048
           OR btrim(v_topic->>'purpose') IS DISTINCT FROM v_topic->>'purpose'
           OR (v_topic->>'purpose') ~ '[[:cntrl:]]'
        THEN RAISE EXCEPTION 'Invalid topic metadata' USING ERRCODE='AV001'; END IF;
        IF expected=0 THEN
            INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES(v_context,v_tenant);
        END IF;
        INSERT INTO site.site_topic_revisions_v1(
            topic_context,site_context,revision,topic,run_id,instance,dispatch_key,input_sha256)
        VALUES(v_context,v_site,expected+1,v_topic,p_run,p_instance,p_dispatch,v_hash);
    END IF;
    RETURN jsonb_build_object('tenant_id',v_tenant,'topic',v_topic,
        'previous_revision',expected,'dispatch_key',p_dispatch);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.commit_site_topic_v2(uuid,text,bytea,bytea,text,text) FROM PUBLIC;
COMMIT;
