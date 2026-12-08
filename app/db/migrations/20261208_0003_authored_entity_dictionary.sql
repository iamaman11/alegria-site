-- Authoritative dictionary revisions are separate from schema revisions and
-- verified factual claims. The existing policy and exact node fence apply.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE kb.knowledge_entity_dictionary_revisions_v1 (
    context_key TEXT NOT NULL,
    schema_key TEXT NOT NULL,
    schema_revision BIGINT NOT NULL,
    revision BIGINT NOT NULL CHECK(revision>0),
    dictionary JSONB NOT NULL CHECK(jsonb_typeof(dictionary)='object'),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(context_key,schema_key,revision),
    FOREIGN KEY(context_key,schema_key,schema_revision)
        REFERENCES kb.knowledge_schema_revisions_v1(context_key,schema_key,revision),
    CHECK(octet_length(dictionary::text)<=524288)
);
CREATE TABLE pipeline.knowledge_entity_dictionary_receipts_v1 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL CHECK(octet_length(instance) BETWEEN 1 AND 128),
    dispatch_key TEXT NOT NULL UNIQUE CHECK(dispatch_key ~ '^[0-9a-f]{64}$'),
    input_sha256 TEXT NOT NULL CHECK(input_sha256 ~ '^[0-9a-f]{64}$'),
    context_key TEXT NOT NULL,
    schema_key TEXT NOT NULL,
    revision BIGINT NOT NULL,
    PRIMARY KEY(run_id,instance),
    FOREIGN KEY(context_key,schema_key,revision)
        REFERENCES kb.knowledge_entity_dictionary_revisions_v1(context_key,schema_key,revision)
);
ALTER TABLE kb.knowledge_entity_dictionary_revisions_v1 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.knowledge_entity_dictionary_receipts_v1 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON kb.knowledge_entity_dictionary_revisions_v1,pipeline.knowledge_entity_dictionary_receipts_v1 FROM PUBLIC;

CREATE FUNCTION kb.guard_entity_dictionary_revision_v1()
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
        WHERE context_key=NEW.context_key AND schema_key=NEW.schema_key ORDER BY revision DESC LIMIT 1;
    IF v_current IS DISTINCT FROM NEW.schema_revision
    THEN RAISE EXCEPTION 'Dictionary schema revision conflict' USING ERRCODE='AV005'; END IF;
    SELECT dictionary,revision INTO v_previous,v_current FROM kb.knowledge_entity_dictionary_revisions_v1
        WHERE context_key=NEW.context_key AND schema_key=NEW.schema_key ORDER BY revision DESC LIMIT 1;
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
REVOKE ALL ON FUNCTION kb.guard_entity_dictionary_revision_v1() FROM PUBLIC;
CREATE TRIGGER entity_dictionary_revision_guard
    BEFORE INSERT OR UPDATE OR DELETE ON kb.knowledge_entity_dictionary_revisions_v1
    FOR EACH ROW EXECUTE FUNCTION kb.guard_entity_dictionary_revision_v1();
CREATE TRIGGER entity_dictionary_no_truncate
    BEFORE TRUNCATE ON kb.knowledge_entity_dictionary_revisions_v1
    FOR EACH STATEMENT EXECUTE FUNCTION kb.guard_entity_dictionary_revision_v1();

CREATE FUNCTION pipeline.guard_entity_dictionary_receipt_v1()
RETURNS TRIGGER LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    RAISE EXCEPTION 'Dictionary receipts are immutable' USING ERRCODE='AV001';
END;
$$;
REVOKE ALL ON FUNCTION pipeline.guard_entity_dictionary_receipt_v1() FROM PUBLIC;
CREATE TRIGGER entity_dictionary_receipt_guard
    BEFORE UPDATE OR DELETE ON pipeline.knowledge_entity_dictionary_receipts_v1
    FOR EACH ROW EXECUTE FUNCTION pipeline.guard_entity_dictionary_receipt_v1();
CREATE TRIGGER entity_dictionary_receipt_no_truncate
    BEFORE TRUNCATE ON pipeline.knowledge_entity_dictionary_receipts_v1
    FOR EACH STATEMENT EXECUTE FUNCTION pipeline.guard_entity_dictionary_receipt_v1();

-- A private, function-only writer uses the same admitted input for the
-- locked read and actual commit, within a single PostgreSQL transaction.
CREATE FUNCTION pipeline.write_knowledge_entity_dictionary_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,p_write BOOLEAN)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_dictionary JSONB;v_schema JSONB;v_previous JSONB;v_receipt JSONB;
    v_context TEXT;v_key TEXT;v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_revision BIGINT;v_schema_revision BIGINT;v_expected BIGINT;v_current BIGINT;v_sha TEXT;
    v_old pipeline.knowledge_entity_dictionary_receipts_v1%ROWTYPE;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$' OR p_write IS NULL
    THEN RAISE EXCEPTION 'Dictionary write input denied' USING ERRCODE='AV001'; END IF;
    v_req:=convert_from(p_input,'UTF8')::jsonb;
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
    PERFORM pipeline.require_site_architect_single_external_v1(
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
           OR v_old.revision IS DISTINCT FROM v_revision
           OR NOT EXISTS(SELECT 1 FROM kb.knowledge_entity_dictionary_revisions_v1
               WHERE context_key=v_context AND schema_key=v_key AND revision=v_revision
                 AND schema_revision=v_schema_revision AND dictionary=v_dictionary)
        THEN RAISE EXCEPTION 'Dictionary receipt conflict' USING ERRCODE='AV005'; END IF;
    ELSE
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.knowledge_schema_revisions_v1
            WHERE context_key=v_context AND schema_key=v_key;
        IF v_current<>v_schema_revision THEN RAISE EXCEPTION 'Dictionary schema stale or missing' USING ERRCODE='AV005'; END IF;
        SELECT coalesce(max(revision),0) INTO v_current FROM kb.knowledge_entity_dictionary_revisions_v1
            WHERE context_key=v_context AND schema_key=v_key;
        IF v_current<>v_expected THEN RAISE EXCEPTION 'Dictionary revision conflict' USING ERRCODE='AV005'; END IF;
        IF p_write THEN
            INSERT INTO kb.knowledge_entity_dictionary_revisions_v1(context_key,schema_key,schema_revision,revision,dictionary)
                VALUES(v_context,v_key,v_schema_revision,v_revision,v_dictionary);
            INSERT INTO pipeline.knowledge_entity_dictionary_receipts_v1
                VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_key,v_revision);
            v_old.run_id:=p_run;
        END IF;
    END IF;
    SELECT schema_doc INTO STRICT v_schema FROM kb.knowledge_schema_revisions_v1
        WHERE context_key=v_context AND schema_key=v_key AND revision=v_schema_revision;
    SELECT dictionary INTO v_previous FROM kb.knowledge_entity_dictionary_revisions_v1
        WHERE context_key=v_context AND schema_key=v_key AND revision=v_expected;
    IF v_old.run_id IS NOT NULL THEN
        v_receipt:=jsonb_build_object('scope',v_dictionary->'scope','schema_key',v_key,
            'schema_revision',v_schema_revision,'revision',v_revision,'previous_revision',v_expected,
            'dispatch_key',p_dispatch);
    END IF;
    RETURN jsonb_build_object('schema',v_schema,'previous',v_previous,'receipt',v_receipt);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.write_knowledge_entity_dictionary_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,BOOLEAN) FROM PUBLIC;

CREATE FUNCTION pipeline.read_knowledge_entity_dictionary_v1(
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
        WHERE d.context_key=v_context AND d.schema_key=v_key AND (v_revision IS NULL OR d.revision=v_revision)
        ORDER BY d.revision DESC LIMIT 1;
    RETURN v_result;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_knowledge_entity_dictionary_v1(UUID,TEXT,BYTEA,BYTEA,TEXT) FROM PUBLIC;
COMMIT;
