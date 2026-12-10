-- Preserve exact business-target lineage for durable knowledge created by an
-- admitted workspace. Each changed read joins its original immutable receipt
-- or revision to the exact run; principal identity and tenant checks remain.
-- Each changed write still calls exact node/History admission before reading
-- the principal. No raw-capture or paid-provider scope is changed here.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE OR REPLACE FUNCTION pipeline.commit_source_policy_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_policy JSONB;v_context TEXT;v_kind TEXT;v_key TEXT;v_status TEXT;v_group TEXT;
    v_expected BIGINT;v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_principal TEXT;
    v_result JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_old pipeline.source_policy_receipts_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Source policy input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;v_policy:=v_req->'policy';
    v_context:='topic|'||(v_policy#>>'{scope,site_key}')||'|'||(v_policy#>>'{scope,topic_key}');
    v_kind:=v_policy#>>'{source,kind}';v_key:=v_policy#>>'{source,key}';
    v_status:=v_policy->>'status';v_group:=v_policy#>>'{authority,independence_group_key}';
    IF v_tenant IS NULL OR v_policy#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_kind,'') NOT IN ('authored','captured')
       OR (v_kind='authored' AND coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR (v_kind='captured' AND (coalesce(v_key,'') NOT LIKE 'https://%' OR octet_length(v_key)>4096))
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_status,'') NOT IN ('enabled','withdrawn')
       OR coalesce(v_policy#>>'{authority,authority_class}','') NOT IN
           ('primary_authority','delegated_authority','official_publisher','editorial','agency','forum','unknown')
       OR jsonb_typeof(v_policy#>'{authority,trust_level}') IS DISTINCT FROM 'number'
       OR coalesce(v_policy#>>'{authority,trust_level}','') !~ '^[0-9]+$'
       OR (v_policy#>>'{authority,trust_level}')::numeric NOT BETWEEN 0 AND 5
       OR (v_status='enabled' AND v_group IS NULL)
       OR (v_group IS NOT NULL AND (octet_length(v_group) NOT BETWEEN 1 AND 512 OR btrim(v_group)<>v_group))
       OR jsonb_typeof(v_policy->'freshness_ttl_days') IS DISTINCT FROM 'number'
       OR coalesce(v_policy->>'freshness_ttl_days','') !~ '^[0-9]+$'
       OR (v_policy->>'freshness_ttl_days')::numeric NOT BETWEEN 1 AND 4294967295
       OR jsonb_typeof(v_policy->'reason') IS DISTINCT FROM 'string'
       OR octet_length(v_policy->>'reason') NOT BETWEEN 1 AND 4096
       OR btrim(v_policy->>'reason')<>v_policy->>'reason'
       OR jsonb_typeof(v_req->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_policy->'revision') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'expected_revision','') !~ '^[0-9]+$'
       OR coalesce(v_policy->>'revision','') !~ '^[0-9]+$'
       OR (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_policy->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Source policy scope or decision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_policy->>'revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Source policy revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'evidence.source_policy.commit',
        'postgres_store','postgres.evidence.source_policy.commit','evidence.source_policy_commit');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND pipeline.site_architect_policy_context_matches_v1(context_key,v_context,v_tenant);
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Source policy principal unavailable' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('source-policy|'||v_context||'|'||v_kind||'|'||
        encode(public.digest(v_key,'sha256'),'hex'),0));
    IF EXISTS(SELECT 1 FROM kb.source_policy_revisions_v1
        WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key<>v_key)
    THEN RAISE EXCEPTION 'Source policy identity collision' USING ERRCODE='AV003'; END IF;
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.source_policy_receipts_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
           OR v_old.context_key IS DISTINCT FROM v_context OR v_old.source_kind IS DISTINCT FROM v_kind
           OR v_old.source_key IS DISTINCT FROM v_key OR v_old.revision IS DISTINCT FROM v_revision
        THEN RAISE EXCEPTION 'Source policy receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        IF v_kind='authored' THEN
            IF NOT EXISTS(SELECT 1 FROM kb.authored_source_snapshots_v1
                WHERE context_key=v_context AND source_key=v_key)
            THEN RAISE EXCEPTION 'Authored policy source missing' USING ERRCODE='P0002'; END IF;
        ELSE
            -- Only an actually registered capture in this topic can acquire a
            -- policy. The final origin, not a redirected request, is the key.
            IF NOT EXISTS(SELECT 1 FROM pipeline.raw_source_registration_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE r.tenant_id=v_tenant AND b.tenant_id=v_tenant
                  AND b.context_key=v_context AND r.final_url=v_key)
            THEN RAISE EXCEPTION 'Captured policy source missing' USING ERRCODE='P0002'; END IF;
        END IF;
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.source_policy_revisions_v1
            WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key=v_key;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Source policy revision conflict' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.source_policy_revisions_v1(context_key,source_kind,source_key,revision,policy_doc,recorded_by)
            VALUES(v_context,v_kind,v_key,v_revision,v_policy,v_principal);
        INSERT INTO pipeline.source_policy_receipts_v1
            (run_id,instance,dispatch_key,input_sha256,context_key,source_kind,source_key,revision)
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_kind,v_key,v_revision);
    END IF;
    SELECT jsonb_build_object('policy',policy_doc,'recorded_by',recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM recorded_at))::bigint) INTO v_result
        FROM kb.source_policy_revisions_v1
        WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key=v_key AND revision=v_revision
          AND policy_doc=v_policy AND recorded_by=v_principal;
    IF v_result IS NULL THEN RAISE EXCEPTION 'Source policy receipt invalid' USING ERRCODE='AV003'; END IF;
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.read_knowledge_candidate_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim_key TEXT;v_kind TEXT;v_revision BIGINT;
    v_result JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Candidate read input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim_key:=v_req->>'claim_key';v_kind:=v_req#>>'{version,kind}';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
                     WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_kind,'') NOT IN ('current','exact')
    THEN RAISE EXCEPTION 'Candidate read scope or identity denied' USING ERRCODE='AV001'; END IF;
    IF v_kind='exact' THEN
        IF jsonb_typeof(v_req#>'{version,revision}') IS DISTINCT FROM 'number'
           OR coalesce(v_req#>>'{version,revision}','') !~ '^[0-9]+$'
           OR (v_req#>>'{version,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Candidate read revision denied' USING ERRCODE='AV001'; END IF;
        v_revision:=(v_req#>>'{version,revision}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.candidate.read',
        'postgres_store','postgres.knowledge.candidate.read','knowledge.candidate_read');
    SELECT jsonb_build_object('candidate',c.candidate_doc,
        'recorded_at_utc_seconds',floor(extract(epoch FROM c.recorded_at))::bigint,
        'dispatch_key',CASE WHEN b.tenant_id=v_tenant
            AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant) THEN r.dispatch_key END)
        INTO v_result
        FROM kb.knowledge_candidate_revisions_v1 c
        LEFT JOIN pipeline.knowledge_candidate_receipts_v1 r
          USING(context_key,claim_key,revision)
        LEFT JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
        WHERE c.context_key=v_context AND c.claim_key=v_claim_key
          AND (v_revision IS NULL OR c.revision=v_revision)
        ORDER BY c.revision DESC LIMIT 1;
    IF v_result IS NOT NULL AND v_result->>'dispatch_key' IS NULL
    THEN RAISE EXCEPTION 'Candidate receipt missing or foreign' USING ERRCODE='AV003'; END IF;
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.record_candidate_expert_decision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim TEXT;v_candidate BIGINT;v_expected BIGINT;
    v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_principal TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_row kb.candidate_expert_decisions_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Expert decision input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim:=v_req->>'claim_key';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_req->>'conclusion','') NOT IN ('confirm','reject','clarify','needs_research')
       OR jsonb_typeof(v_req->'reason') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'reason') NOT BETWEEN 1 AND 4096
       OR btrim(v_req->>'reason')<>v_req->>'reason'
       OR jsonb_typeof(v_req->'additional_evidence') IS DISTINCT FROM 'array'
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','expected_decision_revision','decision_revision']) AS keys(key)
           WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
              OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Expert decision scope or identity denied' USING ERRCODE='AV001'; END IF;
    IF jsonb_array_length(v_req->'additional_evidence')>4
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_req->'additional_evidence') AS item(doc)
          WHERE jsonb_typeof(item.doc->'evidence') IS DISTINCT FROM 'object'
             OR coalesce(item.doc->>'relation','') NOT IN ('supports','contradicts','context')
             OR jsonb_typeof(item.doc#>'{evidence,quote}') IS DISTINCT FROM 'string')
       OR (SELECT coalesce(sum(octet_length(item.doc#>>'{evidence,quote}')),0)
           FROM jsonb_array_elements(v_req->'additional_evidence') AS item(doc))>4096
    THEN RAISE EXCEPTION 'Expert evidence denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'candidate_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_req->>'decision_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_req->>'expected_decision_revision')::numeric>=9223372036854775807
    THEN RAISE EXCEPTION 'Expert decision revision denied' USING ERRCODE='AV001'; END IF;
    v_candidate:=(v_req->>'candidate_revision')::bigint;
    v_expected:=(v_req->>'expected_decision_revision')::bigint;
    v_revision:=(v_req->>'decision_revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Expert decision revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.expert_decision.record',
        'postgres_store','postgres.knowledge.expert_decision.record','knowledge.candidate_expert_decision');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND pipeline.site_architect_policy_context_matches_v1(context_key,v_context,v_tenant);
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Expert principal missing' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-candidate|'||v_context||'|'||v_claim,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_row FROM kb.candidate_expert_decisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.dispatch_key IS DISTINCT FROM p_dispatch OR v_row.input_sha256 IS DISTINCT FROM v_sha
           OR v_row.decision_doc IS DISTINCT FROM v_req OR v_row.recorded_by IS DISTINCT FROM v_principal
        THEN RAISE EXCEPTION 'Expert decision receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.knowledge_candidate_revisions_v1
            WHERE context_key=v_context AND claim_key=v_claim;
        IF v_current<>v_candidate THEN RAISE EXCEPTION 'Candidate missing or changed; reconsider' USING ERRCODE='AV005'; END IF;
        IF NOT EXISTS(SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1
            WHERE context_key=v_context AND claim_key=v_claim AND revision=v_candidate)
        THEN RAISE EXCEPTION 'Candidate receipt missing' USING ERRCODE='AV003'; END IF;
        SELECT coalesce(max(decision_revision),0) INTO v_current FROM kb.candidate_expert_decisions_v1
            WHERE context_key=v_context AND claim_key=v_claim AND candidate_revision=v_candidate;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Expert decision changed' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.candidate_expert_decisions_v1
            (context_key,claim_key,candidate_revision,decision_revision,decision_doc,recorded_by,
             run_id,instance,dispatch_key,input_sha256)
            VALUES(v_context,v_claim,v_candidate,v_revision,v_req,v_principal,p_run,p_instance,p_dispatch,v_sha)
            RETURNING * INTO v_row;
    END IF;
    RETURN jsonb_build_object('record',jsonb_build_object('decision',v_row.decision_doc,'recorded_by',v_row.recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM v_row.recorded_at))::bigint,'dispatch_key',v_row.dispatch_key),
        'materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,v_row.decision_doc));
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.query_candidate_expert_decisions_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim TEXT;v_view TEXT;v_limit INT;
    v_after_claim TEXT;v_after_candidate BIGINT;v_after_decision BIGINT;v_result JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
    THEN RAISE EXCEPTION 'Expert decision query input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim:=v_req->>'claim_key';v_view:=v_req->>'view';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR (v_claim IS NOT NULL AND v_claim COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$')
       OR coalesce(v_view,'') NOT IN ('history','current_unresolved')
       OR jsonb_typeof(v_req->'limit') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'limit','') !~ '^[0-9]+$'
    THEN RAISE EXCEPTION 'Expert decision query scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'limit')::numeric NOT BETWEEN 1 AND 16
    THEN RAISE EXCEPTION 'Expert decision query limit denied' USING ERRCODE='AV001'; END IF;
    v_limit:=(v_req->>'limit')::int;
    IF v_req->'after' IS NOT NULL AND v_req->'after'<>'null'::jsonb THEN
        v_after_claim:=v_req#>>'{after,claim_key}';
        IF coalesce(v_after_claim,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
           OR (v_claim IS NOT NULL AND v_after_claim<>v_claim)
           OR EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','decision_revision']) AS keys(key)
               WHERE jsonb_typeof(v_req->'after'->key) IS DISTINCT FROM 'number'
                  OR coalesce(v_req->'after'->>key,'') !~ '^[0-9]+$')
        THEN RAISE EXCEPTION 'Expert decision query cursor denied' USING ERRCODE='AV001'; END IF;
        IF (v_req#>>'{after,candidate_revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
           OR (v_req#>>'{after,decision_revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Expert decision query cursor revision denied' USING ERRCODE='AV001'; END IF;
        v_after_candidate:=(v_req#>>'{after,candidate_revision}')::bigint;
        v_after_decision:=(v_req#>>'{after,decision_revision}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.expert_decisions.query',
        'postgres_store','postgres.knowledge.expert_decisions.query','knowledge.expert_decision_query');
    SELECT coalesce(jsonb_agg(q.doc ORDER BY q.claim_key COLLATE "C",q.candidate_revision,q.decision_revision),'[]'::jsonb)
        INTO v_result
        FROM (
            SELECT d.claim_key,d.candidate_revision,d.decision_revision,
                jsonb_build_object('decision',d.decision_doc,
                    'recorded_by',CASE WHEN b.tenant_id=v_tenant
                                       AND pipeline.site_architect_policy_context_matches_v1(b.context_key,d.context_key,v_tenant)
                                       AND b.policy_principal_id=d.recorded_by THEN d.recorded_by END,
                    'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,
                    'dispatch_key',d.dispatch_key) AS doc
            FROM kb.candidate_expert_decisions_v1 d
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=d.run_id
            WHERE d.context_key=v_context AND (v_claim IS NULL OR d.claim_key=v_claim)
              AND (v_after_claim IS NULL OR
                  (d.claim_key COLLATE "C",d.candidate_revision,d.decision_revision)>
                  (v_after_claim COLLATE "C",v_after_candidate,v_after_decision))
              AND (v_view='history' OR (
                  d.decision_doc->>'conclusion' IN ('clarify','needs_research')
                  AND NOT EXISTS(SELECT 1 FROM kb.knowledge_candidate_revisions_v1 c
                      WHERE c.context_key=d.context_key AND c.claim_key=d.claim_key AND c.revision>d.candidate_revision)
                  AND NOT EXISTS(SELECT 1 FROM kb.candidate_expert_decisions_v1 newer
                      WHERE newer.context_key=d.context_key AND newer.claim_key=d.claim_key
                        AND newer.candidate_revision=d.candidate_revision AND newer.decision_revision>d.decision_revision)))
            ORDER BY d.claim_key COLLATE "C",d.candidate_revision,d.decision_revision
            LIMIT v_limit+1
        ) q;
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.resolve_knowledge_admissibility_v1(
    v_context TEXT,v_tenant TEXT,v_claim TEXT)
RETURNS JSONB LANGUAGE plpgsql STABLE STRICT SET search_path=pg_catalog AS $$
DECLARE v_result JSONB;
BEGIN
    -- All the current versions and material are read from one statement
    -- snapshot. A future verified commit must repeat the check under locks.
    WITH c AS (
        SELECT * FROM kb.knowledge_candidate_revisions_v1
        WHERE context_key=v_context AND claim_key=v_claim ORDER BY revision DESC LIMIT 1
    )
    SELECT jsonb_build_object(
        'candidate',c.candidate_doc,
        'candidate_receipt_valid',CASE WHEN c.revision IS NULL THEN true ELSE EXISTS(
            SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE r.context_key=v_context AND r.claim_key=v_claim AND r.revision=c.revision
              AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)) END,
        'basis',pipeline.resolve_knowledge_candidate_basis_v1(v_context,v_tenant,c.candidate_doc),
        'current_schema_revision',(SELECT max(s.revision) FROM kb.knowledge_schema_revisions_v1 s
            WHERE s.context_key=v_context AND s.schema_key=c.schema_key),
        'current_dictionary_revision',(SELECT max(s.revision) FROM kb.knowledge_entity_dictionary_revisions_v1 s
            WHERE s.context_key=v_context AND s.schema_key=c.schema_key),
        'decision',CASE WHEN d.decision_revision IS NULL THEN NULL ELSE jsonb_build_object(
            'decision',d.decision_doc,
            'recorded_by',CASE WHEN b.tenant_id=v_tenant
                               AND pipeline.site_architect_policy_context_matches_v1(b.context_key,d.context_key,v_tenant)
                               AND b.policy_principal_id=d.recorded_by THEN d.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,'dispatch_key',d.dispatch_key) END,
        'additional_materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,d.decision_doc),
        'policy',CASE WHEN p.revision IS NULL THEN NULL ELSE jsonb_build_object(
            'policy',p.policy_doc,'recorded_by',p.recorded_by,
            'recorded_at_utc_seconds',floor(extract(epoch FROM p.recorded_at))::bigint) END,
        'evaluated_at_utc_seconds',floor(extract(epoch FROM transaction_timestamp()))::bigint)
        INTO v_result
        FROM (SELECT 1) anchor
        LEFT JOIN c ON true
        LEFT JOIN LATERAL (
            SELECT * FROM kb.candidate_expert_decisions_v1 d
            WHERE d.context_key=v_context AND d.claim_key=v_claim AND d.candidate_revision=c.revision
            ORDER BY d.decision_revision DESC LIMIT 1
        ) d ON true
        LEFT JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=d.run_id
        LEFT JOIN LATERAL (
            SELECT * FROM kb.source_policy_revisions_v1 p
            WHERE p.context_key=v_context
              AND p.source_kind=CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                                  THEN 'authored' ELSE 'captured' END
              AND p.source_key_hash=public.digest(CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                  THEN substring(c.candidate_doc#>>'{claim,evidence,source,source_key}' FROM 10)
                  ELSE c.candidate_doc#>>'{claim,evidence,source,source_key}' END,'sha256')
              AND p.source_key=CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                  THEN substring(c.candidate_doc#>>'{claim,evidence,source,source_key}' FROM 10)
                  ELSE c.candidate_doc#>>'{claim,evidence,source,source_key}' END
            ORDER BY p.revision DESC LIMIT 1
        ) p ON true;
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.write_verified_knowledge_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,p_write BOOLEAN)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_claim TEXT;v_kind TEXT;v_expected BIGINT;v_revision BIGINT;
    v_candidate BIGINT;v_decision BIGINT;v_policy BIGINT;v_source_kind TEXT;v_source_key TEXT;
    v_schema TEXT;v_basis JSONB;v_admission JSONB;v_competitors JSONB:='[]'::jsonb;
    v_current_candidate JSONB;v_previous_candidate JSONB;v_sha TEXT;v_principal TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_previous kb.verified_knowledge_revisions_v1%ROWTYPE;
    v_row kb.verified_knowledge_revisions_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$' OR p_write IS NULL
    THEN RAISE EXCEPTION 'Verified knowledge input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_claim:=v_req->>'claim_key';v_kind:=v_req#>>'{change,kind}';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_kind,'') NOT IN ('confirm','revoke')
       OR jsonb_typeof(v_req->'reason') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'reason') NOT BETWEEN 1 AND 4096
       OR btrim(v_req->>'reason')<>v_req->>'reason'
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['expected_revision','revision']) AS keys(key)
           WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
              OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Verified knowledge scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_req->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Verified knowledge revision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_req->>'revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Verified knowledge revision invalid' USING ERRCODE='AV005'; END IF;
    IF v_kind='confirm' THEN
        IF EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','decision_revision','source_policy_revision']) AS keys(key)
            WHERE jsonb_typeof(v_req->'change'->key) IS DISTINCT FROM 'number'
               OR coalesce(v_req->'change'->>key,'') !~ '^[0-9]+$')
        THEN RAISE EXCEPTION 'Verified knowledge basis denied' USING ERRCODE='AV001'; END IF;
        IF EXISTS(SELECT 1 FROM unnest(ARRAY['candidate_revision','decision_revision','source_policy_revision']) AS keys(key)
            WHERE (v_req->'change'->>key)::numeric NOT BETWEEN 1 AND 9223372036854775807)
        THEN RAISE EXCEPTION 'Verified knowledge basis revision denied' USING ERRCODE='AV001'; END IF;
        v_candidate:=(v_req#>>'{change,candidate_revision}')::bigint;
        v_decision:=(v_req#>>'{change,decision_revision}')::bigint;
        v_policy:=(v_req#>>'{change,source_policy_revision}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.verified.commit',
        'postgres_store','postgres.knowledge.verified.commit','knowledge.verified_commit');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND pipeline.site_architect_policy_context_matches_v1(context_key,v_context,v_tenant);
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Knowledge principal missing' USING ERRCODE='AV001'; END IF;
    -- Serialize only verified writes in this topic. Existing schema, entity,
    -- candidate and policy locks fence concurrent changes to the chosen basis.
    PERFORM pg_advisory_xact_lock(hashtextextended('verified-knowledge|'||v_context,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_row FROM kb.verified_knowledge_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.dispatch_key IS DISTINCT FROM p_dispatch OR v_row.input_sha256 IS DISTINCT FROM v_sha
           OR v_row.commit_doc IS DISTINCT FROM v_req OR v_row.recorded_by IS DISTINCT FROM v_principal
        THEN RAISE EXCEPTION 'Verified knowledge receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT * INTO v_previous FROM kb.verified_knowledge_revisions_v1
            WHERE context_key=v_context AND claim_key=v_claim ORDER BY revision DESC LIMIT 1;
        IF coalesce(v_previous.revision,0)<>v_expected
        THEN RAISE EXCEPTION 'Verified knowledge revision conflict' USING ERRCODE='AV005'; END IF;
        IF v_kind='revoke' THEN
            IF v_previous.candidate_revision IS NULL
            THEN RAISE EXCEPTION 'No confirmed knowledge to revoke' USING ERRCODE='AV005'; END IF;
        ELSE
            SELECT schema_key INTO v_schema FROM kb.knowledge_candidate_revisions_v1
                WHERE context_key=v_context AND claim_key=v_claim ORDER BY revision DESC LIMIT 1;
            IF v_schema IS NOT NULL THEN
                PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-schema|'||v_context||'|'||v_schema,0));
                PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-entities|'||v_context||'|'||v_schema,0));
            END IF;
            PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-candidate|'||v_context||'|'||v_claim,0));
            SELECT candidate_doc INTO v_current_candidate FROM kb.knowledge_candidate_revisions_v1
                WHERE context_key=v_context AND claim_key=v_claim ORDER BY revision DESC LIMIT 1;
            IF v_current_candidate#>>'{claim,schema_key}' IS DISTINCT FROM v_schema
            THEN RAISE EXCEPTION 'Candidate schema changed' USING ERRCODE='AV005'; END IF;
            v_source_key:=v_current_candidate#>>'{claim,evidence,source,source_key}';
            IF v_source_key LIKE 'authored:%' THEN
                v_source_kind:='authored';v_source_key:=substring(v_source_key FROM 10);
            ELSE v_source_kind:='captured'; END IF;
            IF v_source_key IS NOT NULL THEN
                PERFORM pg_advisory_xact_lock(hashtextextended('source-policy|'||v_context||'|'||v_source_kind||'|'||
                    encode(public.digest(v_source_key,'sha256'),'hex'),0));
            END IF;
            v_admission:=pipeline.resolve_knowledge_admissibility_v1(v_context,v_tenant,v_claim);
            IF v_previous.candidate_revision IS NOT NULL AND v_current_candidate IS NOT NULL THEN
                SELECT candidate_doc INTO v_previous_candidate FROM kb.knowledge_candidate_revisions_v1
                    WHERE context_key=v_context AND claim_key=v_claim AND revision=v_previous.candidate_revision;
                IF v_previous_candidate#>'{claim,subject}' IS DISTINCT FROM v_current_candidate#>'{claim,subject}'
                   OR v_previous_candidate#>'{claim,predicate_key}' IS DISTINCT FROM v_current_candidate#>'{claim,predicate_key}'
                THEN RAISE EXCEPTION 'Replacement changes knowledge identity' USING ERRCODE='AV005'; END IF;
            END IF;
            -- Only latest non-revoked facts, with the same semantic identity.
            -- More than 64 competitors holds the write; never truncate to PASS.
            SELECT coalesce(jsonb_agg(q.candidate_doc ORDER BY q.claim_key COLLATE "C"),'[]'::jsonb)
                INTO v_competitors FROM (
                    SELECT c.claim_key,c.candidate_doc FROM kb.verified_knowledge_revisions_v1 k
                    JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=k.context_key
                        AND c.claim_key=k.claim_key AND c.revision=k.candidate_revision
                    WHERE k.context_key=v_context AND k.claim_key<>v_claim
                      AND c.candidate_doc#>'{claim,subject}'=v_current_candidate#>'{claim,subject}'
                      AND c.candidate_doc#>'{claim,predicate_key}'=v_current_candidate#>'{claim,predicate_key}'
                      AND NOT EXISTS(SELECT 1 FROM kb.verified_knowledge_revisions_v1 newer
                          WHERE newer.context_key=k.context_key AND newer.claim_key=k.claim_key AND newer.revision>k.revision)
                    ORDER BY c.claim_key COLLATE "C" LIMIT 65
                ) q;
            IF p_write THEN
                -- SQL fences the exact current refs; the typed owner evaluates
                -- quote/structure, freshness and competing claims in this transaction.
                IF v_admission#>'{candidate,revision}' IS DISTINCT FROM to_jsonb(v_candidate)
                   OR v_admission#>'{decision,decision,decision_revision}' IS DISTINCT FROM to_jsonb(v_decision)
                   OR v_admission#>>'{decision,decision,conclusion}' IS DISTINCT FROM 'confirm'
                   OR v_admission#>'{policy,policy,revision}' IS DISTINCT FROM to_jsonb(v_policy)
                   OR v_admission#>>'{policy,policy,status}' IS DISTINCT FROM 'enabled'
                   OR coalesce((v_admission#>>'{policy,policy,authority,trust_level}')::int,0)<=0
                   OR coalesce((v_admission#>>'{basis,observed_at_utc_seconds}')::bigint,0)<=0
                   OR (v_admission#>>'{basis,observed_at_utc_seconds}')::bigint >
                       (v_admission->>'evaluated_at_utc_seconds')::bigint
                   OR (v_admission->>'evaluated_at_utc_seconds')::bigint -
                       (v_admission#>>'{basis,observed_at_utc_seconds}')::bigint >=
                       (v_admission#>>'{policy,policy,freshness_ttl_days}')::bigint*86400
                   OR v_admission->'candidate_receipt_valid' IS DISTINCT FROM 'true'::jsonb
                   OR v_admission#>'{candidate,claim,schema_revision}' IS DISTINCT FROM v_admission->'current_schema_revision'
                   OR v_admission#>'{candidate,dictionary_revision}' IS DISTINCT FROM v_admission->'current_dictionary_revision'
                   OR jsonb_array_length(v_competitors)>64
                THEN RAISE EXCEPTION 'Verified knowledge basis changed' USING ERRCODE='AV005'; END IF;
                v_basis:=jsonb_build_object('schema_key',v_schema,
                    'schema_revision',v_admission->'current_schema_revision',
                    'dictionary_revision',v_admission->'current_dictionary_revision',
                    'source',jsonb_build_object('kind',v_source_kind,'key',v_source_key),
                    'source_policy_revision',v_policy);
            END IF;
        END IF;
        IF p_write THEN
            INSERT INTO kb.verified_knowledge_revisions_v1
                (context_key,claim_key,revision,commit_doc,basis_doc,candidate_revision,decision_revision,
                 source_kind,source_key,source_policy_revision,recorded_by,run_id,instance,dispatch_key,input_sha256)
                VALUES(v_context,v_claim,v_revision,v_req,v_basis,v_candidate,v_decision,
                    v_source_kind,v_source_key,v_policy,v_principal,p_run,p_instance,p_dispatch,v_sha)
                RETURNING * INTO v_row;
        END IF;
    END IF;
    RETURN jsonb_build_object('receipt',CASE WHEN v_row.run_id IS NULL THEN NULL ELSE
        jsonb_build_object('commit',v_row.commit_doc,'basis',v_row.basis_doc,
            'recorded_by',v_row.recorded_by,'recorded_at_utc_seconds',floor(extract(epoch FROM v_row.recorded_at))::bigint,
            'dispatch_key',v_row.dispatch_key) END,
        'admission',v_admission,'competitors',v_competitors);
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.resolve_verified_knowledge_read_v1(
    v_context TEXT,v_tenant TEXT,v_claim TEXT,v_kind TEXT,v_value BIGINT)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE v_result JSONB;
BEGIN
    WITH selected AS (
        SELECT * FROM kb.verified_knowledge_revisions_v1 k
        WHERE k.context_key=v_context AND k.claim_key=v_claim
          AND (v_kind='current' OR (v_kind='exact' AND k.revision=v_value)
              OR (v_kind='as_of' AND floor(extract(epoch FROM k.recorded_at))<=v_value))
        ORDER BY k.revision DESC LIMIT 1
    )
    SELECT jsonb_build_object(
        'receipt',jsonb_build_object('commit',k.commit_doc,'basis',k.basis_doc,
            'recorded_by',CASE WHEN kb_run.tenant_id=v_tenant
                               AND pipeline.site_architect_policy_context_matches_v1(kb_run.context_key,k.context_key,v_tenant)
                               AND kb_run.policy_principal_id=k.recorded_by THEN k.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM k.recorded_at))::bigint,
            'dispatch_key',k.dispatch_key),
        'latest_revision',(SELECT max(n.revision) FROM kb.verified_knowledge_revisions_v1 n
            WHERE n.context_key=v_context AND n.claim_key=v_claim),
        'superseded_by_revision',(SELECT min(n.revision) FROM kb.verified_knowledge_revisions_v1 n
            WHERE n.context_key=v_context AND n.claim_key=v_claim AND n.revision>k.revision),
        'candidate',c.candidate_doc,
        'candidate_receipt_valid',CASE WHEN k.candidate_revision IS NULL THEN true ELSE EXISTS(
            SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE r.context_key=v_context AND r.claim_key=v_claim AND r.revision=k.candidate_revision
              AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)) END,
        'basis',pipeline.resolve_knowledge_candidate_basis_v1(v_context,v_tenant,c.candidate_doc),
        'decision',CASE WHEN d.decision_revision IS NULL THEN NULL ELSE jsonb_build_object(
            'decision',d.decision_doc,
            'recorded_by',CASE WHEN db_run.tenant_id=v_tenant
                               AND pipeline.site_architect_policy_context_matches_v1(db_run.context_key,d.context_key,v_tenant)
                               AND db_run.policy_principal_id=d.recorded_by THEN d.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,
            'dispatch_key',d.dispatch_key) END,
        'additional_materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,d.decision_doc),
        'policy',CASE WHEN p.revision IS NULL THEN NULL ELSE jsonb_build_object(
            'policy',p.policy_doc,'recorded_by',CASE WHEN EXISTS(
                SELECT 1 FROM pipeline.source_policy_receipts_v1 r
                JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
                WHERE r.context_key=p.context_key AND r.source_kind=p.source_kind
                  AND r.source_key=p.source_key AND r.revision=p.revision
                  AND b.tenant_id=v_tenant
                  AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)
                  AND b.policy_principal_id=p.recorded_by) THEN p.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM p.recorded_at))::bigint) END,
        'current_admission',CASE WHEN v_kind='current' AND k.candidate_revision IS NOT NULL
            THEN pipeline.resolve_knowledge_admissibility_v1(v_context,v_tenant,v_claim) END,
        'evaluated_date_utc',jsonb_build_object(
            'year',extract(year FROM transaction_timestamp() AT TIME ZONE 'UTC')::int,
            'month',extract(month FROM transaction_timestamp() AT TIME ZONE 'UTC')::int,
            'day',extract(day FROM transaction_timestamp() AT TIME ZONE 'UTC')::int))
        INTO v_result
        FROM selected k
        JOIN pipeline.operation_dag_business_runs_v1 kb_run ON kb_run.run_id=k.run_id
        LEFT JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=k.context_key
            AND c.claim_key=k.claim_key AND c.revision=k.candidate_revision
        LEFT JOIN kb.candidate_expert_decisions_v1 d ON d.context_key=k.context_key
            AND d.claim_key=k.claim_key AND d.candidate_revision=k.candidate_revision
            AND d.decision_revision=k.decision_revision
        LEFT JOIN pipeline.operation_dag_business_runs_v1 db_run ON db_run.run_id=d.run_id
        LEFT JOIN kb.source_policy_revisions_v1 p ON p.context_key=k.context_key
            AND p.source_kind=k.source_kind AND p.source_key_hash=k.source_key_hash
            AND p.source_key=k.source_key AND p.revision=k.source_policy_revision;
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.research_question_record_v1(r kb.research_question_revisions_v1,v_tenant TEXT)
RETURNS JSONB LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('commit',r.commit_doc,
        'recorded_by',CASE WHEN EXISTS(
            SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
            WHERE b.run_id=r.run_id AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)
              AND b.policy_principal_id=r.recorded_by) THEN r.recorded_by END,
        'recorded_at_utc_seconds',floor(extract(epoch FROM r.recorded_at))::bigint,
        'dispatch_key',r.dispatch_key)
$$;

CREATE OR REPLACE FUNCTION pipeline.commit_research_question_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_state TEXT;v_expected BIGINT;v_revision BIGINT;
    v_sha TEXT;v_principal TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_row kb.research_question_revisions_v1%ROWTYPE;
    v_previous kb.research_question_revisions_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Research question input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'question_key';v_state:=v_req->>'state';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_state,'') NOT IN ('open','resolved')
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['question','reason']) AS keys(key)
            WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'string'
               OR octet_length(v_req->>key) NOT BETWEEN 1 AND 4096
               OR btrim(v_req->>key)<>v_req->>key OR v_req->>key ~ '[[:cntrl:]]')
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['expected_revision','revision']) AS keys(key)
            WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
               OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Research question scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_req->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Research question revision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_req->>'revision')::bigint;
    IF v_revision<>v_expected+1 OR (v_revision=1 AND v_state<>'open')
    THEN RAISE EXCEPTION 'Research question revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.research_question.commit',
        'postgres_store','postgres.knowledge.research_question.commit','knowledge.research_question_commit');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND pipeline.site_architect_policy_context_matches_v1(context_key,v_context,v_tenant);
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Research question principal missing' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('research-question|'||v_context,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_row FROM kb.research_question_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.dispatch_key IS DISTINCT FROM p_dispatch OR v_row.input_sha256 IS DISTINCT FROM v_sha
           OR v_row.commit_doc IS DISTINCT FROM v_req OR v_row.recorded_by IS DISTINCT FROM v_principal
        THEN RAISE EXCEPTION 'Research question receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT * INTO v_previous FROM kb.research_question_revisions_v1
            WHERE context_key=v_context AND question_key=v_key ORDER BY revision DESC LIMIT 1;
        IF coalesce(v_previous.revision,0)<>v_expected
           OR (v_previous.revision IS NOT NULL AND v_previous.commit_doc->>'question' IS DISTINCT FROM v_req->>'question')
        THEN RAISE EXCEPTION 'Research question revision or identity changed' USING ERRCODE='AV005'; END IF;
        IF v_state='open' THEN
            SELECT q.* INTO v_row FROM kb.research_question_revisions_v1 q
                WHERE q.context_key=v_context AND q.question_key<>v_key
                  AND q.commit_doc->>'state'='open' AND q.commit_doc->>'question'=v_req->>'question'
                  AND NOT EXISTS(SELECT 1 FROM kb.research_question_revisions_v1 newer
                      WHERE newer.context_key=q.context_key AND newer.question_key=q.question_key
                        AND newer.revision>q.revision)
                ORDER BY q.question_key COLLATE "C" LIMIT 1;
            IF FOUND THEN
                RETURN jsonb_build_object('kind','duplicate','existing',pipeline.research_question_record_v1(v_row,v_tenant));
            END IF;
        END IF;
        INSERT INTO kb.research_question_revisions_v1
            (context_key,question_key,revision,commit_doc,recorded_by,run_id,instance,dispatch_key,input_sha256)
            VALUES(v_context,v_key,v_revision,v_req,v_principal,p_run,p_instance,p_dispatch,v_sha)
            RETURNING * INTO v_row;
    END IF;
    RETURN jsonb_build_object('kind','recorded','record',pipeline.research_question_record_v1(v_row,v_tenant));
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.source_fragment_record_v1(r kb.source_fragment_decision_revisions_v1,v_tenant TEXT)
RETURNS JSONB LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('decision',r.decision_doc,
        'recorded_by',CASE WHEN EXISTS(
            SELECT 1 FROM pipeline.operation_dag_business_runs_v1 b
            WHERE b.run_id=r.run_id AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)
              AND b.policy_principal_id=r.recorded_by) THEN r.recorded_by END,
        'recorded_at_utc_seconds',floor(extract(epoch FROM r.recorded_at))::bigint,
        'dispatch_key',r.dispatch_key)
$$;

CREATE OR REPLACE FUNCTION pipeline.record_source_fragment_decision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_expected BIGINT;v_revision BIGINT;
    v_sha TEXT;v_principal TEXT;v_material JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_row kb.source_fragment_decision_revisions_v1%ROWTYPE;
    v_previous kb.source_fragment_decision_revisions_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 131072
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Fragment decision input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'decision_key';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_req->>'conclusion','') NOT IN ('confirm','reject','clarify','needs_research')
       OR jsonb_typeof(v_req->'reason') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'reason') NOT BETWEEN 1 AND 4096
       OR btrim(v_req->>'reason')<>v_req->>'reason'
       OR jsonb_typeof(v_req->'evidence') IS DISTINCT FROM 'object'
       OR jsonb_typeof(v_req#>'{evidence,source}') IS DISTINCT FROM 'object'
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['source_key','snapshot_ref','section_id']) AS keys(key)
            WHERE jsonb_typeof((v_req#>'{evidence,source}')->key) IS DISTINCT FROM 'string'
               OR octet_length((v_req#>'{evidence,source}')->>key) NOT BETWEEN 1 AND
                   CASE WHEN key='source_key' THEN 4096 ELSE 512 END)
       OR EXISTS(SELECT 1 FROM unnest(ARRAY['expected_revision','revision']) AS keys(key)
            WHERE jsonb_typeof(v_req->key) IS DISTINCT FROM 'number'
               OR coalesce(v_req->>key,'') !~ '^[0-9]+$')
    THEN RAISE EXCEPTION 'Fragment decision scope denied' USING ERRCODE='AV001'; END IF;
    IF (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_req->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Fragment decision revision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_req->>'revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Fragment decision revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.source_fragment_decision.record',
        'postgres_store','postgres.knowledge.source_fragment_decision.record','knowledge.source_fragment_decision');
    SELECT policy_principal_id INTO v_principal FROM pipeline.operation_dag_business_runs_v1
        WHERE run_id=p_run AND tenant_id=v_tenant
          AND pipeline.site_architect_policy_context_matches_v1(context_key,v_context,v_tenant);
    IF v_principal IS NULL THEN RAISE EXCEPTION 'Fragment decision principal missing' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('source-fragment-decision|'||v_context||'|'||v_key,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_row FROM kb.source_fragment_decision_revisions_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_row.dispatch_key IS DISTINCT FROM p_dispatch OR v_row.input_sha256 IS DISTINCT FROM v_sha
           OR v_row.decision_doc IS DISTINCT FROM v_req OR v_row.recorded_by IS DISTINCT FROM v_principal
        THEN RAISE EXCEPTION 'Fragment decision receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT * INTO v_previous FROM kb.source_fragment_decision_revisions_v1
            WHERE context_key=v_context AND decision_key=v_key ORDER BY revision DESC LIMIT 1;
        IF coalesce(v_previous.revision,0)<>v_expected
           OR (v_previous.revision IS NOT NULL AND v_previous.decision_doc->'evidence' IS DISTINCT FROM v_req->'evidence')
        THEN RAISE EXCEPTION 'Fragment decision revision or identity changed' USING ERRCODE='AV005'; END IF;
        -- The typed owner validates the actual immutable section and exact
        -- BLAKE3/UTF-8 quote before committing this transaction.
        INSERT INTO kb.source_fragment_decision_revisions_v1
            (context_key,decision_key,revision,decision_doc,recorded_by,run_id,instance,dispatch_key,input_sha256)
            VALUES(v_context,v_key,v_revision,v_req,v_principal,p_run,p_instance,p_dispatch,v_sha)
            RETURNING * INTO v_row;
    END IF;
    v_material:=pipeline.resolve_knowledge_source_section_v1(v_context,v_tenant,v_req->'scope',v_req#>'{evidence,source}');
    RETURN jsonb_build_object('record',pipeline.source_fragment_record_v1(v_row,v_tenant),'material',v_material);
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.read_source_matrix_revision_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS TABLE(analysis_revision TEXT,input_bytes BYTEA,report_bytes BYTEA,computation_run_id UUID,dispatch_key TEXT)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_selection JSONB;v_revisions TEXT[];v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF v_tenant IS NULL OR coalesce(octet_length(p_input),0) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Source matrix revision read denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_selection:=v_req->'selection';
    IF v_selection->>'kind'='exact' THEN
        v_revisions:=ARRAY[v_selection->>'analysis_revision'];
    ELSIF v_selection->>'kind'='compare' THEN
        v_revisions:=ARRAY[v_selection->>'previous_revision',v_selection->>'analysis_revision'];
    ELSIF v_selection->>'kind'='assemble' THEN
        IF jsonb_typeof(v_selection->'revisions') IS DISTINCT FROM 'array'
           OR jsonb_array_length(v_selection->'revisions')>496
           OR v_selection#>'{corpus,references,0,scope}' IS DISTINCT FROM v_req->'scope'
           OR EXISTS(SELECT 1 FROM jsonb_array_elements(v_selection->'revisions') r
                WHERE jsonb_typeof(r.value) IS DISTINCT FROM 'string')
        THEN RAISE EXCEPTION 'Source matrix assembly selection denied' USING ERRCODE='AV001'; END IF;
        v_revisions:=ARRAY(SELECT jsonb_array_elements_text(v_selection->'revisions'));
    ELSE RAISE EXCEPTION 'Source matrix revision selection denied' USING ERRCODE='AV001'; END IF;
    IF v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR EXISTS(SELECT 1 FROM unnest(v_revisions) AS r(revision)
            WHERE r.revision IS NULL OR r.revision !~ '^[0-9a-f]{64}$')
       OR cardinality(v_revisions)<>(SELECT count(DISTINCT r.revision) FROM unnest(v_revisions) AS r(revision))
       OR has_any_column_privilege(session_user,'pipeline.source_matrix_receipts_v1','SELECT')
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Source matrix revision scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,
        'knowledge.semantic_analysis.read','postgres_store',
        'postgres.knowledge.semantic_analysis.read','knowledge.source_matrix_read');
    IF EXISTS(
        SELECT 1 FROM pipeline.source_matrix_receipts_v1 r
        WHERE r.tenant_id=v_tenant AND r.context_key=v_context
          AND r.analysis_revision=ANY(v_revisions)
          AND r.report_sha256 IS DISTINCT FROM encode(public.digest(r.report_bytes,'sha256'),'hex')
    ) THEN RAISE EXCEPTION 'Source matrix saved report corrupt' USING ERRCODE='AV003'; END IF;
    -- Bound the total bytes delivered to one exact assembly, not corpus size.
    IF (SELECT coalesce(sum(octet_length(r.input_bytes)::bigint+octet_length(r.report_bytes)::bigint),0)
        FROM (SELECT DISTINCT ON (receipt.analysis_revision) receipt.input_bytes,receipt.report_bytes
            FROM pipeline.source_matrix_receipts_v1 receipt
            WHERE receipt.tenant_id=v_tenant AND receipt.context_key=v_context
              AND receipt.analysis_revision=ANY(v_revisions)
            ORDER BY receipt.analysis_revision,receipt.recorded_at,receipt.run_id,receipt.instance) r)>67108864
    THEN RAISE EXCEPTION 'Source matrix assembly byte budget exceeded' USING ERRCODE='AV004'; END IF;
    RETURN QUERY SELECT r.analysis_revision,r.input_bytes,r.report_bytes,r.run_id,r.dispatch_key
        FROM (SELECT DISTINCT ON (receipt.analysis_revision) receipt.*
            FROM pipeline.source_matrix_receipts_v1 receipt
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=receipt.run_id
            WHERE receipt.tenant_id=v_tenant AND receipt.context_key=v_context
              AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,receipt.context_key,v_tenant)
              AND receipt.analysis_revision=ANY(v_revisions)
            ORDER BY receipt.analysis_revision,receipt.recorded_at,receipt.run_id,receipt.instance
        ) r ORDER BY r.analysis_revision;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.editorial_topic_support_rows_v1(p_tenant TEXT,p_context TEXT)
RETURNS JSONB LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_support JSONB;
BEGIN
    IF coalesce(p_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
            WHERE o.context_key=p_context AND o.tenant_id=p_tenant)
    THEN RAISE EXCEPTION 'Editorial topic scope denied' USING ERRCODE='AV001'; END IF;
    WITH current_records AS MATERIALIZED (
        SELECT k.claim_key,k.revision,k.dispatch_key,k.source_key,k.candidate_revision,
            k.decision_revision,k.source_policy_revision,
            pipeline.resolve_verified_knowledge_read_v1(
                p_context,p_tenant,k.claim_key,'current',NULL::bigint) AS state
        FROM kb.verified_knowledge_revisions_v1 k
        JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=k.run_id
        WHERE k.context_key=p_context AND b.tenant_id=p_tenant
          AND pipeline.site_architect_policy_context_matches_v1(b.context_key,k.context_key,p_tenant)
          AND b.policy_principal_id=k.recorded_by
          AND k.candidate_revision IS NOT NULL AND k.source_kind='captured'
          AND k.source_key LIKE 'https://%' AND octet_length(k.source_key)<=2048
          AND NOT EXISTS(SELECT 1 FROM kb.verified_knowledge_revisions_v1 newer
              WHERE newer.context_key=k.context_key AND newer.claim_key=k.claim_key
                AND newer.revision>k.revision)
    ), candidates AS (
        SELECT q.*,q.state#>'{candidate,claim}' AS claim,
            q.state->'current_admission' AS admission
        FROM current_records q
    ), eligible AS (
        SELECT c.dispatch_key,c.claim->>'predicate_key' AS role_type,
            c.claim#>>'{evidence,quote}' AS fragment_text,c.source_key,
            encode(public.digest(jsonb_build_object(
                'receipt',c.state->'receipt','candidate',c.state->'candidate',
                'decision',c.state->'decision','policy',c.state->'policy',
                'source',c.claim#>'{evidence,source}',
                'observed_at_utc_seconds',c.state#>'{basis,observed_at_utc_seconds}'
            )::text,'sha256'),'hex') AS provenance_hash
        FROM candidates c
        WHERE c.state#>>'{receipt,dispatch_key}'=c.dispatch_key
          AND c.state#>'{receipt,commit,revision}'=to_jsonb(c.revision)
          AND c.state->'latest_revision'=to_jsonb(c.revision)
          AND c.state#>>'{receipt,recorded_by}' IS NOT NULL
          AND c.state->'candidate_receipt_valid'='true'::jsonb
          AND c.admission->'candidate_receipt_valid'='true'::jsonb
          AND c.state->'candidate'=c.admission->'candidate'
          AND c.state->'decision'=c.admission->'decision'
          AND c.state->'policy'=c.admission->'policy'
          AND c.state->'basis'=c.admission->'basis'
          AND c.state#>'{candidate,revision}'=to_jsonb(c.candidate_revision)
          AND c.state#>'{decision,decision,decision_revision}'=to_jsonb(c.decision_revision)
          AND c.state#>>'{decision,decision,conclusion}'='confirm'
          AND c.state#>>'{decision,recorded_by}' IS NOT NULL
          AND c.state#>'{policy,policy,revision}'=to_jsonb(c.source_policy_revision)
          AND c.state#>>'{policy,recorded_by}' IS NOT NULL
          AND c.state#>>'{policy,policy,status}'='enabled'
          AND (c.state#>>'{policy,policy,authority,trust_level}')::int>0
          AND c.claim->'schema_revision'=c.admission->'current_schema_revision'
          AND c.state#>'{candidate,dictionary_revision}'=c.admission->'current_dictionary_revision'
          AND c.state#>>'{basis,captured_hash}'=c.claim#>>'{evidence,section_content_hash}'
          AND c.state#>'{basis,captured,source}'=c.claim#>'{evidence,source}'
          AND c.claim#>>'{evidence,source,source_key}'=c.source_key
          AND c.claim#>>'{scope,tenant_id}'=p_tenant
          AND 'topic|'||(c.claim#>>'{scope,site_key}')||'|'||(c.claim#>>'{scope,topic_key}')=p_context
          AND c.claim#>>'{applicability,kind}'='global'
          AND CASE c.claim#>>'{validity,kind}'
              WHEN 'timeless' THEN true
              WHEN 'interval' THEN
                  (transaction_timestamp() AT TIME ZONE 'UTC')::date >= make_date(
                      (c.claim#>>'{validity,interval,start,year}')::int,
                      (c.claim#>>'{validity,interval,start,month}')::int,
                      (c.claim#>>'{validity,interval,start,day}')::int)
                  AND (transaction_timestamp() AT TIME ZONE 'UTC')::date < make_date(
                      (c.claim#>>'{validity,interval,end_exclusive,year}')::int,
                      (c.claim#>>'{validity,interval,end_exclusive,month}')::int,
                      (c.claim#>>'{validity,interval,end_exclusive,day}')::int)
              ELSE false END
          AND (c.state#>>'{basis,observed_at_utc_seconds}')::bigint>0
          AND (c.state#>>'{basis,observed_at_utc_seconds}')::bigint <=
              (c.admission->>'evaluated_at_utc_seconds')::bigint
          AND (c.admission->>'evaluated_at_utc_seconds')::bigint -
              (c.state#>>'{basis,observed_at_utc_seconds}')::bigint <
              (c.state#>>'{policy,policy,freshness_ttl_days}')::bigint*86400
          AND octet_length(c.claim#>>'{evidence,quote}') BETWEEN 1 AND 65536
          AND btrim(c.claim#>>'{evidence,quote}')<>''
          AND substring(convert_to(c.state#>>'{basis,captured,text}','UTF8')
              FROM (c.claim#>>'{evidence,byte_start}')::int+1
              FOR greatest(0,(c.claim#>>'{evidence,byte_end}')::int-
                  (c.claim#>>'{evidence,byte_start}')::int)) =
              convert_to(c.claim#>>'{evidence,quote}','UTF8')
        ORDER BY c.dispatch_key COLLATE "C" LIMIT 257
    )
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'support',jsonb_build_object('support_ref','verified-knowledge-v1:'||dispatch_key,
            'fragment_text',fragment_text,'role_type',role_type,'freshness_class','fresh','source_url',source_key),
        'provenance_hash',provenance_hash) ORDER BY dispatch_key COLLATE "C"),'[]'::jsonb)
        INTO v_support FROM eligible;
    IF jsonb_array_length(v_support)>256 THEN
        RAISE EXCEPTION 'Editorial topic evidence set exceeds typed bound' USING ERRCODE='AV001';
    END IF;
    RETURN v_support;
END;
$$;

COMMIT;
