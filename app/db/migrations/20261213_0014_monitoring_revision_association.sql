-- Resolve temporal association with verified Astro publication history.
-- No new registry, no rewriting samples and no claim of causal effect.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.monitoring_revision_at_v1(
    p_tenant TEXT,p_context TEXT,p_subject TEXT,p_at BIGINT,p_basis TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $body$
DECLARE v_origin TEXT;v_delivery RECORD;v_final RECORD;v_links JSONB;v_page JSONB;v_count BIGINT;
BEGIN
    IF p_basis='caller_supplied' THEN
        RETURN '{"kind":"unconfirmed_observation"}'::jsonb;
    END IF;
    IF p_basis NOT IN ('confirmed_http_probe','confirmed_google_page_speed') THEN
        RETURN '{"kind":"not_page_instant"}'::jsonb;
    END IF;
    IF p_at IS NULL OR p_at<=0 OR coalesce(p_subject,'') !~ '^https://[^/?#]+/[^?#]*$'
    THEN RETURN '{"kind":"page_not_in_release"}'::jsonb; END IF;
    v_origin:=substring(p_subject FROM '^https://[^/]+');
    -- Choose the most recent reservation at this physical origin, even
    -- when it is unresolved or belongs to a different context. Do not
    -- incorrectly fall back to an older successful release.
    SELECT d.delivery_key,d.reserved_at,a.tenant_id,a.context_key,a.page_node_key,a.candidate_hash
      INTO v_delivery
      FROM pipeline.publishing_delivery_attempts_v1 d
      JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
      WHERE d.origin=v_origin AND extract(epoch FROM d.reserved_at)<p_at::numeric+1
      ORDER BY d.reserved_at DESC,d.delivery_key DESC LIMIT 1;
    IF NOT FOUND OR v_delivery.tenant_id IS DISTINCT FROM p_tenant
       OR v_delivery.context_key IS DISTINCT FROM p_context
       OR v_delivery.page_node_key IS NOT NULL
    THEN RETURN '{"kind":"no_confirmed_release"}'::jsonb; END IF;
    -- The observation has second resolution. The entire second must
    -- follow finalization and precede the next reservation.
    IF extract(epoch FROM v_delivery.reserved_at)>p_at
       OR EXISTS(SELECT 1 FROM pipeline.publishing_rollback_attempts_v1 ra
                 WHERE ra.delivery_key=v_delivery.delivery_key)
       OR EXISTS(SELECT 1 FROM pipeline.publishing_delivery_attempts_v1 d
                 WHERE d.origin=v_origin AND d.reserved_at=v_delivery.reserved_at
                   AND d.delivery_key<>v_delivery.delivery_key)
    THEN RETURN '{"kind":"uncertain_transition"}'::jsonb; END IF;
    SELECT f.finalized_at,f.published_links_v1,v.verification_key,v.verified_at,v.result_payload
      INTO v_final
      FROM pipeline.publishing_finalizations_v1 f
      JOIN pipeline.publishing_verification_receipts_v1 v USING(delivery_key)
      WHERE f.delivery_key=v_delivery.delivery_key;
    IF NOT FOUND OR extract(epoch FROM v_final.finalized_at)>p_at
       OR v_final.verified_at>v_final.finalized_at
       OR v_final.finalized_at<v_delivery.reserved_at
    THEN RETURN '{"kind":"uncertain_transition"}'::jsonb; END IF;
    v_links:=v_final.published_links_v1;
    IF jsonb_typeof(v_links->'pages') IS DISTINCT FROM 'array'
       OR v_links->>'origin' IS DISTINCT FROM v_origin
       OR v_links->>'delivery_key' IS DISTINCT FROM v_delivery.delivery_key
       OR v_links->>'verification_key' IS DISTINCT FROM v_final.verification_key
       OR v_links->>'candidate_hash' IS DISTINCT FROM v_delivery.candidate_hash
    THEN RETURN '{"kind":"no_confirmed_release"}'::jsonb; END IF;
    SELECT count(*) INTO v_count FROM jsonb_array_elements(v_links->'pages') p
      WHERE v_origin||(p->>'canonical_url_path')=p_subject;
    IF v_count<>1 THEN RETURN '{"kind":"page_not_in_release"}'::jsonb; END IF;
    SELECT p INTO v_page FROM jsonb_array_elements(v_links->'pages') p
      WHERE v_origin||(p->>'canonical_url_path')=p_subject;
    -- The immutable finalization trigger already corroborates the page.
    -- Recheck the exact verified HTML observation, not current CMS state.
    IF (SELECT count(*) FROM jsonb_array_elements(v_final.result_payload->'observations') o
        WHERE o->>'relative_path'=CASE WHEN v_page->>'canonical_url_path'='/' THEN 'index.html'
            ELSE trim(both '/' FROM v_page->>'canonical_url_path')||'/index.html' END
          AND o->>'http_status'='200' AND o->>'content_hash'=v_page->>'html_sha256')<>1
    THEN RAISE EXCEPTION 'Publication revision proof differs' USING ERRCODE='AV003'; END IF;
    RETURN jsonb_build_object('kind','associated','origin',v_origin,
        'canonical_url_path',v_page->>'canonical_url_path',
        'page_node_key',v_page->>'page_node_key','revision_id',v_page->>'revision_id',
        'delivery_key',v_delivery.delivery_key,'verification_key',v_final.verification_key,
        'candidate_hash',v_delivery.candidate_hash,'html_sha256',v_page->>'html_sha256',
        'confirmed_from_utc_seconds',ceil(extract(epoch FROM v_final.finalized_at))::bigint);
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.monitoring_revision_at_v1(TEXT,TEXT,TEXT,BIGINT,TEXT) FROM PUBLIC;

CREATE FUNCTION pipeline.resolve_monitoring_revision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $body$
DECLARE v_tenant TEXT:=pipeline.current_session_tenant_v1();v_request JSONB;v_context TEXT;
    v_at BIGINT;v_row monitoring.series_observations_v1%ROWTYPE;v_association JSONB;
BEGIN
    IF v_tenant IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Revision observation input denied' USING ERRCODE='AV001'; END IF;
    v_request:=convert_from(p_input,'UTF8')::jsonb;
    v_context:=v_request#>>'{scope,context_key}';
    IF jsonb_typeof(v_request) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_request))<>3
       OR v_request->'scope' IS DISTINCT FROM jsonb_build_object('tenant_id',v_tenant,'context_key',v_context)
       OR coalesce(octet_length(v_context),0) NOT BETWEEN 1 AND 512
       OR jsonb_typeof(v_request->'identity') IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_request->'identity'))<>3
       OR jsonb_typeof(v_request->'observed_at_utc_seconds') IS DISTINCT FROM 'number'
       OR coalesce(v_request->>'observed_at_utc_seconds','') !~ '^[1-9][0-9]{0,18}$'
    THEN RAISE EXCEPTION 'Revision observation scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'monitoring.revision.resolve','postgres_store','postgres.monitoring.query','monitoring.revision.request');
    v_at:=(v_request->>'observed_at_utc_seconds')::bigint;
    SELECT * INTO v_row FROM monitoring.series_observations_v1 s
      WHERE s.tenant_id=v_tenant AND s.context_key=v_context
        AND s.subject=v_request#>>'{identity,subject}' AND s.segment=v_request#>>'{identity,segment}'
        AND s.metric=v_request#>>'{identity,metric}' AND s.observed_at_utc_seconds=v_at;
    IF NOT FOUND THEN RAISE EXCEPTION 'Stored monitoring sample missing' USING ERRCODE='AV003'; END IF;
    v_association:=pipeline.monitoring_revision_at_v1(
        v_tenant,v_context,v_row.subject,v_at,v_row.evidence_basis);
    RETURN jsonb_build_object('request',v_request,
        'observation',jsonb_build_object('measurement',v_row.measurement,
            'evidence_basis',v_row.evidence_basis,'stored_at_utc_seconds',v_row.stored_at_utc_seconds,
            'first_dispatch_key',v_row.first_dispatch_key),'association',v_association);
EXCEPTION WHEN invalid_text_representation OR invalid_parameter_value OR numeric_value_out_of_range
    THEN RAISE EXCEPTION 'Revision observation encoding denied' USING ERRCODE='AV001';
END;
$body$;
REVOKE ALL ON FUNCTION pipeline.resolve_monitoring_revision_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

COMMIT;
