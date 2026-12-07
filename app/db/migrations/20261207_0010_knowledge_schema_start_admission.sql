-- Extend the existing exact one-step Start reservation to authored schema DTOs.
-- No new policy, login, permission grant or alternate admission path.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(
    p_request_id UUID,p_run_id UUID,p_tenant_id TEXT,p_principal_id TEXT,
    p_policy_id TEXT,p_context_key TEXT,p_plan_hash TEXT,p_reservation_nonce UUID
) RETURNS BOOLEAN LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE g RECORD; a RECORD; b RECORD; v_now TIMESTAMPTZ;
BEGIN
  IF current_setting('transaction_isolation') <> 'read committed'
     OR NOT pipeline.one_step_is_separate_login_v1()
     OR pipeline.current_session_tenant_v1() IS DISTINCT FROM p_tenant_id
     OR p_request_id IS NULL OR p_run_id IS NULL
     OR p_reservation_nonce IS NULL
     OR p_reservation_nonce='00000000-0000-0000-0000-000000000000'::uuid
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_request_grants_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_request_grants_v1','UPDATE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_request_approvals_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_principal_policies_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_principal_policies_v1','UPDATE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_principal_policies_v1','DELETE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_start_principals_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_start_principals_v1','UPDATE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_one_step_start_principals_v1','DELETE')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_run_governance_v2','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_external_source_attestations_v1','INSERT')
     OR has_table_privilege(session_user,
          'pipeline.operation_dag_business_runs_v1','INSERT') THEN
     RETURN FALSE;
  END IF;
  PERFORM pg_advisory_xact_lock(hashtextextended(
      'operation-dag-business|' || p_run_id::text,0));
  PERFORM pg_advisory_xact_lock(hashtextextended(
      'one-step-request|' || p_request_id::text,0));
  v_now := clock_timestamp();
  SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1
   WHERE request_id=p_request_id FOR UPDATE;
  IF NOT FOUND OR g.run_id IS DISTINCT FROM p_run_id
     OR g.tenant_id IS DISTINCT FROM p_tenant_id
     OR g.principal_id IS DISTINCT FROM p_principal_id
     OR g.policy_id IS DISTINCT FROM p_policy_id
     OR g.context_key IS DISTINCT FROM p_context_key
     OR g.plan_hash IS DISTINCT FROM p_plan_hash
     OR g.parent_workflow_id IS DISTINCT FROM
          'alegria-operation-dag-v2-' || p_run_id::text
     OR g.state<>'unclaimed' OR g.revoked_at IS NOT NULL
     OR g.issued_at>v_now OR g.expires_at<=v_now + interval '90 seconds'
     OR g.issued_by=session_user THEN RETURN FALSE; END IF;
  SELECT * INTO a FROM pipeline.operation_dag_one_step_request_approvals_v1
   WHERE authorization_event_id=g.authorization_event_id;
  IF NOT FOUND OR a.request_id IS DISTINCT FROM p_request_id
     OR a.run_id IS DISTINCT FROM p_run_id OR a.tenant_id IS DISTINCT FROM p_tenant_id
     OR a.principal_id IS DISTINCT FROM p_principal_id
     OR a.policy_id IS DISTINCT FROM p_policy_id
     OR a.context_key IS DISTINCT FROM p_context_key
     OR a.plan_hash IS DISTINCT FROM p_plan_hash
     OR a.expected_start IS DISTINCT FROM g.expected_start
     OR a.limits IS DISTINCT FROM g.limits
     OR a.revoked_at IS NOT NULL OR a.expires_at<=v_now + interval '90 seconds'
     OR a.approved_by=session_user THEN RETURN FALSE; END IF;
  SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1
   WHERE run_id=p_run_id;
  IF NOT FOUND OR b.tenant_id IS DISTINCT FROM p_tenant_id
     OR b.context_key IS DISTINCT FROM p_context_key
     OR b.plan_hash IS DISTINCT FROM p_plan_hash
     OR b.parent_workflow_id IS DISTINCT FROM g.parent_workflow_id
     OR b.revoked_at IS NOT NULL OR b.expires_at<=v_now + interval '90 seconds'
     OR b.issued_by=session_user
     OR NOT EXISTS (SELECT 1 FROM pipeline.tenant_context_ownership o
              WHERE o.tenant_id=p_tenant_id AND o.context_key=p_context_key) THEN
     RETURN FALSE;
  END IF;
  -- The Start LOGIN's own independently provisioned identity + ceiling,
  -- not a principal copied from the client's locator or the grant itself.
  IF NOT EXISTS (
      SELECT 1 FROM pipeline.operation_dag_one_step_start_principals_v1 sp
       WHERE sp.role_name=session_user AND sp.context_key=p_context_key
         AND sp.tenant_id=p_tenant_id AND sp.principal_id=p_principal_id
         AND sp.policy_id=p_policy_id
         AND pipeline.one_step_limits_within_v1(g.limits,sp.max_limits)
  ) THEN RETURN FALSE; END IF;
  -- Site planning is a single local mutation with an exact approved DTO,
  -- not an assertion that the user-supplied change set is an observed HTML source.
  IF g.operation_id='planning.site_plan.commit' AND NOT (
      g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
  ) THEN RETURN FALSE; END IF;
  -- These two scoped observations read existing PG state, not external
  -- provider evidence. The owner independently checks exact History/tenant.
  IF g.operation_id IN ('site.state.read','knowledge.evidence.query',
      'knowledge.schema.commit','knowledge.schema.read') AND NOT (
      g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
  ) THEN RETURN FALSE; END IF;
  IF g.operation_id IN ('monitoring.availability.observe','monitoring.observations.persist',
      'monitoring.observations.query','monitoring.series.compare') AND NOT (
      g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=
          (CASE WHEN g.operation_id='monitoring.series.compare' THEN 0 ELSE 1 END)
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
  ) THEN RETURN FALSE; END IF;
  -- A paid vector search must have its own exact independent tariff grant.
  IF g.operation_id='knowledge.vector_candidates.search' AND NOT (
      g.operation_revision=1
      AND EXISTS (SELECT 1 FROM pipeline.knowledge_vector_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) THEN RETURN FALSE; END IF;
  -- A reviewer vote must never fall back to the generic source-attestation path.
  IF g.operation_id='truth.review.submit' AND NOT (
      g.operation_revision=1 AND g.policy_id='truth-reviewer-v1'
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=2
  ) THEN RETURN FALSE; END IF;
  -- Paid generation cannot use the raw-source exception instead of the
  -- dedicated independently issued evidence/quote record.
  IF g.operation_id='editorial.draft.generate' AND NOT (
      g.operation_revision=1 AND g.operation_id='editorial.draft.generate'
      AND EXISTS (SELECT 1 FROM pipeline.editorial_generation_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) THEN RETURN FALSE; END IF;
  -- Exact CMS DTOs are approved by the existing independent Start roles.
  -- A commit additionally requires the provisioned CMS reviewer identity.
  IF g.operation_id IN ('cms.review.request','cms.review.decision.check',
      'cms.review.decision.commit','cms.approved_revision.select') THEN
      IF NOT (
      g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=
          CASE WHEN g.operation_id='cms.review.decision.check' THEN 0 ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=
          CASE WHEN g.operation_id='cms.review.decision.commit' THEN 1 ELSE 2 END
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
      AND (g.operation_id<>'cms.review.decision.commit' OR g.policy_id='cms-reviewer-v1')
  ) THEN RETURN FALSE; END IF;
  END IF;
  -- Publishing inputs are exact approved typed artifacts, not observed raw HTML.
  -- Apply the same independent principal approval and exact resource ceilings.
  IF g.operation_id IN ('quality.browser.observe','media.asset.inspect','media.asset.materialize',
      'publishing.render_candidate','publishing.artifact.materialize',
      'publishing.preview.validate','publishing.release.check','publishing.release.deliver',
      'publishing.release.verify','publishing.release.rollback','publishing.rebuild_impact.detect') THEN
    IF NOT (
      g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=
          CASE WHEN g.operation_id IN ('publishing.preview.validate','publishing.rebuild_impact.detect') THEN 0 ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=
          CASE WHEN g.operation_id='publishing.release.check' THEN 3
               WHEN g.operation_id IN ('publishing.release.deliver','publishing.release.verify',
                    'publishing.release.rollback','publishing.rebuild_impact.detect') THEN 2
               ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
    ) THEN RETURN FALSE; END IF;
  END IF;
  -- Google consumes exactly one independently authorized provider request.
  -- These inputs are typed queries, not externally authenticated observations.
  IF g.operation_id IN ('google.search_console.performance.query',
      'google.search_console.url_inspection.inspect',
      'google.search_console.sitemaps.list',
      'google.search_console.sitemap.submit',
      'google.analytics_data.report.query',
      'google.pagespeed.audit',
      'google.crux.metrics.query') THEN
    IF NOT (g.operation_id IN ('google.search_console.performance.query',
      'google.search_console.url_inspection.inspect',
      'google.search_console.sitemaps.list',
      'google.search_console.sitemap.submit',
      'google.analytics_data.report.query',
      'google.pagespeed.audit',
      'google.crux.metrics.query')
      AND g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=1
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1) THEN RETURN FALSE; END IF;
  END IF;
  -- DataForSEO is an approved exact typed query, not observed raw content.
  -- This branch changes only the search reservation and preserves all other
  -- predicates from the immediately preceding canonical reservation function.
  IF g.operation_id IN ('dataforseo.google_organic.search',
      'dataforseo.keyword_ideas.discover','dataforseo.keyword_metrics.query') THEN
      IF NOT (
          g.operation_revision=1
          AND g.limits->>'currency_code'='USD'
          AND (g.limits->>'max_effect_dispatches')::numeric=1
          AND (g.limits->>'max_provider_requests')::numeric=1
          AND (g.limits->>'max_charge_minor_units')::numeric>0
          AND (SELECT count(*) FROM jsonb_object_keys(
              g.expected_start->'command_hashes'))=1
          AND (SELECT count(*) FROM jsonb_object_keys(
              g.expected_start->'source_payload_hashes'))=1
          AND EXISTS (
              SELECT 1
              FROM jsonb_each_text(g.expected_start->'command_hashes') cmd
              CROSS JOIN jsonb_each_text(g.expected_start->'source_payload_hashes') query
              WHERE cmd.value=query.value
          )
      ) THEN RETURN FALSE; END IF;
  ELSE
  -- An approved zero-effect *pure calculation* may consume one exact-hash
  -- user-supplied DTO without claiming authenticated source provenance. Both
  -- independent SQL roles already bound the exact command, payload hash,
  -- operation, tenant, user and one-use budget. This exception is strictly
  -- enumerated: never admit a provider/effect, a future revision, a multi-
  -- source request or a nonzero budget through the pure-input path.
  -- Manual editorial input is an approved answer, not captured HTML.
  -- One exact approved input, one PG dispatch, no provider or charge.
  -- The effect owner still has to attest History and the stored task.
  IF NOT (
      g.operation_revision=1
      AND g.operation_id IN (
          'seo_steps.extract_procedural_rules',
          'seo_steps.normalize_serp_queries',
          'seo_steps.build_seo_opportunities',
          'truth.judge_completeness',
          'truth.detect_contradictions',
          'semantic.entity_spans'
      )
      AND (g.limits->>'max_effect_dispatches')::numeric=0
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
  ) AND NOT (
      g.operation_revision=1
      AND g.operation_id='editorial.draft.submit_manual'
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
  ) AND NOT (
      -- A human vote is an independently approved pair of exact DTOs,
      -- not an assertion that either DTO is an observed raw source.
      g.operation_revision=1
      AND g.operation_id='truth.review.submit'
      AND g.policy_id='truth-reviewer-v1'
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=2
  ) AND NOT (
      g.operation_revision=1 AND g.operation_id='editorial.draft.generate'
      AND EXISTS (SELECT 1 FROM pipeline.editorial_generation_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) AND NOT (
      g.operation_revision=1 AND g.operation_id='knowledge.vector_candidates.search'
      AND EXISTS (SELECT 1 FROM pipeline.knowledge_vector_admissions_v1 e
          WHERE e.grant_id=g.request_id AND e.run_id=g.run_id AND e.tenant_id=g.tenant_id
            AND e.issued_by<>session_user AND e.revoked_at IS NULL
            AND e.expires_at>v_now+interval '90 seconds'
            AND g.expected_start->'source_payload_hashes'->>e.artifact_id=e.source_hash
            AND g.expected_start->'command_hashes'->>e.instance_id=e.command_hash)
  ) AND NOT (
      g.operation_id='planning.site_plan.commit' AND g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
  ) AND NOT (
      g.operation_id IN ('site.state.read','knowledge.evidence.query',
      'knowledge.schema.commit','knowledge.schema.read')
      AND (
      g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
      )
  ) AND NOT (
      g.operation_id IN ('cms.review.request','cms.review.decision.check',
      'cms.review.decision.commit','cms.approved_revision.select')
      AND (
      g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=
          CASE WHEN g.operation_id='cms.review.decision.check' THEN 0 ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'source_payload_hashes'))=
          CASE WHEN g.operation_id='cms.review.decision.commit' THEN 1 ELSE 2 END
      AND (SELECT count(*) FROM jsonb_object_keys(
          g.expected_start->'command_hashes'))=1
      AND (g.operation_id<>'cms.review.decision.commit' OR g.policy_id='cms-reviewer-v1')
  )
  ) AND NOT (
      g.operation_id IN ('quality.browser.observe','media.asset.inspect','media.asset.materialize',
      'publishing.render_candidate','publishing.artifact.materialize',
      'publishing.preview.validate','publishing.release.check','publishing.release.deliver',
      'publishing.release.verify','publishing.release.rollback','publishing.rebuild_impact.detect')
      AND (
      g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=
          CASE WHEN g.operation_id IN ('publishing.preview.validate','publishing.rebuild_impact.detect') THEN 0 ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=
          CASE WHEN g.operation_id='publishing.release.check' THEN 3
               WHEN g.operation_id IN ('publishing.release.deliver','publishing.release.verify',
                    'publishing.release.rollback','publishing.rebuild_impact.detect') THEN 2
               ELSE 1 END
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
      )
  ) AND NOT (
      g.operation_id IN ('google.search_console.performance.query',
      'google.search_console.url_inspection.inspect',
      'google.search_console.sitemaps.list',
      'google.search_console.sitemap.submit',
      'google.analytics_data.report.query',
      'google.pagespeed.audit',
      'google.crux.metrics.query')
      AND g.operation_revision=1
      AND (g.limits->>'max_provider_requests')::numeric=1
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (g.limits->>'max_effect_dispatches')::numeric=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
  ) AND NOT (
      g.operation_id IN ('monitoring.availability.observe','monitoring.observations.persist',
      'monitoring.observations.query','monitoring.series.compare')
      AND g.operation_revision=1
      AND (g.limits->>'max_effect_dispatches')::numeric=
          (CASE WHEN g.operation_id='monitoring.series.compare' THEN 0 ELSE 1 END)
      AND (g.limits->>'max_provider_requests')::numeric=0
      AND (g.limits->>'max_charge_minor_units')::numeric=0
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'source_payload_hashes'))=1
      AND (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))=1
  ) AND EXISTS (SELECT 1 FROM jsonb_each_text(g.expected_start->'source_payload_hashes') src
       WHERE NOT EXISTS (
         SELECT 1 FROM pipeline.operation_dag_external_source_attestations_v1 att
          WHERE att.run_id=p_run_id AND att.tenant_id=p_tenant_id
            AND att.context_key=p_context_key AND att.plan_hash=p_plan_hash
            AND att.artifact_id=src.key AND att.payload_hash=src.value
            AND att.revoked_at IS NULL AND att.expires_at>v_now + interval '90 seconds'
       )) THEN RETURN FALSE; END IF;
  END IF;
  UPDATE pipeline.operation_dag_one_step_request_grants_v1
    SET state='reserved', reservation_nonce=p_reservation_nonce,
        reserved_by=session_user,reserved_at=v_now
    WHERE request_id=p_request_id AND state='unclaimed';
  RETURN FOUND;
END;
$$;

REVOKE ALL ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(
    UUID,UUID,TEXT,TEXT,TEXT,TEXT,TEXT,UUID) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.knowledge_schema_request_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_operation TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_auth JSONB;v_req JSONB;v_scope JSONB;v_source JSONB;v_context TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_operation NOT IN ('knowledge.schema.commit','knowledge.schema.read')
       OR p_operation IS NULL OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Knowledge schema request denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_scope:=CASE WHEN p_operation='knowledge.schema.commit' THEN v_req#>'{schema,scope}'
        ELSE v_req->'scope' END;
    v_context:='topic|'||(v_scope->>'site_key')||'|'||(v_scope->>'topic_key');
    -- Refuse the foreign scope before looking up the run or its reservation.
    IF v_tenant IS NULL OR v_scope->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
           WHERE o.context_key=v_context AND o.tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Knowledge schema scope denied' USING ERRCODE='AV001'; END IF;
    SELECT jsonb_agg(get_byte(p_input,idx) ORDER BY idx) INTO v_source
        FROM generate_series(0,octet_length(p_input)-1) AS bytes(idx);
    v_auth:=pipeline.require_exact_observation_start_v1(
        p_run,p_parent_run,p_parent,p_operation,jsonb_build_object('input',v_source),'knowledge');
    IF v_scope->>'tenant_id' IS DISTINCT FROM v_auth->>'tenant_id'
       OR v_context IS DISTINCT FROM v_auth->>'context_key'
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
           WHERE o.context_key=v_context AND o.tenant_id=v_auth->>'tenant_id')
    THEN RAISE EXCEPTION 'Knowledge schema scope denied' USING ERRCODE='AV001'; END IF;
    RETURN v_req;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.knowledge_schema_request_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;

COMMIT;
