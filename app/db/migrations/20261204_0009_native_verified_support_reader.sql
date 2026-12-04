BEGIN;
SET LOCAL lock_timeout='5s';

-- Canonical verified-support selection, shared by legacy and native readers.
-- SECURITY INVOKER: calling this helper never adds table access privileges.
CREATE OR REPLACE FUNCTION verified.support_candidate_rows_v1(
    p_context TEXT,p_profile TEXT,p_tenant TEXT,p_sources TEXT[]
) RETURNS TABLE(
    rule_instance_id TEXT,concept_key TEXT,role_type TEXT,evidence_quote TEXT,
    effective_from TEXT,effective_to TEXT,freshness_class TEXT,source_label TEXT,
    source_url TEXT,source_type TEXT,trust_level INTEGER,
    has_profile_overrides BOOLEAN,has_apply_profile BOOLEAN,has_conditional_profile BOOLEAN,
    has_exclude_profile BOOLEAN,has_waive_exception BOOLEAN,has_remove_exception BOOLEAN,
    has_replace_exception BOOLEAN,has_add_requirement_exception BOOLEAN,
    has_unresolved_exception_conditions BOOLEAN
) LANGUAGE sql STABLE SECURITY INVOKER SET search_path=pg_catalog AS $support$
SELECT
    r.rule_instance_id,
    r.concept_key,
    r.role_type,
    r.evidence_quote,
    r.effective_from::text AS effective_from,
    r.effective_to::text AS effective_to,
    COALESCE(r.freshness_class, 'unknown') AS freshness_class,
    COALESCE(s.source_label, '') AS source_label,
    COALESCE(NULLIF(evidence_page.final_url, ''), evidence_page.url) AS source_url,
    COALESCE(s.source_type, 'editorial') AS source_type,
    COALESCE(s.trust_level, 3) AS trust_level,
    EXISTS (
        SELECT 1
        FROM verified.rule_instance_profiles rp_any
        WHERE rp_any.rule_instance_id = r.rule_instance_id
    ) AS has_profile_overrides,
    EXISTS (
        SELECT 1
        FROM verified.rule_instance_profiles rp_apply
        WHERE rp_apply.rule_instance_id = r.rule_instance_id
          AND rp_apply.profile_key = $2
          AND rp_apply.applicability = 'applies'
          AND rp_apply.condition_json IS NULL
    ) AS has_apply_profile,
    EXISTS (
        SELECT 1
        FROM verified.rule_instance_profiles rp_conditional
        WHERE rp_conditional.rule_instance_id = r.rule_instance_id
          AND rp_conditional.profile_key = $2
          AND (
            rp_conditional.applicability = 'conditional'
            OR rp_conditional.condition_json IS NOT NULL
          )
    ) AS has_conditional_profile,
    EXISTS (
        SELECT 1
        FROM verified.rule_instance_profiles rp_exclude
        WHERE rp_exclude.rule_instance_id = r.rule_instance_id
          AND rp_exclude.profile_key = $2
          AND rp_exclude.applicability = 'excludes'
    ) AS has_exclude_profile,
    EXISTS (
        SELECT 1
        FROM verified.rule_exceptions re
        WHERE re.rule_instance_id = r.rule_instance_id
          AND re.status = 'verified'
          AND re.profile_key = $2
          AND re.override_kind = 'waive'
    ) AS has_waive_exception,
    EXISTS (
        SELECT 1
        FROM verified.rule_exceptions re
        WHERE re.rule_instance_id = r.rule_instance_id
          AND re.status = 'verified'
          AND re.profile_key = $2
          AND re.override_kind = 'remove_requirement'
    ) AS has_remove_exception,
    EXISTS (
        SELECT 1
        FROM verified.rule_exceptions re
        WHERE re.rule_instance_id = r.rule_instance_id
          AND re.status = 'verified'
          AND re.profile_key = $2
          AND re.override_kind = 'replace_value'
    ) AS has_replace_exception,
    EXISTS (
        SELECT 1
        FROM verified.rule_exceptions re
        WHERE re.rule_instance_id = r.rule_instance_id
          AND re.status = 'verified'
          AND re.profile_key = $2
          AND re.override_kind = 'add_requirement'
    ) AS has_add_requirement_exception,
    EXISTS (
        SELECT 1
        FROM verified.rule_exceptions re_conditions
        WHERE re_conditions.rule_instance_id = r.rule_instance_id
          AND re_conditions.status = 'verified'
          AND (
            re_conditions.profile_key = $2
            OR re_conditions.profile_key IS NULL
          )
    ) AS has_unresolved_exception_conditions
FROM verified.rule_instances r
LEFT JOIN kb.sources s ON s.source_key = r.source_key
JOIN raw.sections evidence_section ON evidence_section.id = r.evidence_section_id
JOIN raw.pages evidence_page ON evidence_page.id = evidence_section.page_id
WHERE r.context_key = $1
  AND ($3::text IS NULL OR (
      evidence_section.tenant_id = $3 AND evidence_page.tenant_id = $3
  ))
  AND ($4::text[] IS NULL OR r.source_key = ANY($4::text[]))
  AND r.status = 'verified'
  AND COALESCE(r.publish_admissibility, 'not_admissible') = 'admissible'
  AND (r.effective_from IS NULL OR r.effective_from <= CURRENT_DATE)
  AND (r.effective_to IS NULL OR r.effective_to >= CURRENT_DATE)
  AND COALESCE(r.freshness_class, 'unknown') = 'fresh'
  AND COALESCE(r.completeness_class, 'unknown') = 'complete'
  AND COALESCE(r.params->>'conditions_key', '') = ''
  AND s.source_key IS NOT NULL
  AND s.status = 'active'
  AND r.source_key IS NOT NULL
  AND r.source_key <> ''
  AND r.evidence_section_id IS NOT NULL
  AND COALESCE(r.evidence_quote, '') <> ''
  AND COALESCE(r.source_snapshot_hash, '') <> ''
  -- A legacy verified row must not bypass its original candidate
  -- applicability by simply lacking a profile binding.
  AND (
      r.rule_candidate_id IS NULL
      OR EXISTS (
          SELECT 1
          FROM extracted.rule_candidates c
          WHERE c.rule_candidate_id = r.rule_candidate_id
            AND ($3::text IS NULL OR c.tenant_id = $3)
            AND c.applies_to_profiles = '[]'::jsonb
            AND c.epistemic_status IN ('verified', 'structured')
            AND COALESCE(c.params->>'conditions_key', '') = ''
            AND btrim(c.conditions_raw) = ''
            AND btrim(c.exceptions_raw) = ''
            AND c.alternatives = '[]'::jsonb
            AND (
                c.scope = '{}'::jsonb
                OR (
                    -- The requested profile itself must match the
                    -- original verified source scope, not merely
                    -- some other profile binding on the same rule.
                    c.scope = jsonb_build_object('applicant_profile', $2)
                    AND EXISTS (
                        SELECT 1
                        FROM verified.rule_instance_profiles rp_scope
                        WHERE rp_scope.rule_instance_id = r.rule_instance_id
                          AND rp_scope.profile_key = $2
                          -- Include non-applying/conditional bindings
                          -- for the resolver to report explicit
                          -- exclusion/HITL diagnostics, never to
                          -- publish them as applicable.
                    )
                )
            )
      )
  )
ORDER BY r.role_type, r.rule_instance_id
$support$;

-- Native Temporal capability: bind current server-observed parent identity,
-- exact original input and independent business/governance issuers to one
-- read-only repeatable snapshot. No direct SELECT grants on Truth tables.
CREATE FUNCTION pipeline.read_verified_support_for_run_v1(
    p_run UUID,p_instance TEXT,p_tenant TEXT,p_context TEXT,p_profile TEXT,
    p_country TEXT,p_visa_family TEXT,p_parent_run TEXT,p_plan_hash TEXT,
    p_parent BYTEA,p_input BYTEA
) RETURNS TABLE(
    rule_instance_id TEXT,concept_key TEXT,role_type TEXT,evidence_quote TEXT,
    effective_from TEXT,effective_to TEXT,freshness_class TEXT,source_label TEXT,
    source_url TEXT,source_type TEXT,trust_level INTEGER,
    has_profile_overrides BOOLEAN,has_apply_profile BOOLEAN,has_conditional_profile BOOLEAN,
    has_exclude_profile BOOLEAN,has_waive_exception BOOLEAN,has_remove_exception BOOLEAN,
    has_replace_exception BOOLEAN,has_add_requirement_exception BOOLEAN,
    has_unresolved_exception_conditions BOOLEAN
) LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $support$
DECLARE v_sources TEXT[];v_parent JSONB;v_node JSONB;v_artifact TEXT;v_scope JSONB;
BEGIN
    IF current_setting('transaction_isolation')<>'repeatable read'
       OR current_setting('transaction_read_only')<>'on'
       OR NOT pipeline.one_step_is_separate_login_v1()
       OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant
       OR p_run IS NULL OR p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'verified support reader identity denied' USING ERRCODE='AV001'; END IF;
    IF NOT EXISTS(
        SELECT 1 FROM pipeline.operation_dag_run_governance_v2 g
        WHERE g.canonical_run_id=p_run AND g.parent_workflow_run_id=p_parent_run
    ) THEN RAISE EXCEPTION 'verified support governance pending' USING ERRCODE='P0002'; END IF;
    IF NOT EXISTS(
        SELECT 1 FROM pipeline.operation_dag_run_governance_v2 g
        JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=g.canonical_run_id
        WHERE g.canonical_run_id=p_run AND g.parent_workflow_run_id=p_parent_run
          AND g.parent_workflow_id='alegria-operation-dag-v2-'||p_run::text
          AND g.parent_workflow_type='AlegriaOperationDagV2Workflow'
          AND g.parent_task_queue='alegria-operation-dag-v2'
          AND g.tenant_id=p_tenant AND b.tenant_id=p_tenant
          AND g.context_key=p_context AND b.context_key=p_context
          AND g.plan_hash=p_plan_hash AND b.plan_hash=p_plan_hash
          AND b.parent_workflow_id=g.parent_workflow_id
          AND g.parent_start_sha256=encode(public.digest(p_parent,'sha256'),'hex')
          AND g.issued_by<>session_user AND b.issued_by<>session_user
          AND g.issued_by<>b.issued_by
          AND g.revoked_at IS NULL AND b.revoked_at IS NULL
          AND g.expires_at>clock_timestamp() AND b.expires_at>clock_timestamp()
    ) THEN RAISE EXCEPTION 'verified support business scope denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_scope:=convert_from(p_input,'UTF8')::jsonb;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM p_plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM p_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR ((v_parent #> '{plan,allowed_effects}') @> '["postgres.verified_support.read"]'::jsonb) IS DISTINCT FROM TRUE
       OR (SELECT count(*) FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
           WHERE n->>'instance'=p_instance)<>1
       OR v_scope->>'tenant_id' IS DISTINCT FROM p_tenant
       OR v_scope->>'context_key' IS DISTINCT FROM p_context
       OR v_scope->>'country_code' IS DISTINCT FROM p_country
       OR v_scope->>'visa_type' IS DISTINCT FROM p_visa_family
       OR v_scope->>'applicant_profile' IS DISTINCT FROM p_profile
    THEN RAISE EXCEPTION 'verified support exact run denied' USING ERRCODE='AV001'; END IF;
    SELECT n INTO v_node FROM jsonb_array_elements(v_parent #> '{plan,nodes}') n
        WHERE n->>'instance'=p_instance;
    v_artifact:=v_node #>> '{inputs,scope,artifact}';
    IF v_artifact IS NULL
       OR v_node->'operation' IS DISTINCT FROM '{"id":"knowledge.verified_rules.load","revision":1}'::jsonb
       OR v_node->'permitted_effects' IS DISTINCT FROM '["postgres.verified_support.read"]'::jsonb
       OR v_node->'inputs' IS DISTINCT FROM jsonb_build_object('scope',
            jsonb_build_object('source','external','artifact',v_artifact))
       OR v_parent->'owner_commands'->p_instance->>'owner' IS DISTINCT FROM 'postgres_truth'
       OR v_parent->'owner_commands'->p_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->p_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM '{"id":"knowledge.support_scope","revision":1}'::jsonb
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_input,i) FROM generate_series(0,octet_length(p_input)-1) i))
    THEN RAISE EXCEPTION 'verified support exact artifact denied' USING ERRCODE='AV001'; END IF;
    v_sources:=pipeline.verified_support_read_scope_v1(p_tenant,p_context,p_country,p_visa_family);
    IF v_sources IS NULL OR NOT EXISTS(
        SELECT 1 FROM kb.applicant_profiles p WHERE p.profile_key=p_profile AND p.status='active'
    ) THEN RAISE EXCEPTION 'verified support context/profile denied' USING ERRCODE='AV001'; END IF;
    RETURN QUERY SELECT * FROM verified.support_candidate_rows_v1(p_context,p_profile,p_tenant,v_sources);
END;
$support$;
REVOKE ALL ON FUNCTION pipeline.read_verified_support_for_run_v1(
    UUID,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA
) FROM PUBLIC;

COMMIT;
