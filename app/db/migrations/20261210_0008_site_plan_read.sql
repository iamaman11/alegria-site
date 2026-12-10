-- Independent plan read, using the existing installed policy and owner.
-- This returns the exact existing reconcile snapshot, or an observed empty
-- snapshot for a registered, not-yet-planned topic. No data is created here.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.read_site_plan_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_input JSONB;v_selector JSONB;v_context TEXT;v_scope TEXT;
    v_matches BIGINT;v_result JSONB;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'site plan read identity denied' USING ERRCODE='AV001'; END IF;
    v_input:=convert_from(p_input,'UTF8')::jsonb;
    v_selector:=v_input->'scope';
    IF v_input->>'tenant_id' IS DISTINCT FROM v_tenant
       OR jsonb_typeof(v_selector) IS DISTINCT FROM 'object'
    THEN RAISE EXCEPTION 'site plan selector denied' USING ERRCODE='AV001'; END IF;

    IF v_selector ? 'site_key' THEN
        v_context:='topic|'||(v_selector->>'site_key')||'|'||(v_selector->>'topic_key');
        IF coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
           OR coalesce(lower(btrim(v_selector->>'market')),'') COLLATE "C" !~ '^[a-z0-9_-]{1,64}$'
           OR coalesce(lower(btrim(v_selector->>'locale')),'') COLLATE "C" !~ '^[a-z0-9_-]{1,64}$'
        THEN RAISE EXCEPTION 'site plan topic selector denied' USING ERRCODE='AV001'; END IF;
        PERFORM pipeline.require_site_architect_single_external_v1(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
            'planning.site_plan.read','postgres_store','postgres.site_plan.read','planning.site_plan.read_request');
        SELECT count(*),min(s.scope_signature) INTO v_matches,v_scope
          FROM site.site_scopes s JOIN pipeline.tenant_context_ownership o USING(context_key)
          WHERE s.context_key=v_context AND o.tenant_id=v_tenant
            AND s.subject_kind='topic'
            AND s.site_key=v_selector->>'site_key' AND s.topic_key=v_selector->>'topic_key'
            AND lower(btrim(s.market))=lower(btrim(v_selector->>'market'))
            AND lower(btrim(s.locale))=lower(btrim(v_selector->>'locale'));
        IF v_matches=0 THEN
            -- Only a real registered subject under its project's declared
            -- locale can be observed as a not-yet-planned empty snapshot.
            IF NOT EXISTS(SELECT 1 FROM site.site_topic_revisions_v1 t
                JOIN LATERAL (
                    SELECT s.project FROM site.site_project_revisions_v1 s
                    WHERE s.site_context=t.site_context ORDER BY s.revision DESC LIMIT 1
                ) p ON TRUE
                WHERE t.topic_context=v_context
                  AND p.project->'locales' ? lower(btrim(v_selector->>'locale')))
            THEN RAISE EXCEPTION 'unregistered planning subject or locale' USING ERRCODE='AV001'; END IF;
            RETURN jsonb_build_object('scope',jsonb_build_object(
                    'site_key',v_selector->>'site_key','topic_key',v_selector->>'topic_key',
                    'market',lower(btrim(v_selector->>'market')),'locale',lower(btrim(v_selector->>'locale'))),
                'tree',jsonb_build_object('keyword_clusters','[]'::jsonb,'page_nodes','[]'::jsonb,
                    'page_blueprints','[]'::jsonb,'cannibalization_conflicts','[]'::jsonb),
                'links',jsonb_build_object('links','[]'::jsonb),'published_page_keys','[]'::jsonb);
        END IF;
    ELSE
        -- Existing exact visa scope, not a requirement for generic sites.
        SELECT count(*),min(s.scope_signature),min(s.context_key)
          INTO v_matches,v_scope,v_context
          FROM site.site_scopes s JOIN pipeline.tenant_context_ownership o USING(context_key)
          WHERE o.tenant_id=v_tenant AND s.subject_kind='visa'
            AND lower(regexp_replace(btrim(s.market),'[[:space:]]+',' ','g'))=
                lower(regexp_replace(btrim(v_selector->>'market'),'[[:space:]]+',' ','g'))
            AND lower(regexp_replace(btrim(s.locale),'[[:space:]]+',' ','g'))=
                lower(regexp_replace(btrim(v_selector->>'locale'),'[[:space:]]+',' ','g'))
            AND lower(regexp_replace(btrim(s.country_code),'[[:space:]]+',' ','g'))=
                lower(regexp_replace(btrim(v_selector->>'country_code'),'[[:space:]]+',' ','g'))
            AND lower(regexp_replace(btrim(s.visa_type),'[[:space:]]+',' ','g'))=
                lower(regexp_replace(btrim(v_selector->>'visa_type'),'[[:space:]]+',' ','g'))
            AND lower(btrim(s.applicant_profile))=lower(btrim(v_selector->>'applicant_profile'));
        IF v_matches<>1 THEN RAISE EXCEPTION 'site plan selector unavailable or ambiguous' USING ERRCODE='AV001'; END IF;
        PERFORM pipeline.require_site_architect_single_external_v1(
            p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
            'planning.site_plan.read','postgres_store','postgres.site_plan.read','planning.site_plan.read_request');
    END IF;
    IF v_matches<>1 OR v_scope IS NULL OR v_scope !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'site plan selector ambiguous or invalid' USING ERRCODE='AV003'; END IF;
    v_result:=pipeline.site_plan_snapshot_rows_v1(v_scope);
    IF v_result IS NULL THEN RAISE EXCEPTION 'site plan snapshot unavailable' USING ERRCODE='AV003'; END IF;
    IF octet_length(v_result::text)>524288
    THEN RAISE EXCEPTION 'site plan snapshot exceeds result budget' USING ERRCODE='AV004'; END IF;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_site_plan_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

COMMIT;
