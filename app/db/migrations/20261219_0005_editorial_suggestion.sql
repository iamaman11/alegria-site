-- Independent approval of a single exact disclosure and its worst-case cost.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.editorial_suggestion_grants_v1 (
    authorization_id text PRIMARY KEY CHECK(octet_length(authorization_id) BETWEEN 1 AND 128),
    tenant_id text NOT NULL,
    principal_id text NOT NULL,
    brief jsonb NOT NULL CHECK(jsonb_typeof(brief)='object' AND octet_length(brief::text)<=524288),
    expires_at timestamptz NOT NULL,
    revoked boolean NOT NULL DEFAULT false,
    max_input_tokens bigint NOT NULL CHECK(max_input_tokens BETWEEN 1 AND 10000000),
    input_rate bigint NOT NULL CHECK(input_rate>0),
    output_rate bigint NOT NULL CHECK(output_rate>0),
    CHECK((brief->>'authorization_id'=authorization_id) IS TRUE)
);
CREATE TABLE pipeline.editorial_suggestion_attempts_v1 (
    authorization_id text PRIMARY KEY REFERENCES pipeline.editorial_suggestion_grants_v1,
    run_id uuid NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1,
    instance text NOT NULL,
    parent_run text NOT NULL,
    child_run text NOT NULL,
    dispatch_key text UNIQUE NOT NULL,
    body_sha256 bytea NOT NULL,
    permit uuid UNIQUE NOT NULL DEFAULT gen_random_uuid(),
    reserved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    input_rate bigint NOT NULL,
    output_rate bigint NOT NULL,
    max_input_tokens bigint NOT NULL,
    max_output_tokens integer NOT NULL,
    max_cost bigint NOT NULL,
    UNIQUE(run_id,instance)
);
CREATE TABLE pipeline.editorial_suggestion_receipts_v1 (
    authorization_id text PRIMARY KEY REFERENCES pipeline.editorial_suggestion_attempts_v1,
    response bytea NOT NULL CHECK(octet_length(response) BETWEEN 1 AND 4194304),
    -- A billed response can fail editorial validation. Never serve it as a draft.
    result bytea CHECK(octet_length(result) BETWEEN 1 AND 524288),
    input_tokens bigint NOT NULL,
    output_tokens integer NOT NULL,
    actual_cost bigint NOT NULL,
    confirmed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
ALTER TABLE pipeline.editorial_suggestion_grants_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.editorial_suggestion_attempts_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.editorial_suggestion_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.editorial_suggestion_grants_v1,pipeline.editorial_suggestion_attempts_v1,
    pipeline.editorial_suggestion_receipts_v1 FROM PUBLIC;

CREATE FUNCTION pipeline.begin_editorial_suggestion_v1(
    p_run uuid,p_parent_run text,p_parent bytea,p_input bytea,p_instance text,
    p_child text,p_dispatch text,p_body bytea)
RETURNS TABLE(send_permit uuid,source_texts text[],input_rate bigint,output_rate bigint,
              max_input_tokens bigint,response bytea,result bytea)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    t text:=pipeline.current_session_tenant_v1();
    b jsonb:=convert_from(p_input,'UTF8')::jsonb;
    site_id text:='site|'||(b#>>'{page,site_key}');
    g pipeline.editorial_suggestion_grants_v1%ROWTYPE;
    a pipeline.editorial_suggestion_attempts_v1%ROWTYPE;
    s jsonb; material jsonb; policy jsonb; v_edition jsonb;
    cap integer:=(b->>'max_output_tokens')::integer;
    budget bigint:=(b->>'max_cost_usd_micros')::bigint;
BEGIN
    IF t IS NULL OR b#>>'{page,tenant_id}' IS DISTINCT FROM t
       OR coalesce(p_dispatch,'') !~ '^[0-9a-f]{64}$' OR coalesce(p_child,'')=''
       OR coalesce(octet_length(p_body),0) NOT BETWEEN 1 AND 1048576
    THEN RAISE EXCEPTION 'Invalid suggestion scope' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,site_id,'editorial.draft.suggest',
        'editorial_provider','editorial.provider.suggest','editorial.authorized_brief',1,1);
    SELECT x.* INTO g FROM pipeline.editorial_suggestion_grants_v1 x
        JOIN pipeline.operation_dag_business_runs_v1 r ON r.run_id=p_run AND r.tenant_id=t
          AND r.policy_principal_id=x.principal_id
        WHERE x.tenant_id=t AND x.authorization_id=b->>'authorization_id' AND x.brief=b FOR UPDATE OF x;
    IF NOT FOUND THEN RAISE EXCEPTION 'Suggestion not authorized' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.editorial_suggestion_attempts_v1 WHERE authorization_id=g.authorization_id;
    IF FOUND THEN
        IF (a.run_id,a.instance,a.parent_run,a.child_run,a.dispatch_key,a.body_sha256)
           IS DISTINCT FROM (p_run,p_instance,p_parent_run,p_child,p_dispatch,public.digest(p_body,'sha256'))
        THEN RAISE EXCEPTION 'Suggestion grant consumed' USING ERRCODE='AV005'; END IF;
        -- A committed reservation without a receipt never issues a second permit.
        RETURN QUERY SELECT NULL::uuid,ARRAY[]::text[],a.input_rate,a.output_rate,a.max_input_tokens,r.response,r.result
            FROM (VALUES(1)) dummy(n) LEFT JOIN pipeline.editorial_suggestion_receipts_v1 r
              ON r.authorization_id=a.authorization_id;
        RETURN;
    END IF;
    SELECT jsonb_build_object('market',sc.market,'language',lower(sc.locale)) INTO v_edition
      FROM pipeline.authored_cms_page_scope_v1(site_id,b#>>'{page,page_key}',t) pg
      JOIN site.site_scopes sc USING(scope_signature)
      WHERE pg.locale=b->>'locale';
    IF NOT FOUND OR g.revoked OR g.expires_at<=clock_timestamp()
       OR jsonb_array_length(b->'sections') NOT BETWEEN 1 AND 16
    THEN RAISE EXCEPTION 'Suggestion permission unavailable' USING ERRCODE='AV001'; END IF;
    IF octet_length(p_body)+128>g.max_input_tokens OR cap NOT BETWEEN 1 AND 16384 OR budget NOT BETWEEN 1 AND 10000000
       OR ceil(g.input_rate::numeric*g.max_input_tokens/1000000)+ceil(g.output_rate::numeric*cap/1000000)>budget
    THEN RAISE EXCEPTION 'Suggestion budget exceeded' USING ERRCODE='AV007'; END IF;
    source_texts:=ARRAY[]::text[];
    FOR s IN SELECT * FROM jsonb_array_elements(b->'sections') LOOP
        SELECT x.material INTO material FROM kb.authored_source_snapshots_v1 x
            JOIN pipeline.tenant_context_ownership o ON o.context_key=x.context_key AND o.tenant_id=t
            WHERE x.context_key=s->>'context_key' AND x.source_key=s->>'source_key'
              AND x.snapshot_key=s->>'snapshot_key' AND x.material->>'permission'='reproduction_permitted'
              AND EXISTS(SELECT FROM site.site_topic_revisions_v1 tr
                WHERE tr.topic_context=x.context_key AND tr.site_context=site_id)
              AND EXISTS(SELECT FROM pipeline.authored_source_receipts_v1 ar
                JOIN pipeline.operation_dag_business_runs_v1 r ON r.run_id=ar.run_id AND r.tenant_id=t
                JOIN pipeline.knowledge_editions_v2 e ON e.run_id=ar.run_id AND e.instance=ar.instance
                  AND e.context_key=ar.context_key AND e.edition=v_edition
                WHERE ar.context_key=x.context_key AND ar.source_key=x.source_key AND ar.snapshot_key=x.snapshot_key
                  AND pipeline.site_architect_policy_context_matches_v1(r.context_key,ar.context_key,t));
        IF NOT FOUND THEN RAISE EXCEPTION 'Source disclosure denied' USING ERRCODE='AV001'; END IF;
        policy:=pipeline.source_policy_at_edition_v2(s->>'context_key','authored',s->>'source_key',v_edition);
        IF policy#>>'{policy,status}' IS DISTINCT FROM 'enabled'
        THEN RAISE EXCEPTION 'Source disabled' USING ERRCODE='AV001'; END IF;
        source_texts:=array_append(source_texts,material->>'text');
    END LOOP;
    INSERT INTO pipeline.editorial_suggestion_attempts_v1(
        authorization_id,run_id,instance,parent_run,child_run,dispatch_key,body_sha256,
        input_rate,output_rate,max_input_tokens,max_output_tokens,max_cost)
    VALUES(g.authorization_id,p_run,p_instance,p_parent_run,p_child,p_dispatch,public.digest(p_body,'sha256'),
        g.input_rate,g.output_rate,g.max_input_tokens,cap,budget) RETURNING permit INTO send_permit;
    input_rate:=g.input_rate;output_rate:=g.output_rate;max_input_tokens:=g.max_input_tokens;
    RETURN NEXT;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.begin_editorial_suggestion_v1(uuid,text,bytea,bytea,text,text,text,bytea) FROM PUBLIC;

CREATE FUNCTION pipeline.confirm_editorial_suggestion_v1(
    p_permit uuid,p_dispatch text,p_response bytea,p_result bytea,p_input_tokens bigint,p_output_tokens integer,p_cost bigint)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE a pipeline.editorial_suggestion_attempts_v1%ROWTYPE;
BEGIN
    SELECT x.* INTO a FROM pipeline.editorial_suggestion_attempts_v1 x
        JOIN pipeline.editorial_suggestion_grants_v1 g USING(authorization_id)
        WHERE x.permit=p_permit AND x.dispatch_key=p_dispatch AND g.tenant_id=pipeline.current_session_tenant_v1();
    IF NOT FOUND OR p_input_tokens NOT BETWEEN 1 AND a.max_input_tokens
       OR p_output_tokens NOT BETWEEN 1 AND a.max_output_tokens OR p_cost>a.max_cost
       OR p_cost<>ceil(a.input_rate::numeric*p_input_tokens/1000000)+ceil(a.output_rate::numeric*p_output_tokens/1000000)
    THEN RAISE EXCEPTION 'Invalid suggestion receipt' USING ERRCODE='AV003'; END IF;
    INSERT INTO pipeline.editorial_suggestion_receipts_v1(authorization_id,response,result,input_tokens,output_tokens,actual_cost)
        VALUES(a.authorization_id,p_response,p_result,p_input_tokens,p_output_tokens,p_cost);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.confirm_editorial_suggestion_v1(uuid,text,bytea,bytea,bigint,integer,bigint) FROM PUBLIC;
COMMIT;
