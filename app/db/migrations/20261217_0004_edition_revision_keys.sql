-- Keep public revision numbers unchanged. Future compare-and-set and
-- exact references include the normalized edition. {} is the internal key
-- for legacy/unlabelled rows; explicit empty editions remain invalid inputs.
BEGIN;
SET LOCAL lock_timeout='5s';

-- No writer may observe a partially re-keyed history. The data migration
-- changes only new discriminator columns. Preserve every immutable document,
-- receipt, original revision (including gaps), run ID and dispatch hash.
LOCK TABLE kb.knowledge_schema_revisions_v1, pipeline.knowledge_schema_commit_receipts_v1,
    kb.knowledge_entity_dictionary_revisions_v1, pipeline.knowledge_entity_dictionary_receipts_v1,
    kb.source_policy_revisions_v1, pipeline.source_policy_receipts_v1,
    kb.knowledge_candidate_revisions_v1, kb.verified_knowledge_revisions_v1 IN ACCESS EXCLUSIVE MODE;

ALTER TABLE pipeline.knowledge_schema_commit_receipts_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE pipeline.knowledge_schema_commit_receipts_v1 DISABLE TRIGGER knowledge_schema_receipt_immutable;
UPDATE pipeline.knowledge_schema_commit_receipts_v1 r SET edition_key=e.edition
FROM pipeline.knowledge_editions_v2 e
WHERE e.run_id=r.run_id AND e.instance=r.instance AND e.context_key=r.context_key AND e.edition IS NOT NULL;
ALTER TABLE pipeline.knowledge_schema_commit_receipts_v1 ENABLE TRIGGER knowledge_schema_receipt_immutable;

ALTER TABLE kb.knowledge_schema_revisions_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE kb.knowledge_schema_revisions_v1 DISABLE TRIGGER knowledge_schema_revision_guard;
UPDATE kb.knowledge_schema_revisions_v1 p SET edition_key=r.edition_key
FROM pipeline.knowledge_schema_commit_receipts_v1 r
WHERE p.context_key=r.context_key AND p.schema_key=r.schema_key
  AND p.revision=r.revision AND r.edition_key<>'{}';
ALTER TABLE kb.knowledge_schema_revisions_v1 ENABLE TRIGGER knowledge_schema_revision_guard;

ALTER TABLE pipeline.knowledge_entity_dictionary_receipts_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE pipeline.knowledge_entity_dictionary_receipts_v1 DISABLE TRIGGER entity_dictionary_receipt_guard;
UPDATE pipeline.knowledge_entity_dictionary_receipts_v1 r SET edition_key=e.edition
FROM pipeline.knowledge_editions_v2 e
WHERE e.run_id=r.run_id AND e.instance=r.instance AND e.context_key=r.context_key AND e.edition IS NOT NULL;
ALTER TABLE pipeline.knowledge_entity_dictionary_receipts_v1 ENABLE TRIGGER entity_dictionary_receipt_guard;

ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 DISABLE TRIGGER entity_dictionary_revision_guard;
UPDATE kb.knowledge_entity_dictionary_revisions_v1 p SET edition_key=r.edition_key
FROM pipeline.knowledge_entity_dictionary_receipts_v1 r
WHERE p.context_key=r.context_key AND p.schema_key=r.schema_key
  AND p.revision=r.revision AND r.edition_key<>'{}';
ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 ENABLE TRIGGER entity_dictionary_revision_guard;

ALTER TABLE pipeline.source_policy_receipts_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE pipeline.source_policy_receipts_v1 DISABLE TRIGGER source_policy_receipt_immutable;
UPDATE pipeline.source_policy_receipts_v1 r SET edition_key=e.edition
FROM pipeline.knowledge_editions_v2 e
WHERE e.run_id=r.run_id AND e.instance=r.instance AND e.context_key=r.context_key AND e.edition IS NOT NULL;
ALTER TABLE pipeline.source_policy_receipts_v1 ENABLE TRIGGER source_policy_receipt_immutable;

ALTER TABLE kb.source_policy_revisions_v1 ADD COLUMN edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE kb.source_policy_revisions_v1 DISABLE TRIGGER source_policy_immutable;
UPDATE kb.source_policy_revisions_v1 p SET edition_key=r.edition_key
FROM pipeline.source_policy_receipts_v1 r
WHERE p.context_key=r.context_key AND p.source_kind=r.source_kind AND p.source_key_hash=r.source_key_hash
  AND p.revision=r.revision AND r.edition_key<>'{}';
ALTER TABLE kb.source_policy_revisions_v1 ENABLE TRIGGER source_policy_immutable;

-- Older writers could have associated a dictionary or a candidate with
-- a dependency in another edition. Preserve its actual historical FK.
-- New writes always use the selected edition for both references.
ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 ADD COLUMN schema_edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 DISABLE TRIGGER entity_dictionary_revision_guard;
UPDATE kb.knowledge_entity_dictionary_revisions_v1 d SET schema_edition_key=s.edition_key
FROM kb.knowledge_schema_revisions_v1 s WHERE d.context_key=s.context_key
    AND d.schema_key=s.schema_key AND d.schema_revision=s.revision AND s.edition_key<>'{}';
ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 ENABLE TRIGGER entity_dictionary_revision_guard;
ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 ADD CONSTRAINT dictionary_same_edition
    CHECK (schema_edition_key=edition_key) NOT VALID;

ALTER TABLE kb.knowledge_candidate_revisions_v1
    ADD COLUMN schema_edition_key JSONB NOT NULL DEFAULT '{}',
    ADD COLUMN dictionary_edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE kb.knowledge_candidate_revisions_v1 DISABLE TRIGGER knowledge_candidate_immutable;
UPDATE kb.knowledge_candidate_revisions_v1 c
SET schema_edition_key=s.edition_key,dictionary_edition_key=d.edition_key
FROM kb.knowledge_schema_revisions_v1 s JOIN kb.knowledge_entity_dictionary_revisions_v1 d
    ON d.context_key=s.context_key AND d.schema_key=s.schema_key
WHERE c.context_key=s.context_key AND c.schema_key=s.schema_key AND c.schema_revision=s.revision
    AND c.dictionary_revision=d.revision AND (s.edition_key<>'{}' OR d.edition_key<>'{}');
ALTER TABLE kb.knowledge_candidate_revisions_v1 ENABLE TRIGGER knowledge_candidate_immutable;
ALTER TABLE kb.knowledge_candidate_revisions_v1 ADD CONSTRAINT candidate_same_edition
    CHECK (schema_edition_key=dictionary_edition_key) NOT VALID;

ALTER TABLE kb.verified_knowledge_revisions_v1 ADD COLUMN policy_edition_key JSONB NOT NULL DEFAULT '{}';
ALTER TABLE kb.verified_knowledge_revisions_v1 DISABLE TRIGGER verified_knowledge_immutable;
UPDATE kb.verified_knowledge_revisions_v1 v SET policy_edition_key=p.edition_key
FROM kb.source_policy_revisions_v1 p
WHERE v.context_key=p.context_key AND v.source_kind=p.source_kind AND v.source_key_hash=p.source_key_hash
    AND v.source_key=p.source_key AND v.source_policy_revision=p.revision AND p.edition_key<>'{}';
ALTER TABLE kb.verified_knowledge_revisions_v1 ENABLE TRIGGER verified_knowledge_immutable;

ALTER TABLE pipeline.knowledge_schema_commit_receipts_v1 DROP CONSTRAINT knowledge_schema_commit_recei_context_key_schema_key_revis_fkey;
ALTER TABLE pipeline.knowledge_entity_dictionary_receipts_v1 DROP CONSTRAINT knowledge_entity_dictionary_r_context_key_schema_key_revis_fkey;
ALTER TABLE pipeline.source_policy_receipts_v1 DROP CONSTRAINT source_policy_receipts_v1_context_key_source_kind_source_k_fkey;
ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 DROP CONSTRAINT knowledge_entity_dictionary_r_context_key_schema_key_schem_fkey;
ALTER TABLE kb.knowledge_candidate_revisions_v1 DROP CONSTRAINT knowledge_candidate_revisions_context_key_schema_key_schem_fkey;
ALTER TABLE kb.knowledge_candidate_revisions_v1 DROP CONSTRAINT knowledge_candidate_revisions_context_key_schema_key_dicti_fkey;
ALTER TABLE kb.verified_knowledge_revisions_v1 DROP CONSTRAINT verified_knowledge_revisions__context_key_source_kind_sour_fkey;

ALTER TABLE kb.knowledge_schema_revisions_v1 DROP CONSTRAINT knowledge_schema_revisions_v1_pkey,
    ADD PRIMARY KEY (context_key,schema_key,edition_key,revision);

ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 DROP CONSTRAINT knowledge_entity_dictionary_revisions_v1_pkey,
    ADD PRIMARY KEY (context_key,schema_key,edition_key,revision);

ALTER TABLE kb.source_policy_revisions_v1 DROP CONSTRAINT source_policy_revisions_v1_pkey,
    ADD PRIMARY KEY (context_key,source_kind,source_key_hash,edition_key,revision);

ALTER TABLE pipeline.knowledge_schema_commit_receipts_v1 ADD CONSTRAINT knowledge_schema_commit_recei_context_key_schema_key_revis_fkey
    FOREIGN KEY(context_key,schema_key,edition_key,revision)
    REFERENCES kb.knowledge_schema_revisions_v1(context_key,schema_key,edition_key,revision);

ALTER TABLE pipeline.knowledge_entity_dictionary_receipts_v1 ADD CONSTRAINT knowledge_entity_dictionary_r_context_key_schema_key_revis_fkey
    FOREIGN KEY(context_key,schema_key,edition_key,revision)
    REFERENCES kb.knowledge_entity_dictionary_revisions_v1(context_key,schema_key,edition_key,revision);

ALTER TABLE pipeline.source_policy_receipts_v1 ADD CONSTRAINT source_policy_receipts_v1_context_key_source_kind_source_k_fkey
    FOREIGN KEY(context_key,source_kind,source_key_hash,edition_key,revision)
    REFERENCES kb.source_policy_revisions_v1(context_key,source_kind,source_key_hash,edition_key,revision);

ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 ADD CONSTRAINT knowledge_entity_dictionary_r_context_key_schema_key_schem_fkey
    FOREIGN KEY(context_key,schema_key,schema_edition_key,schema_revision)
    REFERENCES kb.knowledge_schema_revisions_v1(context_key,schema_key,edition_key,revision);

ALTER TABLE kb.knowledge_candidate_revisions_v1 ADD CONSTRAINT knowledge_candidate_revisions_context_key_schema_key_schem_fkey
    FOREIGN KEY(context_key,schema_key,schema_edition_key,schema_revision)
    REFERENCES kb.knowledge_schema_revisions_v1(context_key,schema_key,edition_key,revision);

ALTER TABLE kb.knowledge_candidate_revisions_v1 ADD CONSTRAINT knowledge_candidate_revisions_context_key_schema_key_dicti_fkey
    FOREIGN KEY(context_key,schema_key,dictionary_edition_key,dictionary_revision)
    REFERENCES kb.knowledge_entity_dictionary_revisions_v1(context_key,schema_key,edition_key,revision);

ALTER TABLE kb.verified_knowledge_revisions_v1 ADD CONSTRAINT verified_knowledge_revisions__context_key_source_kind_sour_fkey
    FOREIGN KEY(context_key,source_kind,source_key_hash,policy_edition_key,source_policy_revision)
    REFERENCES kb.source_policy_revisions_v1(context_key,source_kind,source_key_hash,edition_key,revision);

-- Use the edition before the numeric revision for exact receipt joins.
DROP INDEX pipeline.knowledge_schema_receipt_lookup_v2;
DROP INDEX pipeline.knowledge_dictionary_receipt_lookup_v2;
DROP INDEX pipeline.knowledge_policy_receipt_lookup_v2;
CREATE UNIQUE INDEX knowledge_schema_receipt_lookup_v2 ON pipeline.knowledge_schema_commit_receipts_v1
    (context_key,schema_key,edition_key,revision) INCLUDE(run_id,instance);
CREATE UNIQUE INDEX knowledge_dictionary_receipt_lookup_v2 ON pipeline.knowledge_entity_dictionary_receipts_v1
    (context_key,schema_key,edition_key,revision) INCLUDE(run_id,instance);
CREATE UNIQUE INDEX knowledge_policy_receipt_lookup_v2 ON pipeline.source_policy_receipts_v1
    (context_key,source_kind,source_key_hash,edition_key,revision) INCLUDE(run_id,instance);

-- Bound the storage key to an admitted V2 envelope. Legacy inputs
-- cannot select an edition by adding a top-level metadata field.
CREATE OR REPLACE FUNCTION pipeline.knowledge_edition_v2(b BYTEA)
RETURNS JSONB LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN d ? 'request' THEN jsonb_strip_nulls(nullif(d->'edition','null'::jsonb)) END
    FROM (SELECT convert_from(b,'UTF8')::jsonb AS d) input
$$;

CREATE OR REPLACE FUNCTION pipeline.source_policy_at_edition_v2(
    ctx TEXT,kind TEXT,src TEXT,ed JSONB,exact_revision BIGINT DEFAULT NULL)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('policy',p.policy_doc,'recorded_by',p.recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM p.recorded_at))::bigint)
    FROM kb.source_policy_revisions_v1 p
    JOIN pipeline.source_policy_receipts_v1 r
      ON r.context_key=p.context_key AND r.source_kind=p.source_kind
      AND r.source_key_hash=p.source_key_hash AND r.source_key=p.source_key AND r.revision=p.revision AND r.edition_key=p.edition_key
    LEFT JOIN pipeline.knowledge_editions_v2 e
      ON e.run_id=r.run_id AND e.instance=r.instance AND e.context_key=r.context_key
    WHERE p.context_key=ctx AND p.source_kind=kind
      AND p.source_key_hash=public.digest(src,'sha256') AND p.source_key=src
      AND p.edition_key=coalesce(ed,'{}'::jsonb)
      AND e.edition IS NOT DISTINCT FROM ed
      AND (exact_revision IS NULL OR p.revision=exact_revision)
    ORDER BY p.revision DESC LIMIT 1
$$;

CREATE OR REPLACE FUNCTION pipeline.commit_source_policy_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_policy JSONB;v_context TEXT;v_kind TEXT;v_key TEXT;v_status TEXT;v_group TEXT;
    v_expected BIGINT;v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_principal TEXT;
    v_result JSONB;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_old pipeline.source_policy_receipts_v1%ROWTYPE;
    v_ed JSONB;
BEGIN
    v_ed:=coalesce(pipeline.knowledge_edition_v2(p_input),'{}'::jsonb);
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Source policy input denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);v_policy:=v_req->'policy';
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
    PERFORM pipeline.require_knowledge_edition_v2(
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
           OR v_old.edition_key<>v_ed OR v_old.source_key IS DISTINCT FROM v_key OR v_old.revision IS DISTINCT FROM v_revision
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
                  AND r.context_key=v_context AND r.final_url=v_key
                  AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant))
            THEN RAISE EXCEPTION 'Captured policy source missing' USING ERRCODE='P0002'; END IF;
        END IF;
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.source_policy_revisions_v1
            WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key=v_key AND edition_key=v_ed;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Source policy revision conflict' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.source_policy_revisions_v1(context_key,source_kind,source_key,revision,policy_doc,recorded_by,edition_key)
            VALUES(v_context,v_kind,v_key,v_revision,v_policy,v_principal,v_ed);
        INSERT INTO pipeline.source_policy_receipts_v1
            (run_id,instance,dispatch_key,input_sha256,context_key,source_kind,source_key,revision,edition_key)
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_kind,v_key,v_revision,v_ed);
    END IF;
    SELECT jsonb_build_object('policy',policy_doc,'recorded_by',recorded_by,
        'recorded_at_utc_seconds',floor(extract(epoch FROM recorded_at))::bigint) INTO v_result
        FROM kb.source_policy_revisions_v1
        WHERE context_key=v_context AND source_kind=v_kind
          AND source_key_hash=public.digest(v_key,'sha256') AND source_key=v_key AND revision=v_revision
          AND edition_key=v_ed AND policy_doc=v_policy AND recorded_by=v_principal;
    IF v_result IS NULL THEN RAISE EXCEPTION 'Source policy receipt invalid' USING ERRCODE='AV003'; END IF;
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION kb.guard_knowledge_schema_revision_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_tenant TEXT;v_current BIGINT;
BEGIN
    IF TG_OP<>'INSERT' THEN
        RAISE EXCEPTION 'Knowledge schema revisions are immutable' USING ERRCODE='AV001';
    END IF;
    SELECT o.tenant_id INTO v_tenant FROM pipeline.tenant_context_ownership o
        WHERE o.context_key=NEW.context_key;
    IF NOT FOUND
       OR NEW.context_key COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NEW.schema_doc#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR NEW.schema_doc#>>'{scope,site_key}' IS DISTINCT FROM split_part(NEW.context_key,'|',2)
       OR NEW.schema_doc#>>'{scope,topic_key}' IS DISTINCT FROM split_part(NEW.context_key,'|',3)
       OR NEW.schema_doc->>'schema_key' IS DISTINCT FROM NEW.schema_key
       OR NEW.schema_doc->'revision' IS DISTINCT FROM to_jsonb(NEW.revision)
    THEN RAISE EXCEPTION 'Knowledge schema identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(
        'knowledge-schema|'||NEW.context_key||'|'||NEW.schema_key,0));
    SELECT coalesce(max(r.revision),0) INTO v_current FROM kb.knowledge_schema_revisions_v1 r
        WHERE r.context_key=NEW.context_key AND r.schema_key=NEW.schema_key AND r.edition_key=NEW.edition_key;
    IF v_current=9223372036854775807 OR NEW.revision<>v_current+1
    THEN RAISE EXCEPTION 'Knowledge schema revision conflict' USING ERRCODE='AV005'; END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION kb.guard_entity_dictionary_revision_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE v_tenant TEXT;v_schema JSONB;v_previous JSONB;v_current BIGINT;
BEGIN
    IF TG_OP<>'INSERT' THEN
        RAISE EXCEPTION 'Dictionary revisions are immutable' USING ERRCODE='AV001';
    END IF;
    SELECT tenant_id INTO v_tenant FROM pipeline.tenant_context_ownership
        WHERE context_key=NEW.context_key;
    IF NOT FOUND OR NEW.dictionary#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR NEW.context_key IS DISTINCT FROM
          'topic|'||(NEW.dictionary#>>'{scope,site_key}')||'|'||(NEW.dictionary#>>'{scope,topic_key}')
       OR NEW.dictionary->>'schema_key' IS DISTINCT FROM NEW.schema_key
       OR NEW.dictionary->'schema_revision' IS DISTINCT FROM to_jsonb(NEW.schema_revision)
       OR NEW.dictionary->'revision' IS DISTINCT FROM to_jsonb(NEW.revision)
       OR jsonb_typeof(NEW.dictionary->'entities') IS DISTINCT FROM 'array'
       OR jsonb_typeof(NEW.dictionary->'relations') IS DISTINCT FROM 'array'
    THEN RAISE EXCEPTION 'Dictionary identity denied' USING ERRCODE='AV001'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-schema|'||NEW.context_key||'|'||NEW.schema_key,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-entities|'||NEW.context_key||'|'||NEW.schema_key,0));
    SELECT schema_doc,revision INTO v_schema,v_current FROM kb.knowledge_schema_revisions_v1
        WHERE context_key=NEW.context_key AND schema_key=NEW.schema_key AND edition_key=NEW.edition_key
        ORDER BY revision DESC LIMIT 1;
    IF v_current IS DISTINCT FROM NEW.schema_revision
    THEN RAISE EXCEPTION 'Dictionary schema revision conflict' USING ERRCODE='AV005'; END IF;
    SELECT dictionary,revision INTO v_previous,v_current FROM kb.knowledge_entity_dictionary_revisions_v1
        WHERE context_key=NEW.context_key AND schema_key=NEW.schema_key AND edition_key=NEW.edition_key
        ORDER BY revision DESC LIMIT 1;
    IF NEW.revision<>coalesce(v_current,0)+1
    THEN RAISE EXCEPTION 'Dictionary revision conflict' USING ERRCODE='AV005'; END IF;
    IF jsonb_array_length(NEW.dictionary->'entities')>256
       OR jsonb_array_length(NEW.dictionary->'relations')>512
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(NEW.dictionary->'entities') e
          WHERE coalesce(e#>>'{identity,entity_key}','') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
             OR NOT (v_schema->'entity_types' ? coalesce(e#>>'{identity,entity_type}',''))
             OR jsonb_typeof(e->'aliases') IS DISTINCT FROM 'array')
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(NEW.dictionary->'entities') e
          GROUP BY e#>>'{identity,entity_key}' HAVING count(*)>1)
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(coalesce(v_previous->'entities','[]'::jsonb))
          AS previous_entity(doc)
          WHERE NOT EXISTS(SELECT 1 FROM jsonb_array_elements(NEW.dictionary->'entities') AS e(doc)
              WHERE e.doc->'identity'=previous_entity.doc->'identity'))
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(NEW.dictionary->'relations') rel
          WHERE NOT EXISTS(SELECT 1 FROM jsonb_array_elements(NEW.dictionary->'entities') e
              WHERE e->'identity'=rel->'subject')
             OR NOT EXISTS(SELECT 1 FROM jsonb_array_elements(NEW.dictionary->'entities') e
              WHERE e->'identity'=rel->'object')
             OR NOT EXISTS(SELECT 1 FROM jsonb_array_elements(v_schema->'predicates') p
                WHERE p->>'key'=rel->>'predicate_key'
                  AND p->>'subject_type'=rel#>>'{subject,entity_type}'
                  AND p#>>'{value_type,kind}'='entity'
                  AND p#>>'{value_type,entity_type}'=rel#>>'{object,entity_type}'
                  AND p->'global_allowed'='true'::jsonb))
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(NEW.dictionary->'relations') rel
          GROUP BY rel HAVING count(*)>1)
       OR EXISTS(SELECT 1 FROM jsonb_array_elements(NEW.dictionary->'relations') rel
          JOIN LATERAL jsonb_array_elements(v_schema->'predicates') p
            ON p->>'key'=rel->>'predicate_key' AND p->>'cardinality'='single'
          GROUP BY rel->'subject',rel->>'predicate_key' HAVING count(*)>1)
    THEN RAISE EXCEPTION 'Dictionary structural constraint denied' USING ERRCODE='AV003'; END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.commit_knowledge_schema_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_schema JSONB;v_context TEXT;v_key TEXT;
    v_expected BIGINT;v_revision BIGINT;v_current BIGINT;v_sha TEXT;v_stored JSONB;
    v_old pipeline.knowledge_schema_commit_receipts_v1%ROWTYPE;
    v_ed JSONB;
BEGIN
    v_ed:=coalesce(pipeline.knowledge_edition_v2(p_input),'{}'::jsonb);
    v_req:=pipeline.knowledge_schema_request_v2(
        p_run,p_parent_run,p_parent,p_input,'knowledge.schema.commit',p_instance);
    v_schema:=v_req->'schema';v_key:=v_schema->>'schema_key';
    v_context:='topic|'||(v_schema#>>'{scope,site_key}')||'|'||(v_schema#>>'{scope,topic_key}');
    IF p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_req->>'expected_revision','') !~ '^[0-9]+$'
       OR coalesce(v_schema->>'revision','') !~ '^[0-9]+$'
       OR jsonb_typeof(v_req->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_schema->'revision') IS DISTINCT FROM 'number'
       OR (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_schema->>'revision')::numeric>9223372036854775807
    THEN RAISE EXCEPTION 'Knowledge schema input denied' USING ERRCODE='AV003'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;
    v_revision:=(v_schema->>'revision')::bigint;
    IF v_revision<>v_expected+1
    THEN RAISE EXCEPTION 'Knowledge schema revision invalid' USING ERRCODE='AV003'; END IF;
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.knowledge_schema_commit_receipts_v1 r WHERE r.run_id=p_run AND r.instance=p_instance;
    IF FOUND THEN
        IF v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
           OR v_old.context_key IS DISTINCT FROM v_context OR v_old.schema_key IS DISTINCT FROM v_key
           OR v_old.edition_key<>v_ed OR v_old.revision IS DISTINCT FROM v_revision
        THEN RAISE EXCEPTION 'Knowledge schema receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        PERFORM pg_advisory_xact_lock(hashtextextended(
            'knowledge-schema|'||v_context||'|'||v_key,0));
        SELECT coalesce(max(r.revision),0) INTO v_current FROM kb.knowledge_schema_revisions_v1 r
            WHERE r.context_key=v_context AND r.schema_key=v_key AND r.edition_key=v_ed;
        IF v_current<>v_expected
        THEN RAISE EXCEPTION 'Knowledge schema revision conflict' USING ERRCODE='AV005'; END IF;
        INSERT INTO kb.knowledge_schema_revisions_v1(context_key,schema_key,revision,schema_doc,edition_key)
            VALUES(v_context,v_key,v_revision,v_schema,v_ed);
        INSERT INTO pipeline.knowledge_schema_commit_receipts_v1(
            run_id,instance,dispatch_key,input_sha256,context_key,schema_key,revision,edition_key)
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_key,v_revision,v_ed);
    END IF;
    SELECT r.schema_doc INTO v_stored FROM kb.knowledge_schema_revisions_v1 r
        WHERE r.context_key=v_context AND r.schema_key=v_key AND r.edition_key=v_ed AND r.revision=v_revision;
    IF v_stored IS DISTINCT FROM v_schema
    THEN RAISE EXCEPTION 'Knowledge schema receipt readback mismatch' USING ERRCODE='AV003'; END IF;
    RETURN jsonb_build_object('schema',v_stored,'dispatch_key',p_dispatch,
        'previous_revision',v_expected);
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.write_knowledge_entity_dictionary_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,p_write BOOLEAN)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_dictionary JSONB;v_schema JSONB;v_previous JSONB;v_receipt JSONB;
    v_context TEXT;v_key TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_revision BIGINT;v_schema_revision BIGINT;v_expected BIGINT;v_current BIGINT;v_sha TEXT;
    v_old pipeline.knowledge_entity_dictionary_receipts_v1%ROWTYPE;
    v_ed JSONB;
BEGIN
    v_ed:=coalesce(pipeline.knowledge_edition_v2(p_input),'{}'::jsonb);
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$' OR p_write IS NULL
    THEN RAISE EXCEPTION 'Dictionary write input denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);
    v_dictionary:=v_req->'dictionary';v_key:=v_dictionary->>'schema_key';
    v_context:='topic|'||(v_dictionary#>>'{scope,site_key}')||'|'||(v_dictionary#>>'{scope,topic_key}');
    IF v_tenant IS NULL OR v_dictionary#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
           WHERE context_key=v_context AND tenant_id=v_tenant)
       OR jsonb_typeof(v_req->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_dictionary->'revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_dictionary->'schema_revision') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'expected_revision','') !~ '^[0-9]+$'
       OR coalesce(v_dictionary->>'revision','') !~ '^[0-9]+$'
       OR coalesce(v_dictionary->>'schema_revision','') !~ '^[0-9]+$'
       OR (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_dictionary->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_dictionary->>'schema_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Dictionary exact scope or revision denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;
    v_revision:=(v_dictionary->>'revision')::bigint;
    v_schema_revision:=(v_dictionary->>'schema_revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Dictionary revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_knowledge_edition_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.entities.commit',
        'postgres_store','postgres.knowledge.entities.commit','knowledge.entities_commit_request');
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-schema|'||v_context||'|'||v_key,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-entities|'||v_context||'|'||v_key,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.knowledge_entity_dictionary_receipts_v1
        WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
           OR v_old.context_key IS DISTINCT FROM v_context OR v_old.schema_key IS DISTINCT FROM v_key
           OR v_old.edition_key<>v_ed OR v_old.revision IS DISTINCT FROM v_revision
           OR NOT EXISTS(SELECT 1 FROM kb.knowledge_entity_dictionary_revisions_v1
               WHERE context_key=v_context AND schema_key=v_key AND edition_key=v_ed AND revision=v_revision
                 AND schema_revision=v_schema_revision AND dictionary=v_dictionary)
        THEN RAISE EXCEPTION 'Dictionary receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.knowledge_schema_revisions_v1
            WHERE context_key=v_context AND schema_key=v_key AND edition_key=v_ed;
        IF v_current<>v_schema_revision THEN RAISE EXCEPTION 'Dictionary schema stale or missing' USING ERRCODE='AV005'; END IF;
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.knowledge_entity_dictionary_revisions_v1
            WHERE context_key=v_context AND schema_key=v_key AND edition_key=v_ed;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Dictionary revision conflict' USING ERRCODE='AV005'; END IF;
        IF p_write THEN
            INSERT INTO kb.knowledge_entity_dictionary_revisions_v1(context_key,schema_key,schema_revision,revision,dictionary,edition_key,schema_edition_key)
                VALUES(v_context,v_key,v_schema_revision,v_revision,v_dictionary,v_ed,v_ed);
            INSERT INTO pipeline.knowledge_entity_dictionary_receipts_v1
                (run_id,instance,dispatch_key,input_sha256,context_key,schema_key,revision,edition_key)
                VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_key,v_revision,v_ed);
            v_old.run_id:=p_run;
        END IF;
    END IF;
    SELECT schema_doc INTO STRICT v_schema FROM kb.knowledge_schema_revisions_v1
        WHERE context_key=v_context AND schema_key=v_key AND edition_key=v_ed AND revision=v_schema_revision;
    SELECT dictionary INTO v_previous FROM kb.knowledge_entity_dictionary_revisions_v1
        WHERE context_key=v_context AND schema_key=v_key AND edition_key=v_ed AND revision=v_expected;
    IF v_old.run_id IS NOT NULL THEN
        v_receipt:=jsonb_build_object('scope',v_dictionary->'scope','schema_key',v_key,
            'schema_revision',v_schema_revision,'revision',v_revision,'previous_revision',v_expected,
            'dispatch_key',p_dispatch);
    END IF;
    RETURN jsonb_build_object('schema',v_schema,'previous',v_previous,'receipt',v_receipt);
END;
$$;

-- Retained reads with no selector only resolve unlabelled revisions.

CREATE OR REPLACE FUNCTION pipeline.read_knowledge_schema_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_kind TEXT;v_revision BIGINT;v_schema JSONB;
BEGIN
    v_req:=pipeline.knowledge_schema_request_v2(
        p_run,p_parent_run,p_parent,p_input,'knowledge.schema.read',p_instance);
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'schema_key';v_kind:=v_req#>>'{version,kind}';
    IF coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_kind,'') NOT IN ('current','exact')
    THEN RAISE EXCEPTION 'Knowledge schema lookup denied' USING ERRCODE='AV003'; END IF;
    IF v_kind='exact' THEN
        IF coalesce(v_req#>>'{version,revision}','') !~ '^[0-9]+$'
           OR jsonb_typeof(v_req#>'{version,revision}') IS DISTINCT FROM 'number'
           OR (v_req#>>'{version,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Knowledge schema lookup revision invalid' USING ERRCODE='AV003'; END IF;
        v_revision:=(v_req#>>'{version,revision}')::bigint;
    END IF;
    SELECT r.schema_doc INTO v_schema FROM kb.knowledge_schema_revisions_v1 r
        WHERE r.context_key=v_context AND r.schema_key=v_key AND r.edition_key='{}'
          AND (v_revision IS NULL OR r.revision=v_revision)
        ORDER BY r.revision DESC LIMIT 1;
    IF NOT FOUND THEN RETURN jsonb_build_object('kind','not_found'); END IF;
    RETURN jsonb_build_object('kind','found','schema',v_schema);
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.read_knowledge_entity_dictionary_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;v_key TEXT;v_kind TEXT;v_revision BIGINT;v_result JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Dictionary read input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    v_key:=v_req->>'schema_key';v_kind:=v_req#>>'{version,kind}';
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_kind,'') NOT IN ('current','exact')
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Dictionary read scope denied' USING ERRCODE='AV001'; END IF;
    IF v_kind='exact' THEN
        IF jsonb_typeof(v_req#>'{version,revision}') IS DISTINCT FROM 'number'
           OR coalesce(v_req#>>'{version,revision}','') !~ '^[0-9]+$'
           OR (v_req#>>'{version,revision}')::numeric NOT BETWEEN 1 AND 9223372036854775807
        THEN RAISE EXCEPTION 'Dictionary read revision denied' USING ERRCODE='AV003'; END IF;
        v_revision:=(v_req#>>'{version,revision}')::bigint;
    END IF;
    PERFORM pipeline.require_site_architect_single_external_v1(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.entities.read',
        'postgres_store','postgres.knowledge.entities.read','knowledge.entities_read_request');
    SELECT jsonb_build_object('schema',s.schema_doc,'dictionary',d.dictionary) INTO v_result
        FROM kb.knowledge_entity_dictionary_revisions_v1 d JOIN kb.knowledge_schema_revisions_v1 s
          ON (d.context_key,d.schema_key,d.schema_revision)=(s.context_key,s.schema_key,s.revision)
        WHERE d.context_key=v_context AND d.schema_key=v_key
          AND d.edition_key='{}' AND s.edition_key='{}' AND d.schema_edition_key=s.edition_key
          AND (v_revision IS NULL OR d.revision=v_revision)
        ORDER BY d.revision DESC LIMIT 1;
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.check_knowledge_lineage_v2(ctx TEXT,tenant TEXT,op TEXT,req JSONB,ed JSONB)
RETURNS VOID LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE
    prev BIGINT;
    obj JSONB; src JSONB; k TEXT; rev BIGINT; dict_rev BIGINT; candidate_rev BIGINT;
BEGIN
    IF op='evidence.source_policy.commit' AND req#>>'{policy,source,kind}'='authored'
       AND EXISTS(SELECT FROM kb.authored_source_snapshots_v1 a
           WHERE a.context_key=ctx AND a.source_key=req#>>'{policy,source,key}')
       AND NOT EXISTS(
           SELECT FROM pipeline.authored_source_receipts_v1 a
           LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
           WHERE a.context_key=ctx AND a.source_key=req#>>'{policy,source,key}'
             AND e.edition IS NOT DISTINCT FROM ed)
    THEN RAISE EXCEPTION 'Source policy edition mismatch' USING ERRCODE='AV005'; END IF;
    IF op NOT IN ('knowledge.schema.commit','knowledge.entities.commit',
                  'knowledge.candidate.commit','knowledge.verified.commit') THEN RETURN; END IF;
    prev:=(req->>'expected_revision')::bigint;
    IF op='knowledge.schema.commit' THEN
        k:=req#>>'{schema,schema_key}';rev:=prev;
    ELSIF op IN ('knowledge.entities.commit','knowledge.candidate.commit') THEN
        obj:=CASE WHEN op='knowledge.entities.commit' THEN req->'dictionary' ELSE req->'claim' END;
        k:=obj->>'schema_key';rev:=(obj->>'schema_revision')::bigint;
        dict_rev:=CASE WHEN op='knowledge.entities.commit' THEN prev ELSE (req->>'dictionary_revision')::bigint END;
        IF dict_rev>0 AND NOT EXISTS(
                SELECT FROM pipeline.knowledge_entity_dictionary_receipts_v1 r
                WHERE r.context_key=ctx AND r.schema_key=k AND r.revision=dict_rev
                  AND r.edition_key=coalesce(ed,'{}'::jsonb))
              AND (ed IS NOT NULL OR EXISTS(
                SELECT FROM pipeline.knowledge_entity_dictionary_receipts_v1 r
                WHERE r.context_key=ctx AND r.schema_key=k AND r.revision=dict_rev))
            THEN RAISE EXCEPTION 'Dictionary edition mismatch' USING ERRCODE='AV005'; END IF;
        IF op='knowledge.candidate.commit' THEN src:=obj#>'{evidence,source}'; END IF;
    ELSIF op='knowledge.verified.commit' THEN
        IF prev>0 AND ed IS DISTINCT FROM (
            SELECT e.edition FROM kb.verified_knowledge_revisions_v1 v
            LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
            WHERE v.context_key=ctx AND v.claim_key=req->>'claim_key'
              AND v.revision=prev)
        THEN RAISE EXCEPTION 'Verified edition mismatch' USING ERRCODE='AV005'; END IF;
    END IF;
    IF k IS NOT NULL AND rev>0 AND NOT EXISTS(
            SELECT FROM pipeline.knowledge_schema_commit_receipts_v1 r
            WHERE r.context_key=ctx AND r.schema_key=k AND r.revision=rev
              AND r.edition_key=coalesce(ed,'{}'::jsonb))
          AND (ed IS NOT NULL OR EXISTS(
            SELECT FROM pipeline.knowledge_schema_commit_receipts_v1 r
            WHERE r.context_key=ctx AND r.schema_key=k AND r.revision=rev))
        THEN RAISE EXCEPTION 'Schema edition mismatch' USING ERRCODE='AV005'; END IF;
    candidate_rev:=CASE WHEN op='knowledge.candidate.commit' THEN prev
                        WHEN op='knowledge.verified.commit' THEN (req#>>'{change,candidate_revision}')::bigint END;
    IF candidate_rev>0 AND ed IS DISTINCT FROM (
        SELECT e.edition FROM pipeline.knowledge_candidate_receipts_v1 r
        LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
        WHERE r.context_key=ctx AND r.claim_key=coalesce(req#>>'{claim,claim_key}',req->>'claim_key')
          AND r.revision=candidate_rev)
    THEN RAISE EXCEPTION 'Candidate edition mismatch' USING ERRCODE='AV005'; END IF;
    IF src->>'source_key' LIKE 'authored:%' AND EXISTS(
        SELECT FROM kb.authored_source_snapshots_v1 a WHERE a.context_key=ctx
          AND a.source_key=substring(src->>'source_key' FROM 10) AND a.snapshot_key=src->>'snapshot_ref')
       AND NOT EXISTS(
        SELECT FROM pipeline.authored_observations_v2(ctx,tenant,
            substring(src->>'source_key' FROM 10),src->>'snapshot_ref') a
        WHERE a.edition IS NOT DISTINCT FROM ed)
    THEN RAISE EXCEPTION 'Authored evidence edition mismatch' USING ERRCODE='AV005'; END IF;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.resolve_knowledge_candidate_basis_v2(
    v_context TEXT,v_tenant TEXT,v_req JSONB,v_ed JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE STRICT SET search_path=pg_catalog AS $$
DECLARE v_claim JSONB:=v_req->'claim';v_schema_key TEXT:=v_claim->>'schema_key';
    v_schema_revision BIGINT:=(v_claim->>'schema_revision')::bigint;
    v_dict_revision BIGINT:=(v_req->>'dictionary_revision')::bigint;
    v_schema JSONB;v_dictionary JSONB;
BEGIN
    SELECT schema_doc INTO v_schema FROM kb.knowledge_schema_revisions_v1
        WHERE context_key=v_context AND schema_key=v_schema_key AND edition_key=v_ed AND revision=v_schema_revision;
    SELECT dictionary INTO v_dictionary FROM kb.knowledge_entity_dictionary_revisions_v1
        WHERE context_key=v_context AND schema_key=v_schema_key AND edition_key=v_ed AND revision=v_dict_revision
          AND schema_edition_key=v_ed;
    RETURN jsonb_build_object('schema',v_schema,'dictionary',v_dictionary,'committed',false)
        || pipeline.resolve_knowledge_source_section_v1(
            v_context,v_tenant,v_claim->'scope',v_claim#>'{evidence,source}');
END;
$$;
REVOKE ALL ON FUNCTION pipeline.resolve_knowledge_candidate_basis_v2(TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.resolve_knowledge_candidate_basis_v1(
    v_context TEXT,v_tenant TEXT,v_req JSONB)
RETURNS JSONB LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT pipeline.resolve_knowledge_candidate_basis_v2(v_context,v_tenant,v_req,'{}')
$$;

CREATE OR REPLACE FUNCTION pipeline.candidate_basis_at_edition_v2(ctx TEXT,tenant TEXT,req JSONB,ed JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE
    basis JSONB:=pipeline.resolve_knowledge_candidate_basis_v2(ctx,tenant,req,coalesce(ed,'{}'::jsonb));
    src JSONB:=req#>'{claim,evidence,source}';
    observed BIGINT;
BEGIN
    IF jsonb_typeof(basis->'authored')='object' THEN
        SELECT a.first_observed INTO observed FROM pipeline.authored_observations_v2(
            ctx,tenant,substring(src->>'source_key' FROM 10),src->>'snapshot_ref') a
        WHERE a.edition IS NOT DISTINCT FROM ed;
        IF observed IS NULL THEN
            RETURN basis||jsonb_build_object('authored',NULL,'observed_at_utc_seconds',NULL);
        END IF;
        basis:=jsonb_set(basis,'{authored,observed_at_utc_seconds}',to_jsonb(observed))
            ||jsonb_build_object('observed_at_utc_seconds',observed);
    END IF;
    RETURN basis;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.write_knowledge_candidate_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,p_write BOOLEAN)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_claim JSONB;v_context TEXT;v_claim_key TEXT;v_schema_key TEXT;
    v_expected BIGINT;v_revision BIGINT;v_schema_revision BIGINT;v_dict_revision BIGINT;v_current BIGINT;
    v_source TEXT;v_snapshot TEXT;v_section TEXT;v_sha TEXT;v_source_identity JSONB;
    v_basis JSONB;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_old pipeline.knowledge_candidate_receipts_v1%ROWTYPE;
    v_ed JSONB;
BEGIN
    v_ed:=coalesce(pipeline.knowledge_edition_v2(p_input),'{}'::jsonb);
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$' OR p_write IS NULL
    THEN RAISE EXCEPTION 'Candidate input denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);v_claim:=v_req->'claim';
    v_context:='topic|'||(v_claim#>>'{scope,site_key}')||'|'||(v_claim#>>'{scope,topic_key}');
    v_claim_key:=v_claim->>'claim_key';v_schema_key:=v_claim->>'schema_key';
    v_source_identity:=v_claim#>'{evidence,source}';
    v_source:=v_source_identity->>'source_key';v_snapshot:=v_source_identity->>'snapshot_ref';
    v_section:=v_source_identity->>'section_id';
    IF v_tenant IS NULL OR v_claim#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_claim_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR coalesce(v_schema_key,'') COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(octet_length(v_source),0) NOT BETWEEN 1 AND 512
       OR coalesce(octet_length(v_snapshot),0) NOT BETWEEN 1 AND 512
       OR coalesce(octet_length(v_section),0) NOT BETWEEN 1 AND 512
       OR jsonb_typeof(v_req->'expected_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_req->'revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_req->'dictionary_revision') IS DISTINCT FROM 'number'
       OR jsonb_typeof(v_claim->'schema_revision') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'expected_revision','') !~ '^[0-9]+$'
       OR coalesce(v_req->>'revision','') !~ '^[0-9]+$'
       OR coalesce(v_req->>'dictionary_revision','') !~ '^[0-9]+$'
       OR coalesce(v_claim->>'schema_revision','') !~ '^[0-9]+$'
       OR (v_req->>'expected_revision')::numeric>=9223372036854775807
       OR (v_req->>'revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_req->>'dictionary_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
       OR (v_claim->>'schema_revision')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Candidate scope or identity denied' USING ERRCODE='AV001'; END IF;
    v_expected:=(v_req->>'expected_revision')::bigint;v_revision:=(v_req->>'revision')::bigint;
    v_schema_revision:=(v_claim->>'schema_revision')::bigint;v_dict_revision:=(v_req->>'dictionary_revision')::bigint;
    IF v_revision<>v_expected+1 THEN RAISE EXCEPTION 'Candidate revision invalid' USING ERRCODE='AV005'; END IF;
    PERFORM pipeline.require_knowledge_edition_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'knowledge.candidate.commit',
        'postgres_store','postgres.knowledge.candidate.commit','knowledge.candidate_commit');
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-schema|'||v_context||'|'||v_schema_key,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-entities|'||v_context||'|'||v_schema_key,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-candidate|'||v_context||'|'||v_claim_key,0));
    v_sha:=encode(public.digest(p_input,'sha256'),'hex');
    SELECT * INTO v_old FROM pipeline.knowledge_candidate_receipts_v1 WHERE run_id=p_run AND instance=p_instance;
    IF FOUND THEN
        IF v_old.dispatch_key IS DISTINCT FROM p_dispatch OR v_old.input_sha256 IS DISTINCT FROM v_sha
           OR v_old.context_key IS DISTINCT FROM v_context OR v_old.claim_key IS DISTINCT FROM v_claim_key
           OR v_old.revision IS DISTINCT FROM v_revision
           OR NOT EXISTS(SELECT 1 FROM kb.knowledge_candidate_revisions_v1
                WHERE context_key=v_context AND claim_key=v_claim_key AND revision=v_revision AND candidate_doc=v_req)
        THEN RAISE EXCEPTION 'Candidate receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.knowledge_candidate_revisions_v1
            WHERE context_key=v_context AND claim_key=v_claim_key;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Candidate revision conflict' USING ERRCODE='AV005'; END IF;
        IF EXISTS(SELECT FROM pipeline.knowledge_candidate_receipts_v1 r
            JOIN pipeline.knowledge_editions_v2 m USING(run_id,instance)
            WHERE r.context_key=v_context AND r.claim_key=v_claim_key
              AND r.revision=v_expected
              AND m.edition IS DISTINCT FROM pipeline.knowledge_edition_v2(p_input))
        THEN RAISE EXCEPTION 'Candidate edition changed; use a distinct claim identity' USING ERRCODE='AV005'; END IF;
    END IF;
    v_basis:=pipeline.candidate_basis_at_edition_v2(v_context,v_tenant,v_req,
        pipeline.knowledge_edition_v2(p_input));
    IF p_write AND v_old.run_id IS NULL THEN
        IF v_basis->'schema'='null'::jsonb OR v_basis->'dictionary'='null'::jsonb
           OR (v_basis->'authored'='null'::jsonb AND v_basis->'captured'='null'::jsonb)
           OR v_basis#>'{dictionary,schema_revision}' IS DISTINCT FROM to_jsonb(v_schema_revision)
        THEN RAISE EXCEPTION 'Candidate reference missing' USING ERRCODE='AV003'; END IF;
        INSERT INTO kb.knowledge_candidate_revisions_v1
            (context_key,claim_key,revision,schema_key,schema_revision,dictionary_revision,candidate_doc,
             schema_edition_key,dictionary_edition_key)
            VALUES(v_context,v_claim_key,v_revision,v_schema_key,v_schema_revision,v_dict_revision,v_req,v_ed,v_ed);
        INSERT INTO pipeline.knowledge_candidate_receipts_v1
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_claim_key,v_revision);
        v_old.run_id:=p_run;
    END IF;
    RETURN v_basis || jsonb_build_object('committed',v_old.run_id IS NOT NULL);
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
        'candidate_receipt_valid',CASE WHEN c.revision IS NULL THEN true ELSE
            c.schema_edition_key=coalesce(e.edition,'{}'::jsonb)
            AND c.dictionary_edition_key=c.schema_edition_key AND EXISTS(
            SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE r.context_key=v_context AND r.claim_key=v_claim AND r.revision=c.revision
              AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)) END,
        'basis',pipeline.candidate_basis_at_edition_v2(v_context,v_tenant,c.candidate_doc,e.edition),
        'current_schema_revision',(SELECT max(s.revision) FROM kb.knowledge_schema_revisions_v1 s
            WHERE s.context_key=v_context AND s.schema_key=c.schema_key
              AND s.edition_key=coalesce(e.edition,'{}'::jsonb)),
        'current_dictionary_revision',(SELECT max(s.revision) FROM kb.knowledge_entity_dictionary_revisions_v1 s
            WHERE s.context_key=v_context AND s.schema_key=c.schema_key
              AND s.edition_key=coalesce(e.edition,'{}'::jsonb)),
        'decision',CASE WHEN d.decision_revision IS NULL THEN NULL ELSE jsonb_build_object(
            'decision',d.decision_doc,
            'recorded_by',CASE WHEN b.tenant_id=v_tenant
                               AND pipeline.site_architect_policy_context_matches_v1(b.context_key,d.context_key,v_tenant)
                               AND b.policy_principal_id=d.recorded_by THEN d.recorded_by END,
            'recorded_at_utc_seconds',floor(extract(epoch FROM d.recorded_at))::bigint,'dispatch_key',d.dispatch_key) END,
        'additional_materials',pipeline.resolve_expert_evidence_v1(v_context,v_tenant,d.decision_doc),
        'policy',pipeline.source_policy_at_edition_v2(v_context,
            CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                 THEN 'authored' ELSE 'captured' END,
            CASE WHEN c.candidate_doc#>>'{claim,evidence,source,source_key}' LIKE 'authored:%'
                 THEN substring(c.candidate_doc#>>'{claim,evidence,source,source_key}' FROM 10)
                 ELSE c.candidate_doc#>>'{claim,evidence,source,source_key}' END,e.edition),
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
        LEFT JOIN pipeline.knowledge_candidate_receipts_v1 r
          ON r.context_key=c.context_key AND r.claim_key=c.claim_key AND r.revision=c.revision
        LEFT JOIN pipeline.knowledge_editions_v2 e ON e.run_id=r.run_id AND e.instance=r.instance;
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
    v_ed JSONB;
BEGIN
    v_ed:=coalesce(pipeline.knowledge_edition_v2(p_input),'{}'::jsonb);
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 32768
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$' OR p_write IS NULL
    THEN RAISE EXCEPTION 'Verified knowledge input denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);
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
    PERFORM pipeline.require_knowledge_edition_v2(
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
        IF EXISTS(SELECT FROM pipeline.knowledge_editions_v2 m
            WHERE m.run_id=v_previous.run_id AND m.instance=v_previous.instance
              AND m.edition IS DISTINCT FROM pipeline.knowledge_edition_v2(p_input))
        THEN RAISE EXCEPTION 'Verified edition changed; use a distinct claim identity' USING ERRCODE='AV005'; END IF;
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
            IF convert_from(p_input,'UTF8')::jsonb ? 'request' AND (
                pipeline.knowledge_source_changed_for_edition_v2(v_context,v_tenant,
                    v_current_candidate#>'{claim,evidence,source}',pipeline.knowledge_edition_v2(p_input))
                OR EXISTS(SELECT FROM pipeline.knowledge_candidate_receipts_v1 r
                    JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
                    WHERE r.context_key=v_context AND r.claim_key=v_claim AND r.revision=v_candidate
                      AND e.edition IS DISTINCT FROM pipeline.knowledge_edition_v2(p_input)))
            THEN RAISE EXCEPTION 'Source or edition changed' USING ERRCODE='AV005'; END IF;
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
            PERFORM pipeline.check_knowledge_lineage_v2(v_context,v_tenant,'knowledge.candidate.commit',
                v_current_candidate,pipeline.knowledge_edition_v2(p_input));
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
                    -- Edition metadata does not override semantic applicability.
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
                 source_kind,source_key,source_policy_revision,recorded_by,run_id,instance,dispatch_key,input_sha256,policy_edition_key)
                VALUES(v_context,v_claim,v_revision,v_req,v_basis,v_candidate,v_decision,
                    v_source_kind,v_source_key,v_policy,v_principal,p_run,p_instance,p_dispatch,v_sha,v_ed)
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
        'candidate_receipt_valid',CASE WHEN k.candidate_revision IS NULL THEN true ELSE
            c.schema_edition_key=coalesce(e.edition,'{}'::jsonb)
            AND c.dictionary_edition_key=c.schema_edition_key AND EXISTS(
            SELECT 1 FROM pipeline.knowledge_candidate_receipts_v1 r
            JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id
            WHERE r.context_key=v_context AND r.claim_key=v_claim AND r.revision=k.candidate_revision
              AND b.tenant_id=v_tenant
              AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant)) END,
        'basis',pipeline.candidate_basis_at_edition_v2(v_context,v_tenant,c.candidate_doc,e.edition),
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
                LEFT JOIN pipeline.knowledge_editions_v2 pe ON pe.run_id=r.run_id AND pe.instance=r.instance
                WHERE pe.edition IS NOT DISTINCT FROM e.edition AND r.context_key=p.context_key AND r.source_kind=p.source_kind
                  AND r.source_key=p.source_key AND r.revision=p.revision AND r.edition_key=p.edition_key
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
        LEFT JOIN pipeline.knowledge_editions_v2 e ON e.run_id=k.run_id AND e.instance=k.instance
        JOIN pipeline.operation_dag_business_runs_v1 kb_run ON kb_run.run_id=k.run_id
        LEFT JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=k.context_key
            AND c.claim_key=k.claim_key AND c.revision=k.candidate_revision
        LEFT JOIN kb.candidate_expert_decisions_v1 d ON d.context_key=k.context_key
            AND d.claim_key=k.claim_key AND d.candidate_revision=k.candidate_revision
            AND d.decision_revision=k.decision_revision
        LEFT JOIN pipeline.operation_dag_business_runs_v1 db_run ON db_run.run_id=d.run_id
        LEFT JOIN kb.source_policy_revisions_v1 p ON p.context_key=k.context_key
            AND p.source_kind=k.source_kind AND p.source_key_hash=k.source_key_hash
            AND p.source_key=k.source_key AND p.revision=k.source_policy_revision
            AND p.edition_key=k.policy_edition_key AND p.edition_key=coalesce(e.edition,'{}'::jsonb);
    RETURN v_result;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.freeze_knowledge_rows_v2(
    sid UUID,ctx TEXT,tenant TEXT,p_operation TEXT,req JSONB,sel JSONB)
RETURNS VOID LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE items JSONB; sc JSONB:=req#>'{window,scope}';
BEGIN
    IF p_operation='evidence.sources.read' THEN
        -- Bound the base catalog before materializing policy and edition
        -- joins. Never report a truncated catalog as a complete window.
        items:=pipeline.source_catalog_rows_v1(ctx,tenant,req->>'source_key',req->>'snapshot_ref',
            NULL,NULL,10001,'{}'::jsonb);
        IF jsonb_array_length(items)>10000
        THEN RAISE EXCEPTION 'Source catalog exceeds window limit; narrow selection' USING ERRCODE='AV004'; END IF;
        INSERT INTO pipeline.knowledge_window_items_v2
        SELECT sid,row_number() OVER(ORDER BY x.ord,e.edition NULLS FIRST)-1,
            jsonb_build_object('edition',e.edition,'source',
                CASE WHEN e.observation_count IS NULL THEN x.item
                ELSE jsonb_set(x.item,'{summary,observed_at_utc_seconds}',to_jsonb(e.first_observed))
                    ||jsonb_build_object('latest_observed_at_utc_seconds',e.latest_observed,
                        'observation_count',e.observation_count,'recorded_at_utc_seconds',e.first_recorded)
                END || jsonb_build_object('policy',pipeline.source_policy_at_edition_v2(
                    ctx,x.item->>'kind',CASE WHEN x.item->>'kind'='authored'
                        THEN x.item#>>'{summary,source_key}' ELSE x.item->>'source_key' END,e.edition)))
        FROM jsonb_array_elements(items) WITH ORDINALITY AS x(item,ord)
        LEFT JOIN LATERAL pipeline.authored_observations_v2(ctx,tenant,
            x.item#>>'{summary,source_key}',x.item#>>'{summary,snapshot_key}') e
            ON x.item->>'kind'='authored'
        WHERE sel#>'{window,edition}' IS NULL OR e.edition=sel#>'{window,edition}'
        ORDER BY x.ord,e.edition NULLS FIRST LIMIT 10001;
    ELSIF p_operation='knowledge.research_questions.query' THEN
        INSERT INTO pipeline.knowledge_window_items_v2
        SELECT sid,row_number() OVER(ORDER BY q.question_key COLLATE "C",q.revision)-1,
            jsonb_build_object('question',pipeline.research_question_record_v1(q,tenant),
            'edition',e.edition,'subject',e.subject,'decision',d.decision_doc,
            'superseded',EXISTS(SELECT FROM kb.knowledge_candidate_revisions_v1 c
                WHERE c.context_key=ctx AND c.claim_key=e.subject->>'claim_key'
                  AND c.revision>(e.subject->>'revision')::bigint))
        FROM kb.research_question_revisions_v1 q
        LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
        LEFT JOIN LATERAL (SELECT de.decision_doc FROM kb.candidate_expert_decisions_v1 de
            WHERE de.context_key=ctx AND de.claim_key=e.subject->>'claim_key'
                AND de.candidate_revision=(e.subject->>'revision')::bigint
            ORDER BY de.decision_revision DESC LIMIT 1) d ON true
        WHERE q.context_key=ctx AND q.commit_doc->'scope'=sc
            AND (sel#>'{window,edition}' IS NULL OR e.edition=sel#>'{window,edition}')
            AND (req->>'question_key' IS NULL OR q.question_key=req->>'question_key')
            AND ((req->>'include_history')::boolean OR NOT EXISTS(
                SELECT FROM kb.research_question_revisions_v1 later WHERE later.context_key=ctx
                    AND later.question_key=q.question_key AND later.revision>q.revision))
            AND (NOT (req->>'open_only')::boolean OR q.commit_doc->>'state'='open')
        ORDER BY q.question_key COLLATE "C",q.revision LIMIT 10001;
    ELSE
        INSERT INTO pipeline.knowledge_window_items_v2
        WITH versions AS (
            SELECT v.*,max(v.revision) OVER(PARTITION BY v.claim_key) AS latest
            FROM kb.verified_knowledge_revisions_v1 v
            WHERE v.context_key=ctx AND v.commit_doc->'scope'=sc
              AND (req->>'claim_key' IS NULL OR v.claim_key=req->>'claim_key')
              AND (req->>'as_of_utc_seconds' IS NULL OR
                floor(extract(epoch FROM v.recorded_at))<=(req->>'as_of_utc_seconds')::bigint)
        )
        SELECT sid,row_number() OVER(ORDER BY k.claim_key COLLATE "C",k.revision)-1,
            jsonb_build_object('edition',e.edition,
            'receipt',jsonb_build_object('commit',k.commit_doc,'basis',k.basis_doc,
                'recorded_by',k.recorded_by,'recorded_at_utc_seconds',floor(extract(epoch FROM k.recorded_at))::bigint,
                'dispatch_key',k.dispatch_key),
            'candidate',c.candidate_doc,'decision',d.decision_doc,
            'source_changed',coalesce(pipeline.knowledge_source_changed_for_edition_v2(ctx,tenant,
                c.candidate_doc#>'{claim,evidence,source}',e.edition),false),
            -- Pre-upgrade references can name a different edition.
            -- Equal local numbers must never make that policy current.
            'policy_changed',k.source_policy_revision IS NOT NULL AND (
                k.policy_edition_key<>coalesce(e.edition,'{}'::jsonb)
                OR (pipeline.source_policy_at_edition_v2(ctx,k.source_kind,k.source_key,e.edition)
                    #>>'{policy,revision}')::bigint IS DISTINCT FROM k.source_policy_revision))
        FROM versions k LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
        LEFT JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=ctx AND c.claim_key=k.claim_key
            AND c.revision=k.candidate_revision
        LEFT JOIN kb.candidate_expert_decisions_v1 d ON d.context_key=ctx AND d.claim_key=k.claim_key
            AND d.candidate_revision=k.candidate_revision AND d.decision_revision=k.decision_revision
        WHERE ((req->>'include_history')::boolean OR k.latest=k.revision)
          AND (sel#>'{window,edition}' IS NULL OR e.edition=sel#>'{window,edition}')
          AND (sel->'subject' IS NULL OR c.candidate_doc#>'{claim,subject}'=req->'subject')
          AND (req->>'predicate_key' IS NULL OR c.candidate_doc#>>'{claim,predicate_key}'=req->>'predicate_key')
        ORDER BY k.claim_key COLLATE "C",k.revision LIMIT 10001;
    END IF;
END;
$$;

-- The retained V1 catalog also projects legacy policy documents without
-- a run receipt (including the 4096-byte URL storage probe). Restrict this
-- compatibility behavior to display. Admission and scoped policy selection
-- still require the receipt and matching edition.
CREATE OR REPLACE FUNCTION pipeline.source_catalog_with_policies_v1(v_context TEXT,v_rows JSONB)
RETURNS JSONB LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT coalesce(jsonb_agg(item.doc||jsonb_build_object('policy',policy.record) ORDER BY item.ordinality),'[]'::jsonb)
    FROM jsonb_array_elements(v_rows) WITH ORDINALITY AS item(doc,ordinality)
    LEFT JOIN LATERAL (
        SELECT jsonb_build_object('policy',p.policy_doc,'recorded_by',p.recorded_by,
            'recorded_at_utc_seconds',floor(extract(epoch FROM p.recorded_at))::bigint) AS record
        FROM kb.source_policy_revisions_v1 p
        WHERE p.context_key=v_context AND p.source_kind=item.doc->>'kind'
          AND p.edition_key='{}'
          AND p.source_key_hash=public.digest(CASE WHEN item.doc->>'kind'='authored' THEN
              item.doc#>>'{summary,source_key}' ELSE item.doc->>'source_key' END,'sha256')
          AND p.source_key=CASE WHEN item.doc->>'kind'='authored' THEN
              item.doc#>>'{summary,source_key}'
              ELSE item.doc->>'source_key' END
        ORDER BY p.revision DESC LIMIT 1
    ) policy ON true
$$;

COMMIT;
