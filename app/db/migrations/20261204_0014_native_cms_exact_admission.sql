-- Existing one-step authority for the independent CMS transactions.
-- No new identity store, service or public grants. The runtime verifies
-- reciprocal Temporal History and BLAKE3 port hashes before SQL COMMIT.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.execute_cms_effect_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_first BYTEA,p_second BYTEA,
    p_revision_hash TEXT,p_queue_state TEXT,p_document_id TEXT)
RETURNS TABLE(result_payload JSONB,expected_source_hashes JSONB,expected_command_hash TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    g RECORD;a RECORD;h RECORD;b RECORD;
    v_request UUID;v_parent JSONB;v_node JSONB;v_instance TEXT;
    v_first JSONB;v_second JSONB;v_first_port TEXT;v_second_port TEXT;
    v_first_schema TEXT;v_second_schema TEXT;v_effect TEXT;
    v_artifact TEXT;v_artifact2 TEXT;v_expected JSONB;v_inputs JSONB;
    v_execution TEXT;v_candidate JSONB;v_result JSONB;v_replay BOOLEAN;
    v_parent_sha TEXT;v_size BIGINT;
BEGIN
    IF v_tenant IS NULL OR NOT pipeline.one_step_is_separate_login_v1()
       OR current_setting('transaction_isolation')<>'read committed'
       OR p_run IS NULL OR p_parent_run IS NULL
       OR octet_length(p_parent_run) NOT BETWEEN 1 AND 128
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
       OR p_first IS NULL OR octet_length(p_first) NOT BETWEEN 1 AND 524288
       OR COALESCE(octet_length(p_second),0)>524288
       OR EXISTS (
           SELECT 1 FROM pg_class t JOIN pg_namespace n ON n.oid=t.relnamespace
           WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
             AND t.relkind IN ('r','p','v','m','f')
             AND (has_any_column_privilege(session_user,t.oid,'INSERT')
               OR has_any_column_privilege(session_user,t.oid,'UPDATE')
               OR has_table_privilege(session_user,t.oid,'DELETE')
               OR has_table_privilege(session_user,t.oid,'TRUNCATE')))
       OR has_any_column_privilege(session_user,'pipeline.cms_review_receipts_v1','SELECT')
       OR has_function_privilege(session_user,
           'pipeline.record_cms_review_request_v1(text,text,text,jsonb,jsonb,jsonb,text)','EXECUTE')
       OR has_function_privilege(session_user,
           'pipeline.record_cms_review_decision_v1(text,text,text,text,jsonb,text)','EXECUTE')
       OR has_function_privilege(session_user,
           'pipeline.select_cms_approved_revision_v1(text,text,jsonb,jsonb)','EXECUTE')
       OR has_function_privilege(session_user,
           'pipeline.lock_cms_review_revision_v1(text,text,jsonb,jsonb)','EXECUTE')
    THEN RAISE EXCEPTION 'CMS owner identity denied' USING ERRCODE='AV001'; END IF;
    v_parent:=convert_from(p_parent,'UTF8')::jsonb;
    v_first:=convert_from(p_first,'UTF8')::jsonb;
    IF p_second IS NOT NULL THEN v_second:=convert_from(p_second,'UTF8')::jsonb; END IF;
    v_size:=octet_length(p_first)+COALESCE(octet_length(p_second),0);
    v_parent_sha:=encode(public.digest(p_parent,'sha256'),'hex');

    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-business|'||p_run::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('operation-dag-canonical|'||p_run::text,0));
    SELECT gr.request_id INTO v_request FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.run_id=p_run AND gr.tenant_id=v_tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS Start grant pending' USING ERRCODE='P0002'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('one-step-request|'||v_request::text,0));
    SELECT * INTO g FROM pipeline.operation_dag_one_step_request_grants_v1 gr
        WHERE gr.request_id=v_request FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS Start grant missing' USING ERRCODE='AV001'; END IF;
    IF g.state IN ('reserved','start_outcome_unknown') AND g.revoked_at IS NULL
       AND g.expires_at>clock_timestamp()
    THEN RAISE EXCEPTION 'CMS Start confirmation pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO h FROM pipeline.operation_dag_run_governance_v2
        WHERE parent_workflow_run_id=p_parent_run AND canonical_run_id=p_run;
    IF NOT FOUND THEN RAISE EXCEPTION 'CMS governance pending' USING ERRCODE='P0002'; END IF;
    SELECT * INTO b FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=p_run;
    IF NOT FOUND OR g.state IS DISTINCT FROM 'start_confirmed'
       OR g.run_id IS DISTINCT FROM p_run OR g.tenant_id IS DISTINCT FROM v_tenant
       OR g.operation_revision<>1 OR g.issued_by=session_user OR g.reserved_by=session_user
       OR h.issued_by=session_user OR b.issued_by=session_user OR h.issued_by=b.issued_by
       OR g.context_key IS DISTINCT FROM h.context_key
       OR g.parent_workflow_id IS DISTINCT FROM h.parent_workflow_id
       OR g.plan_hash IS DISTINCT FROM h.plan_hash
       OR (g.limits->>'max_effect_dispatches')::numeric<>1
       OR (g.limits->>'max_provider_requests')::numeric<>0
       OR (g.limits->>'max_charge_minor_units')::numeric<>0
       OR v_size>(g.limits->>'max_admitted_source_bytes')::numeric
    THEN RAISE EXCEPTION 'CMS Start denied' USING ERRCODE='AV001'; END IF;
    SELECT * INTO a FROM pipeline.operation_dag_one_step_request_approvals_v1 ap
        WHERE ap.authorization_event_id=g.authorization_event_id FOR SHARE;
    IF NOT FOUND OR a.approved_by IN (session_user,g.issued_by,g.reserved_by)
       OR a.request_id IS DISTINCT FROM g.request_id OR a.run_id IS DISTINCT FROM p_run
       OR a.tenant_id IS DISTINCT FROM v_tenant OR a.context_key IS DISTINCT FROM g.context_key
       OR a.principal_id IS DISTINCT FROM g.principal_id OR a.policy_id IS DISTINCT FROM g.policy_id
       OR a.operation_id IS DISTINCT FROM g.operation_id OR a.operation_revision IS DISTINCT FROM 1
       OR a.parent_workflow_id IS DISTINCT FROM g.parent_workflow_id
       OR a.plan_hash IS DISTINCT FROM g.plan_hash OR a.expected_start IS DISTINCT FROM g.expected_start
       OR a.limits IS DISTINCT FROM g.limits
       OR NOT EXISTS (SELECT 1 FROM pipeline.operation_dag_one_step_principal_policies_v1 pol
           WHERE pol.role_name=a.approved_by AND pol.tenant_id=v_tenant
             AND pol.context_key=g.context_key AND pol.principal_id=g.principal_id
             AND pol.policy_id=g.policy_id)
    THEN RAISE EXCEPTION 'CMS principal approval denied' USING ERRCODE='AV001'; END IF;

    CASE g.operation_id
      WHEN 'cms.review.request' THEN
        v_first_port:='revision';v_first_schema:='editorial.revision';
        v_second_port:='assessment';v_second_schema:='editorial.admissibility';
        v_effect:='postgres.cms.review.request';
        IF p_revision_hash IS NULL OR p_revision_hash !~ '^[0-9a-f]{64}$'
           OR p_document_id IS NULL OR p_document_id !~ '^[0-9a-f]{64}$' OR p_queue_state IS NOT NULL
        THEN RAISE EXCEPTION 'CMS request arguments denied' USING ERRCODE='AV001'; END IF;
      WHEN 'cms.review.decision.commit' THEN
        v_first_port:='decision';v_first_schema:='cms.checked_decision';
        v_effect:='postgres.cms.review.decision.commit';
        IF g.policy_id<>'cms-reviewer-v1'
           OR v_first #>> '{decision,actor_role}' IS DISTINCT FROM 'seo_editor'
           OR p_second IS NOT NULL OR p_revision_hash IS NOT NULL OR p_queue_state IS NULL
           OR p_document_id IS NOT NULL
        THEN RAISE EXCEPTION 'CMS authenticated editor required' USING ERRCODE='AV001'; END IF;
      WHEN 'cms.approved_revision.select' THEN
        v_first_port:='revision';v_first_schema:='editorial.revision';
        v_second_port:='decision';v_second_schema:='cms.decision_receipt';
        v_effect:='postgres.cms.approved_revision.read';
        IF p_revision_hash IS NOT NULL OR p_queue_state IS NOT NULL OR p_document_id IS NOT NULL
        THEN RAISE EXCEPTION 'CMS selection arguments denied' USING ERRCODE='AV001'; END IF;
      ELSE RAISE EXCEPTION 'CMS operation denied' USING ERRCODE='AV001';
    END CASE;
    IF v_parent->>'schema_revision' IS DISTINCT FROM '6'
       OR v_parent #>> '{plan,hash}' IS DISTINCT FROM g.plan_hash
       OR v_parent #>> '{plan,scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR v_parent #>> '{plan,scope,run_id}' IS DISTINCT FROM p_run::text
       OR v_parent #> '{plan,allowed_effects}' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR jsonb_array_length(v_parent #> '{plan,nodes}') IS DISTINCT FROM 1
    THEN RAISE EXCEPTION 'CMS exact parent denied' USING ERRCODE='AV001'; END IF;
    v_node:=v_parent #> '{plan,nodes,0}';v_instance:=v_node->>'instance';
    v_artifact:=v_node->'inputs'->v_first_port->>'artifact';
    v_expected:=g.expected_start->'source_payload_hashes';
    v_inputs:=jsonb_build_object(v_first_port,jsonb_build_object('source','external','artifact',v_artifact));
    IF v_instance IS NULL OR octet_length(v_instance) NOT BETWEEN 1 AND 128
       OR v_artifact IS NULL
       OR NOT (v_expected ? v_artifact)
       OR v_node->'operation' IS DISTINCT FROM jsonb_build_object('id',g.operation_id,'revision',1)
       OR v_node->'permitted_effects' IS DISTINCT FROM jsonb_build_array(v_effect)
       OR v_parent->'owner_commands'->v_instance->>'owner' IS DISTINCT FROM 'postgres_store'
       OR v_parent->'owner_commands'->v_instance->'operation' IS DISTINCT FROM v_node->'operation'
       OR v_parent->'owner_commands'->v_instance->'command_bytes' IS DISTINCT FROM '[123,125]'::jsonb
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'owner_commands'))<>1
       OR NOT (g.expected_start->'command_hashes' ? v_instance)
       OR (SELECT count(*) FROM jsonb_object_keys(g.expected_start->'command_hashes'))<>1
       OR v_parent->'admitted'->v_artifact->'schema' IS DISTINCT FROM jsonb_build_object('id',v_first_schema,'revision',1)
       OR v_parent->'admitted'->v_artifact->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
       OR v_parent->'admitted'->v_artifact->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
          SELECT get_byte(p_first,i) FROM generate_series(0,octet_length(p_first)-1) i))
    THEN RAISE EXCEPTION 'CMS first exact port denied' USING ERRCODE='AV001'; END IF;
    IF v_second_port IS NOT NULL THEN
        v_artifact2:=v_node->'inputs'->v_second_port->>'artifact';
        v_inputs:=v_inputs||jsonb_build_object(v_second_port,jsonb_build_object('source','external','artifact',v_artifact2));
        IF p_second IS NULL OR octet_length(p_second)=0 OR v_artifact2 IS NULL OR v_artifact2=v_artifact
           OR NOT (v_expected ? v_artifact2)
           OR (SELECT count(*) FROM jsonb_object_keys(v_expected))<>2
           OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'admitted'))<>2
           OR v_parent->'admitted'->v_artifact2->'schema' IS DISTINCT FROM jsonb_build_object('id',v_second_schema,'revision',1)
           OR v_parent->'admitted'->v_artifact2->'scope' IS DISTINCT FROM v_parent #> '{plan,scope}'
           OR v_parent->'admitted'->v_artifact2->'payload' IS DISTINCT FROM to_jsonb(ARRAY(
              SELECT get_byte(p_second,i) FROM generate_series(0,octet_length(p_second)-1) i))
        THEN RAISE EXCEPTION 'CMS second exact port denied' USING ERRCODE='AV001'; END IF;
    ELSIF (SELECT count(*) FROM jsonb_object_keys(v_expected))<>1
       OR (SELECT count(*) FROM jsonb_object_keys(v_parent->'admitted'))<>1
    THEN RAISE EXCEPTION 'CMS single port required' USING ERRCODE='AV001'; END IF;
    IF v_node->'inputs' IS DISTINCT FROM v_inputs
    THEN RAISE EXCEPTION 'CMS exact port set denied' USING ERRCODE='AV001'; END IF;

    -- The database derives the one-use write key from the independently
    -- reserved grant, not from a caller-selected dispatch identifier.
    v_execution:=encode(public.digest('cms-review-grant|'||v_request::text,'sha256'),'hex');
    v_replay:=EXISTS(SELECT 1 FROM pipeline.cms_review_receipts_v1 rr WHERE rr.execution_key=v_execution);
    IF NOT pipeline.operation_dag_governance_matches_v2(p_run,v_tenant,g.context_key,
        g.parent_workflow_id,p_parent_run,g.plan_hash,v_parent_sha,NOT v_replay)
       OR (NOT v_replay AND (g.revoked_at IS NOT NULL OR a.revoked_at IS NOT NULL
           OR g.expires_at<=clock_timestamp() OR a.expires_at<=clock_timestamp()))
    THEN RAISE EXCEPTION 'CMS authority inactive' USING ERRCODE='AV001'; END IF;
    CASE g.operation_id
      WHEN 'cms.review.request' THEN
        v_candidate:=jsonb_build_object('page_node_key',v_second->>'page_node_key',
            'revision_id',v_second->>'revision_id','draft_key',v_first #>> '{normalized,draft_key}',
            'revision_hash',p_revision_hash);
        v_result:=pipeline.record_cms_review_request_v1(v_tenant,g.context_key,v_execution,v_candidate,v_first,v_second,p_document_id);
      WHEN 'cms.review.decision.commit' THEN
        v_result:=pipeline.record_cms_review_decision_v1(v_tenant,g.context_key,v_execution,g.principal_id,v_first,p_queue_state);
      WHEN 'cms.approved_revision.select' THEN
        v_result:=pipeline.select_cms_approved_revision_v1(v_tenant,g.context_key,v_first,v_second);
    END CASE;
    RETURN QUERY SELECT v_result,v_expected,g.expected_start->'command_hashes'->>v_instance;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.execute_cms_effect_v1(UUID,TEXT,BYTEA,BYTEA,BYTEA,TEXT,TEXT,TEXT) FROM PUBLIC;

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
  -- DataForSEO is an approved exact typed query, not observed raw content.
  -- This branch changes only the search reservation and preserves all other
  -- predicates from the immediately preceding canonical reservation function.
  IF g.operation_id='dataforseo.google_organic.search' THEN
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

COMMIT;
