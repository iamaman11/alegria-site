-- Tenant context ownership is the generic root, not a visa catalog.
-- Existing immutable rows retain their identity; legacy visa tables and
-- business foreign keys remain unchanged. No historical tenant backfill.
BEGIN;
SET LOCAL lock_timeout = '5s';

ALTER TABLE pipeline.tenant_context_ownership
    DROP CONSTRAINT tenant_context_ownership_context_key_fkey,
    ADD CONSTRAINT tenant_context_ownership_context_key_nonblank
        CHECK (context_key=btrim(context_key) AND length(context_key)>0);

-- A registered business root, independently issued by the existing V2
-- issuer, authorizes a scoped read. No operation-specific admission or
-- write receipt is minted. The future Temporal Activity must additionally
-- match the actual parent/child History to this same scope and plan.
-- Read the live business root and evidence in the same statement snapshot.
CREATE FUNCTION pipeline.observe_truth_source_for_run_v1(
    p_tenant TEXT,p_context TEXT,p_run UUID,p_plan_hash TEXT,p_section BIGINT)
RETURNS TABLE (
    page_id BIGINT, source_key TEXT, raw_html TEXT, page_hash TEXT,
    section_text TEXT, section_hash TEXT, confirmation_id UUID,
    policy_hash TEXT, authority_class TEXT, trust_level INTEGER,
    independence_group_key TEXT, freshness TEXT,
    section_order INTEGER, heading_path TEXT, heading_level SMALLINT, section_type TEXT
) LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path = pg_catalog SET row_security = off AS $$
BEGIN
    PERFORM pipeline.assert_truth_source_observer_v1(p_tenant,p_context);
    IF NOT EXISTS (
        SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
        WHERE b.run_id=p_run AND b.tenant_id=p_tenant
          AND b.context_key=p_context AND b.plan_hash=p_plan_hash
          AND b.parent_workflow_id='alegria-operation-dag-v2-' || p_run::text
          AND b.issued_by<>session_user
          AND b.issued_at<=statement_timestamp()
          AND b.expires_at>statement_timestamp() AND b.revoked_at IS NULL
    ) THEN
        RAISE EXCEPTION 'Truth observation requires a live matching independent business run'
            USING ERRCODE='AV001';
    END IF;
    RETURN QUERY SELECT o.* FROM pipeline.observe_truth_source_v1(
        p_tenant,p_context,p_section) o;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.observe_truth_source_for_run_v1(TEXT,TEXT,UUID,TEXT,BIGINT)
    FROM PUBLIC;
COMMENT ON FUNCTION pipeline.observe_truth_source_for_run_v1(TEXT,TEXT,UUID,TEXT,BIGINT) IS
    'Read-only Truth observation bound to independent business root; no semantic verification, commit authority or Temporal History proof';
COMMIT;
