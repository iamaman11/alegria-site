-- Independent Knowledge read. No legacy execution_run or runtime JSON
-- mutation. DBA provisions the separate reader LOGIN and its exact grants.
BEGIN;
SET LOCAL lock_timeout = '5s';

-- NULL means scope denied; an empty array means an authorized scope with
-- no currently confirmed source. The hash pins the current source policy.
CREATE FUNCTION pipeline.verified_support_read_scope_v1(
    p_tenant TEXT,p_context TEXT,p_country TEXT,p_visa_family TEXT
) RETURNS TEXT[] LANGUAGE sql STABLE SECURITY DEFINER
SET search_path=pg_catalog AS $$
    SELECT CASE WHEN pipeline.one_step_is_separate_login_v1()
       AND pipeline.current_session_tenant_v1() IS NOT DISTINCT FROM p_tenant
       AND p_tenant IS NOT NULL AND btrim(p_tenant)<>''
       AND EXISTS (
           SELECT 1 FROM pipeline.tenant_context_ownership o
           JOIN kb.visa_contexts c USING(context_key)
           WHERE o.tenant_id=p_tenant AND o.context_key=p_context
             AND c.status='active' AND c.country_code=p_country
             AND c.visa_family=p_visa_family
       )
    THEN ARRAY(
        SELECT s.source_key FROM pipeline.truth_source_policy_confirmations_v1 c
        JOIN kb.sources s USING(source_key)
        WHERE c.tenant_id=p_tenant AND c.context_key=p_context
          AND c.revoked_at IS NULL AND s.status='active'
          AND c.policy_hash=pipeline.truth_source_policy_hash_v1(s)
        ORDER BY s.source_key
    )
    ELSE NULL::TEXT[] END
$$;
REVOKE ALL ON FUNCTION pipeline.verified_support_read_scope_v1(TEXT,TEXT,TEXT,TEXT) FROM PUBLIC;
COMMIT;
