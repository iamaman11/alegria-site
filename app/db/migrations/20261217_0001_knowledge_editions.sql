-- Immutable revision attributes. Preserve original admission bytes, receipts,
-- V1 projections and grants. Only the domain request is unwrapped.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.knowledge_editions_v2 (
    run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL, context_key TEXT NOT NULL REFERENCES pipeline.tenant_context_ownership(context_key),
    edition JSONB, subject JSONB, PRIMARY KEY(run_id,instance)
);
ALTER TABLE pipeline.knowledge_editions_v2 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.knowledge_editions_v2 FROM PUBLIC;
CREATE TRIGGER immutable_edition BEFORE UPDATE OR DELETE ON pipeline.knowledge_editions_v2
    FOR EACH ROW EXECUTE FUNCTION kb.guard_knowledge_candidate_immutable_v1();

CREATE FUNCTION pipeline.knowledge_request_body_v2(b BYTEA)
RETURNS JSONB LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN d ? 'request' THEN
        CASE WHEN d->'request' ? 'material' THEN d#>'{request,material}' ELSE d->'request' END
        ELSE d END FROM (SELECT convert_from(b,'UTF8')::jsonb AS d) i
$$;
REVOKE ALL ON FUNCTION pipeline.knowledge_request_body_v2(BYTEA) FROM PUBLIC;

-- Missing and explicit null metadata have the same meaning. The revisioned
-- request envelope, not the presence of market/language, selects V2 admission.
CREATE FUNCTION pipeline.knowledge_edition_v2(b BYTEA)
RETURNS JSONB LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_strip_nulls(nullif(convert_from(b,'UTF8')::jsonb->'edition','null'::jsonb))
$$;
REVOKE ALL ON FUNCTION pipeline.knowledge_edition_v2(BYTEA) FROM PUBLIC;

CREATE FUNCTION pipeline.require_knowledge_edition_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,
    p_context TEXT,p_operation TEXT,p_owner TEXT,p_effect TEXT,p_schema TEXT)
RETURNS VOID LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE d JSONB:=convert_from(p_input,'UTF8')::jsonb;
    e JSONB:=pipeline.knowledge_edition_v2(p_input);s JSONB:=d->'subject'; op TEXT:=p_operation;
    v_material JSONB;v_origin TEXT; v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF NOT (d ? 'request') THEN
        PERFORM pipeline.require_site_architect_single_external_v1(
            p_run,p_parent_run,p_parent,p_input,p_instance,p_context,p_operation,p_owner,p_effect,p_schema);
        RETURN;
    END IF;
    IF p_operation IN ('evidence.supplied_pdf.import','evidence.supplied_office.import','evidence.authored_source.import') THEN
        v_origin:=CASE p_operation WHEN 'evidence.supplied_pdf.import' THEN 'pdf'
            WHEN 'evidence.supplied_office.import' THEN 'office' ELSE 'text' END;
        IF d#>>'{request,kind}' IS DISTINCT FROM v_origin
           OR jsonb_typeof(d#>'{request,material}') IS DISTINCT FROM 'object'
        THEN RAISE EXCEPTION 'Source mode mismatch' USING ERRCODE='AV001'; END IF;
        op:='evidence.authored_source.import';
    END IF;
    IF op NOT IN ('evidence.authored_source.import','evidence.source_policy.commit','knowledge.schema.commit',
        'knowledge.entities.commit','knowledge.candidate.commit','knowledge.research_question.commit','knowledge.verified.commit')
       OR p_effect IS DISTINCT FROM 'postgres.'||op OR p_owner IS DISTINCT FROM 'postgres_store'
       OR (e IS NOT NULL AND (
           jsonb_typeof(e) IS DISTINCT FROM 'object' OR e='{}'::jsonb
           OR e-'market'-'language'<>'{}'::jsonb
           OR (e ? 'market' AND (jsonb_typeof(e->'market') IS DISTINCT FROM 'string'
               OR e->>'market' COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'))
           OR (e ? 'language' AND (jsonb_typeof(e->'language') IS DISTINCT FROM 'string'
               OR e->>'language' COLLATE "C" !~ '^[a-z0-9][a-z0-9_-]{0,63}$'))))
    THEN RAISE EXCEPTION 'Knowledge edition denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,p_context,op,p_owner,p_effect,op||'.request',2,2);
    IF op='knowledge.research_question.commit' THEN
        IF s->>'kind'='candidate' THEN
            IF NOT EXISTS(SELECT 1 FROM kb.knowledge_candidate_revisions_v1 c
               WHERE c.context_key=p_context AND c.claim_key=s->>'claim_key' AND c.revision=(s->>'revision')::bigint)
            THEN RAISE EXCEPTION 'Unknown review candidate' USING ERRCODE='AV005'; END IF;
            IF EXISTS(SELECT FROM pipeline.knowledge_candidate_receipts_v1 r
                JOIN pipeline.knowledge_editions_v2 m USING(run_id,instance)
                WHERE r.context_key=p_context AND r.claim_key=s->>'claim_key'
                  AND r.revision=(s->>'revision')::bigint AND m.edition IS DISTINCT FROM e)
            THEN RAISE EXCEPTION 'Review candidate edition mismatch' USING ERRCODE='AV005'; END IF;
        ELSIF s->>'kind'='fragment' THEN
            v_material:=pipeline.resolve_knowledge_source_section_v1(p_context,v_tenant,d#>'{request,scope}',s->'source');
            IF NOT (coalesce(jsonb_typeof(v_material->'captured')='object',false)
                OR (jsonb_typeof(v_material->'authored')='object' AND s#>>'{source,section_id}' ~ '^(0|[1-9][0-9]{0,5})$'
                    AND EXISTS(SELECT FROM kb.authored_source_snapshots_v1 a WHERE a.context_key=p_context
                        AND 'authored:'||a.source_key=s#>>'{source,source_key}' AND a.snapshot_key=s#>>'{source,snapshot_ref}'
                        AND (a.summary->>'section_count')::int>(s#>>'{source,section_id}')::int))) IS TRUE
            THEN RAISE EXCEPTION 'Unknown source fragment' USING ERRCODE='AV005'; END IF;
        ELSIF s->>'kind' IS DISTINCT FROM 'question_only' THEN
            RAISE EXCEPTION 'Review subject required' USING ERRCODE='AV001';
        END IF;
    END IF;
    INSERT INTO pipeline.knowledge_editions_v2 VALUES(p_run,p_instance,p_context,e,s) ON CONFLICT DO NOTHING;
    IF NOT EXISTS(SELECT FROM pipeline.knowledge_editions_v2 m WHERE m.run_id=p_run AND m.instance=p_instance
        AND m.context_key=p_context AND m.edition IS NOT DISTINCT FROM e AND m.subject IS NOT DISTINCT FROM s)
    THEN RAISE EXCEPTION 'Edition replay conflict' USING ERRCODE='AV005'; END IF;
END;
$$;
REVOKE ALL ON FUNCTION pipeline.require_knowledge_edition_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,TEXT,TEXT,TEXT,TEXT) FROM PUBLIC;

-- A later, actually registered version requires a fresh editorial decision.
CREATE FUNCTION pipeline.knowledge_source_changed_v2(ctx TEXT,tenant TEXT,src JSONB)
RETURNS BOOLEAN LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN src->>'source_key' LIKE 'authored:%' THEN EXISTS(
        SELECT FROM kb.authored_source_snapshots_v1 a JOIN kb.authored_source_snapshots_v1 b
          ON a.context_key=b.context_key AND a.source_key=b.source_key
        WHERE a.context_key=ctx AND a.source_key=substring(src->>'source_key' FROM 10)
          AND a.snapshot_key=src->>'snapshot_ref' AND b.recorded_at>a.recorded_at)
    ELSE EXISTS(
        SELECT FROM pipeline.raw_source_registration_receipts_v1 a
        JOIN raw.pages p ON p.id=a.page_id AND p.tenant_id=tenant
        JOIN pipeline.raw_source_registration_receipts_v1 b ON b.context_key=a.context_key
          AND b.final_url=a.final_url AND b.tenant_id=tenant
        JOIN raw.pages newer ON newer.id=b.page_id AND newer.tenant_id=tenant
        WHERE a.tenant_id=tenant AND a.context_key=ctx AND a.final_url=src->>'source_key'
          AND format('pg-page:%s:%s',p.id,p.content_hash)=src->>'snapshot_ref'
          AND newer.snapshot_at>p.snapshot_at AND newer.content_hash<>p.content_hash) END
$$;
REVOKE ALL ON FUNCTION pipeline.knowledge_source_changed_v2(TEXT,TEXT,JSONB) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.knowledge_schema_request_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_operation TEXT,p_instance TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_scope JSONB;v_context TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_effect TEXT;v_schema TEXT;
BEGIN
    IF p_instance IS NULL OR octet_length(p_instance) NOT BETWEEN 1 AND 128
       OR p_operation IS NULL OR p_operation NOT IN ('knowledge.schema.commit','knowledge.schema.read')
       OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_parent IS NULL OR octet_length(p_parent) NOT BETWEEN 1 AND 8388608
    THEN RAISE EXCEPTION 'Knowledge schema request denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);
    v_scope:=CASE WHEN p_operation='knowledge.schema.commit' THEN v_req#>'{schema,scope}' ELSE v_req->'scope' END;
    v_context:='topic|'||(v_scope->>'site_key')||'|'||(v_scope->>'topic_key');
    IF v_tenant IS NULL OR v_scope->>'tenant_id' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership o
           WHERE o.context_key=v_context AND o.tenant_id=v_tenant)
    THEN RAISE EXCEPTION 'Knowledge schema scope denied' USING ERRCODE='AV001'; END IF;
    v_effect:='postgres.'||p_operation;
    v_schema:=CASE WHEN p_operation='knowledge.schema.commit' THEN 'knowledge.schema_commit_request'
        ELSE 'knowledge.schema_read_request' END;
    PERFORM pipeline.require_knowledge_edition_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,p_operation,
        'postgres_store',v_effect,v_schema);
    RETURN v_req;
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
BEGIN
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

CREATE OR REPLACE FUNCTION pipeline.import_authored_source_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,
    p_content_hash TEXT,p_section_count INTEGER)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_req JSONB;v_context TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
       OR p_content_hash IS NULL OR p_content_hash COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR p_section_count IS NULL OR p_section_count NOT BETWEEN 1 AND 65
    THEN RAISE EXCEPTION 'Authored source input denied' USING ERRCODE='AV001'; END IF;
    v_req:=pipeline.knowledge_request_body_v2(p_input);
    v_context:='topic|'||(v_req#>>'{scope,site_key}')||'|'||(v_req#>>'{scope,topic_key}');
    IF v_tenant IS NULL OR v_req#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR v_req ? 'source_key' OR v_req ? 'snapshot_key'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership WHERE context_key=v_context AND tenant_id=v_tenant)
       OR coalesce(v_req->>'origin','') NOT IN ('author_statement','customer_question','supplied_document')
       OR coalesce(v_req->>'permission','') NOT IN ('internal_research','reproduction_permitted')
       OR jsonb_typeof(v_req->'origin_reference') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'origin_reference') NOT BETWEEN 1 AND 512
       OR left(v_req->>'origin_reference',10)='media-pdf:'
       OR left(v_req->>'origin_reference',13)='media-office:'
       OR jsonb_typeof(v_req->'text') IS DISTINCT FROM 'string'
       OR octet_length(v_req->>'text') NOT BETWEEN 1 AND 262144
       OR btrim(v_req->>'text')=''
       OR jsonb_typeof(v_req->'observed_at_utc_seconds') IS DISTINCT FROM 'number'
       OR coalesce(v_req->>'observed_at_utc_seconds','') !~ '^[0-9]+$'
       OR (v_req->>'observed_at_utc_seconds')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Authored source scope or material denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_knowledge_edition_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,'evidence.authored_source.import',
        'postgres_store','postgres.evidence.authored_source.import','evidence.authored_source_import');
    RETURN pipeline.persist_authored_source_material_v1(
        p_run,p_instance,p_dispatch,p_input,v_context,v_req,p_content_hash,p_section_count);
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.import_supplied_material_v1(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_dispatch TEXT,p_instance TEXT,
    p_material JSONB,p_content_hash TEXT,p_section_count INTEGER,p_office BOOLEAN)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog SET row_security=off AS $$
DECLARE v_input JSONB;v_context TEXT;v_site TEXT;v_original JSONB;v_reference TEXT;
    v_tenant TEXT:=pipeline.current_session_tenant_v1();
    v_operation TEXT;v_schema TEXT;v_format TEXT;v_prefix TEXT;v_limit BIGINT;
BEGIN
    IF p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
       OR p_dispatch IS NULL OR p_dispatch !~ '^[0-9a-f]{64}$'
    THEN RAISE EXCEPTION 'Supplied document input denied' USING ERRCODE='AV001'; END IF;
    v_input:=pipeline.knowledge_request_body_v2(p_input);
    IF p_office THEN
        v_operation:='evidence.supplied_office.import';v_schema:='evidence.supplied_office_import';
        v_format:='unknown';v_limit:=16777216;
        IF coalesce(v_input->>'format','') NOT IN ('docx','xlsx')
        THEN RAISE EXCEPTION 'Office format denied' USING ERRCODE='AV001'; END IF;
        v_prefix:='media-office:'||(v_input->>'format')||':';
    ELSE
        v_operation:='evidence.supplied_pdf.import';v_schema:='evidence.supplied_pdf_import';
        v_format:='pdf';v_limit:=2097152;v_prefix:='media-pdf:';
    END IF;
    v_context:='topic|'||(v_input#>>'{scope,site_key}')||'|'||(v_input#>>'{scope,topic_key}');
    v_site:='site|'||(v_input#>>'{scope,site_key}');
    IF v_tenant IS NULL OR v_input#>>'{scope,tenant_id}' IS DISTINCT FROM v_tenant
       OR coalesce(v_context,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
            WHERE context_key=v_context AND tenant_id=v_tenant)
       OR NOT EXISTS(SELECT 1 FROM pipeline.tenant_context_ownership
            WHERE context_key=v_site AND tenant_id=v_tenant)
       OR jsonb_typeof(v_input) IS DISTINCT FROM 'object'
       OR (SELECT count(*) FROM jsonb_object_keys(v_input))<>(CASE WHEN p_office THEN 5 ELSE 4 END)
       OR coalesce(v_input->>'permission','') NOT IN ('internal_research','reproduction_permitted')
       OR jsonb_typeof(v_input->'observed_at_utc_seconds') IS DISTINCT FROM 'number'
       OR coalesce(v_input->>'observed_at_utc_seconds','') !~ '^[0-9]+$'
       OR (v_input->>'observed_at_utc_seconds')::numeric NOT BETWEEN 1 AND 9223372036854775807
    THEN RAISE EXCEPTION 'Supplied document scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_knowledge_edition_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,v_context,v_operation,
        'postgres_store','postgres.evidence.authored_source.import',v_schema);
    v_original:=pipeline.resolve_media_library_material_v1(v_input->'original',v_site,v_tenant);
    IF v_original->'reference' IS DISTINCT FROM v_input->'original'
       OR v_original#>>'{manifest,inspection,format}' IS DISTINCT FROM v_format
       OR coalesce(v_original#>>'{manifest,inspection,content_hash}','') !~ '^[0-9a-f]{64}$'
       OR coalesce(v_original#>>'{manifest,inspection,byte_length}','') !~ '^[0-9]+$'
       OR (v_original#>>'{manifest,inspection,byte_length}')::numeric NOT BETWEEN 1 AND v_limit
    THEN RAISE EXCEPTION 'Supplied document materialization denied' USING ERRCODE='AV003'; END IF;
    -- The same authorized function resolves the manifest before extraction.
    -- No state is written by this read phase and no arbitrary path is returned.
    IF p_material IS NULL THEN
        IF p_content_hash IS NOT NULL OR p_section_count IS NOT NULL
        THEN RAISE EXCEPTION 'Supplied document resolution arguments denied' USING ERRCODE='AV001'; END IF;
        RETURN v_original;
    END IF;
    v_reference:=v_prefix||(v_original#>>'{reference,run_id}')||':'||
        (v_original#>>'{reference,dispatch_key}')||':'||(v_original#>>'{manifest,inspection,content_hash}');
    IF p_material IS DISTINCT FROM jsonb_build_object(
            'scope',v_input->'scope','origin','supplied_document','origin_reference',v_reference,
            'permission',v_input->'permission','observed_at_utc_seconds',v_input->'observed_at_utc_seconds',
            'text',p_material->'text')
       OR jsonb_typeof(p_material->'text') IS DISTINCT FROM 'string'
       OR octet_length(p_material->>'text') NOT BETWEEN 1 AND 262144
       OR btrim(p_material->>'text')=''
       OR p_content_hash IS NULL OR p_content_hash COLLATE "C" !~ '^[0-9a-f]{64}$'
       OR p_section_count IS NULL OR p_section_count NOT BETWEEN 1 AND 65
    THEN RAISE EXCEPTION 'Supplied document extraction receipt differs from original' USING ERRCODE='AV003'; END IF;
    RETURN pipeline.persist_authored_source_material_v1(
        p_run,p_instance,p_dispatch,p_input,v_context,p_material,p_content_hash,p_section_count);
END;
$$;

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
                  AND r.context_key=v_context AND r.final_url=v_key
                  AND pipeline.site_architect_policy_context_matches_v1(b.context_key,r.context_key,v_tenant))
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
BEGIN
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
    v_basis:=pipeline.resolve_knowledge_candidate_basis_v1(v_context,v_tenant,v_req);
    IF p_write AND v_old.run_id IS NULL THEN
        IF v_basis->'schema'='null'::jsonb OR v_basis->'dictionary'='null'::jsonb
           OR (v_basis->'authored'='null'::jsonb AND v_basis->'captured'='null'::jsonb)
           OR v_basis#>'{dictionary,schema_revision}' IS DISTINCT FROM to_jsonb(v_schema_revision)
        THEN RAISE EXCEPTION 'Candidate reference missing' USING ERRCODE='AV003'; END IF;
        INSERT INTO kb.knowledge_candidate_revisions_v1
            (context_key,claim_key,revision,schema_key,schema_revision,dictionary_revision,candidate_doc)
            VALUES(v_context,v_claim_key,v_revision,v_schema_key,v_schema_revision,v_dict_revision,v_req);
        INSERT INTO pipeline.knowledge_candidate_receipts_v1
            VALUES(p_run,p_instance,p_dispatch,v_sha,v_context,v_claim_key,v_revision);
        v_old.run_id:=p_run;
    END IF;
    RETURN v_basis || jsonb_build_object('committed',v_old.run_id IS NOT NULL);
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
                pipeline.knowledge_source_changed_v2(v_context,v_tenant,v_current_candidate#>'{claim,evidence,source}')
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
    v_req:=pipeline.knowledge_request_body_v2(p_input);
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
    PERFORM pipeline.require_knowledge_edition_v2(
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
        IF v_previous.revision IS NOT NULL AND EXISTS(
            SELECT FROM pipeline.knowledge_editions_v2 e
            WHERE e.run_id=v_previous.run_id AND e.instance=v_previous.instance
            AND (e.subject IS DISTINCT FROM convert_from(p_input,'UTF8')::jsonb->'subject'
                 OR e.edition IS DISTINCT FROM pipeline.knowledge_edition_v2(p_input)))
        THEN RAISE EXCEPTION 'Review subject changed' USING ERRCODE='AV005'; END IF;
        IF v_state='open' THEN
            SELECT q.* INTO v_row FROM kb.research_question_revisions_v1 q
                WHERE q.context_key=v_context AND q.question_key<>v_key
                  AND (SELECT e.subject FROM pipeline.knowledge_editions_v2 e
                       WHERE e.run_id=q.run_id AND e.instance=q.instance)
                      IS NOT DISTINCT FROM convert_from(p_input,'UTF8')::jsonb->'subject'
                  AND (SELECT e.edition FROM pipeline.knowledge_editions_v2 e
                       WHERE e.run_id=q.run_id AND e.instance=q.instance)
                      IS NOT DISTINCT FROM pipeline.knowledge_edition_v2(p_input)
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

COMMIT;
