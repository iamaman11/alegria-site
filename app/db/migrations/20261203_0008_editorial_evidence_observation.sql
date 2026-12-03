-- Native ED-02: read one consistent tenant-scoped evidence observation
-- from existing verified Truth and planned link identities. No new facts,
-- tables, approval or generation permission are minted here.
-- Initial supported subset: unconditional, unambiguous, currently verified
-- rules with a confirmed source policy and exact immutable raw quotation.
-- Profile-specific or conditional semantics require the central resolver,
-- not a permissive approximation of applicability in the paid owner.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.editorial_evidence_rows_v1(
    p_tenant TEXT,p_context TEXT,p_page TEXT,p_audience TEXT)
RETURNS JSONB LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_page RECORD;v_support JSONB;v_links JSONB;
BEGIN
    -- The page and locale come from the owned site scope, never from a
    -- proposed fact bundle. Audience is creative request metadata only;
    -- it confers no rule applicability.
    SELECT n.page_node_key,n.scope_signature,s.locale INTO STRICT v_page
      FROM site.page_nodes n JOIN site.site_scopes s USING(scope_signature)
      JOIN pipeline.tenant_context_ownership own ON own.context_key=s.context_key
     WHERE n.page_node_key=p_page AND s.context_key=p_context AND own.tenant_id=p_tenant
       AND s.status='active' AND n.lifecycle_state NOT IN ('blocked','deprecated','stale','needs_rebuild')
       AND length(s.locale) BETWEEN 1 AND 32 AND s.locale=btrim(s.locale);

    WITH eligible AS (
        SELECT r.rule_instance_id,r.role_type,btrim(r.evidence_quote) AS fragment_text,
               p.url AS source_url,
               encode(public.digest(jsonb_build_object(
                   'rule',to_jsonb(r)-'updated_at','candidate',to_jsonb(c)-'updated_at',
                   'page_id',p.id,'raw_sha256',encode(public.digest(p.raw_html,'sha256'),'hex'),
                   'section_id',s.id,'section_sha256',encode(public.digest(s.content_md,'sha256'),'hex'),
                   'confirmation_id',policy.confirmation_id,'policy_hash',policy.policy_hash
               )::text,'sha256'),'hex') AS provenance_hash
          FROM verified.rule_instances r
          JOIN extracted.rule_candidates c ON c.rule_candidate_id=r.rule_candidate_id
          JOIN raw.sections s ON s.id=r.evidence_section_id
          JOIN raw.pages p ON p.id=s.page_id
          JOIN kb.sources k ON k.source_key=r.source_key
          JOIN pipeline.truth_source_policy_confirmations_v1 policy
            ON policy.source_key=k.source_key AND policy.tenant_id=p_tenant
           AND policy.context_key=p_context AND policy.revoked_at IS NULL
           AND policy.policy_hash=pipeline.truth_source_policy_hash_v1(k)
         WHERE r.context_key=p_context AND r.status='verified'
           AND r.publish_admissibility='admissible' AND r.freshness_class='fresh'
           AND r.completeness_class='complete'
           AND (r.effective_from IS NULL OR r.effective_from<=CURRENT_DATE)
           AND (r.effective_to IS NULL OR r.effective_to>=CURRENT_DATE)
           AND COALESCE(r.params->>'conditions_key','')=''
           AND c.context_key=r.context_key AND c.tenant_id=p_tenant AND c.epistemic_status='verified'
           AND c.source_key=r.source_key AND c.evidence_section_id=r.evidence_section_id
           AND c.evidence_quote=r.evidence_quote AND c.span_start=r.span_start AND c.span_end=r.span_end
           AND c.source_snapshot_hash=r.source_snapshot_hash AND r.source_snapshot_hash=s.content_hash
           AND c.raw_section_id=s.id AND lower(c.role)=r.role_type AND c.derivation_type='direct'
           AND c.concept_canonical_key=r.concept_key
           AND c.applies_to_profiles='[]'::jsonb AND c.scope='{}'::jsonb
           AND COALESCE(c.params->>'conditions_key','')='' AND btrim(c.conditions_raw)=''
           AND btrim(c.exceptions_raw)='' AND c.alternatives='[]'::jsonb
           AND NOT EXISTS(SELECT 1 FROM verified.rule_instance_profiles rp WHERE rp.rule_instance_id=r.rule_instance_id)
           AND NOT EXISTS(SELECT 1 FROM verified.rule_exceptions re WHERE re.rule_instance_id=r.rule_instance_id AND re.status='verified')
           -- Never present one of several conflicting/applicability variants
           -- as if it were the sole universal fact.
           AND NOT EXISTS(SELECT 1 FROM verified.rule_instances other
                WHERE other.context_key=r.context_key AND other.role_type=r.role_type
                  AND other.concept_key=r.concept_key AND other.status='verified'
                  AND other.rule_instance_id<>r.rule_instance_id)
           AND s.tenant_id=p_tenant AND p.tenant_id=p_tenant
           AND p.url=r.source_key AND p.final_url=p.url AND p.url LIKE 'https://%'
           AND length(p.url)<=2048 AND p.status_code BETWEEN 200 AND 299
           AND lower(btrim(split_part(p.content_type,';',1))) IN ('html','text/html')
           AND p.raw_html IS NOT NULL AND p.raw_html_bytes=octet_length(p.raw_html)
           AND p.raw_html_bytes BETWEEN 1 AND 2097152 AND octet_length(s.content_md)<=2097152
           AND p.content_hash ~ '^[0-9a-f]{64}$' AND s.content_hash ~ '^[0-9a-f]{64}$'
           AND r.span_start>=0 AND r.span_end>r.span_start
           AND r.span_end<=octet_length(s.content_md)
           AND substring(convert_to(s.content_md,'UTF8') FROM r.span_start+1 FOR
                 greatest(0,r.span_end-r.span_start))=convert_to(r.evidence_quote,'UTF8')
           AND octet_length(btrim(r.evidence_quote)) BETWEEN 1 AND 65536
           AND k.status='active' AND k.freshness_ttl_days>0
           AND p.snapshot_at<=statement_timestamp()
           AND p.snapshot_at+make_interval(days=>k.freshness_ttl_days)>statement_timestamp()
         ORDER BY r.rule_instance_id LIMIT 257
    )
    SELECT COALESCE(jsonb_agg(jsonb_build_object(
        'support',jsonb_build_object('support_ref',rule_instance_id,
           'fragment_text',fragment_text,'role_type',role_type,'freshness_class','fresh','source_url',source_url),
        'provenance_hash',provenance_hash) ORDER BY rule_instance_id),'[]'::jsonb)
      INTO v_support FROM eligible;
    IF jsonb_array_length(v_support)>256 THEN
        RAISE EXCEPTION 'editorial evidence set exceeds typed bound' USING ERRCODE='AV001';
    END IF;

    -- Required links are not silently dropped when a target is foreign,
    -- unavailable or ineligible. A target in another context must also
    -- belong to this tenant. Candidate recommendations may be planned
    -- before publication; only existing eligible target identities qualify.
    IF EXISTS(
        SELECT 1 FROM site.link_recommendations l
        LEFT JOIN site.page_nodes target ON target.page_node_key=l.target_page_key
        LEFT JOIN site.site_scopes ts ON ts.scope_signature=target.scope_signature
        LEFT JOIN pipeline.tenant_context_ownership own ON own.context_key=ts.context_key
        WHERE l.source_page_key=p_page AND l.required_flag
          AND l.status IN ('candidate','accepted','applied')
          AND (l.scope_signature IS DISTINCT FROM v_page.scope_signature
            OR own.tenant_id IS DISTINCT FROM p_tenant OR ts.status IS DISTINCT FROM 'active'
            OR target.lifecycle_state IS NULL OR target.lifecycle_state IN ('blocked','deprecated','stale','needs_rebuild'))
    ) THEN
        RAISE EXCEPTION 'editorial required link is outside owned eligible pages' USING ERRCODE='AV001';
    END IF;
    WITH links AS (
        SELECT l.target_page_key,
          encode(public.digest(jsonb_agg(jsonb_build_object(
            'recommendation',to_jsonb(l)-'updated_at',
            'target',to_jsonb(target)-'updated_at',
            'scope',to_jsonb(ts)-'updated_at'-'last_reconciled_at') ORDER BY l.link_recommendation_key)::text,
            'sha256'),'hex') AS provenance_hash
        FROM site.link_recommendations l
        JOIN site.page_nodes target ON target.page_node_key=l.target_page_key
        JOIN site.site_scopes ts ON ts.scope_signature=target.scope_signature
        WHERE l.source_page_key=p_page AND l.required_flag AND l.status IN ('candidate','accepted','applied')
        GROUP BY l.target_page_key ORDER BY l.target_page_key LIMIT 129
    )
    SELECT COALESCE(jsonb_agg(jsonb_build_object('target_page_key',target_page_key,
        'provenance_hash',provenance_hash) ORDER BY target_page_key),'[]'::jsonb)
      INTO v_links FROM links;
    IF jsonb_array_length(v_links)>128 THEN
        RAISE EXCEPTION 'editorial required links exceed typed bound' USING ERRCODE='AV001';
    END IF;
    RETURN jsonb_build_object('tenant_id',p_tenant,'context_key',p_context,
        'page_node_key',v_page.page_node_key,'locale',v_page.locale,'target_audience',p_audience,
        'support',v_support,'required_links',v_links);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.editorial_evidence_rows_v1(TEXT,TEXT,TEXT,TEXT) FROM PUBLIC;

-- A private internal observation is reused by the admission and first-send
-- guards. Only the public-to-provisioned-LOGIN wrapper may expose the rows.
CREATE FUNCTION pipeline.observe_editorial_evidence_v1(
    p_tenant TEXT,p_context TEXT,p_page TEXT,p_audience TEXT)
RETURNS JSONB LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
BEGIN
    PERFORM pipeline.assert_truth_source_observer_v1(p_tenant,p_context);
    IF has_function_privilege(session_user,
          'pipeline.confirm_truth_source_policy_v1(text,text,text,text)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.revoke_truth_source_policy_v1(text,text,uuid)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text)','EXECUTE')
       OR has_function_privilege(session_user,
          'pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint)','EXECUTE')
       OR p_page IS NULL OR length(p_page) NOT BETWEEN 1 AND 512 OR p_page<>btrim(p_page)
       OR p_audience IS NULL OR length(p_audience) NOT BETWEEN 1 AND 4096
       OR p_audience<>btrim(p_audience) THEN
        RAISE EXCEPTION 'editorial evidence reader denied' USING ERRCODE='42501';
    END IF;
    RETURN pipeline.editorial_evidence_rows_v1(p_tenant,p_context,p_page,p_audience);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.observe_editorial_evidence_v1(TEXT,TEXT,TEXT,TEXT) FROM PUBLIC;
COMMENT ON FUNCTION pipeline.observe_editorial_evidence_v1(TEXT,TEXT,TEXT,TEXT) IS
    'Read-only existing Truth/link observation for unconditional facts; no approval or execution authority; no automatic role grant';
COMMIT;
