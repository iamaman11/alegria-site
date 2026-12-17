-- A compact, scoped projection of the latest verified facts. Only the
-- existing authorized read function can create or resolve a review window.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE FUNCTION pipeline.freeze_verified_review_v2(
    sid UUID,ctx TEXT,tenant TEXT,req JSONB,sel JSONB)
-- This is a whole-edition read. Avoid quadratic nested scans immediately
-- after a bulk load with stale statistics. The setting is local to this function.
RETURNS VOID LANGUAGE plpgsql SET search_path=pg_catalog SET enable_nestloop=off AS $$
DECLARE ed JSONB:=sel#>'{window,edition}'; sc JSONB:=req#>'{window,scope}';
BEGIN
    -- Rank before filtering withdrawals. A revoked fact must never
    -- resurrect an older confirmation. Keep mismatched revisions visible
    -- to the typed validator instead of silently excluding them.
    INSERT INTO pipeline.knowledge_window_items_v2(id,position,item)
    WITH latest AS (
        SELECT DISTINCT ON (claim_key) *
        FROM kb.verified_knowledge_revisions_v1
        WHERE context_key=ctx AND edition_key=ed AND commit_doc->'scope'=sc
        ORDER BY claim_key,revision DESC
    ), facts AS MATERIALIZED (
        SELECT k.claim_key,k.revision,k.candidate_revision,k.source_policy_revision,k.policy_edition_key,
            k.source_kind,k.source_key,c.candidate_doc->'claim' AS claim,
            c.candidate_doc#>'{claim,evidence,source}' AS src
        FROM latest k
        LEFT JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=ctx AND c.claim_key=k.claim_key
            AND c.edition_key=k.candidate_edition_key AND c.edition_key=ed AND c.schema_edition_key=ed
            AND c.revision=k.candidate_revision
        WHERE k.commit_doc#>>'{change,kind}' IS DISTINCT FROM 'revoke'
          AND (c.schema_key IS NULL OR c.schema_key=sel#>>'{review,schema_key}')
        ORDER BY k.claim_key COLLATE "C" LIMIT 10001
    ), status AS MATERIALIZED (
        -- Repeated citations share a policy and a source version. Evaluate
        -- those lookups once per distinct identity in the statement snapshot.
        SELECT src,source_kind,source_key,
            pipeline.source_policy_at_edition_v2(ctx,source_kind,source_key,ed) AS policy,
            pipeline.knowledge_source_changed_for_edition_v2(ctx,tenant,src,ed) AS changed
        FROM (SELECT DISTINCT src,source_kind,source_key FROM facts) identities
    )
    SELECT sid,row_number() OVER (ORDER BY f.claim_key COLLATE "C")-1,
        jsonb_build_object('claim',f.claim,'revision',f.revision,'candidate_revision',f.candidate_revision,
            'stale',f.policy_edition_key IS DISTINCT FROM ed OR s.changed IS DISTINCT FROM false
                OR s.policy#>>'{policy,status}' IS DISTINCT FROM 'enabled'
                OR (s.policy#>>'{policy,revision}')::bigint IS DISTINCT FROM f.source_policy_revision
                OR f.src->>'source_key' IS DISTINCT FROM
                    CASE WHEN f.source_kind='authored' THEN 'authored:'||f.source_key ELSE f.source_key END)
    FROM facts f LEFT JOIN status s USING(src,source_kind,source_key);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.freeze_verified_review_v2(UUID,TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

CREATE FUNCTION pipeline.verified_review_material_v2(
    sid UUID,ctx TEXT,tenant TEXT,sc JSONB,sel JSONB)
RETURNS JSONB LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE
    schema_doc JSONB; src JSONB; material JSONB; sources JSONB[]:='{}';
    bytes BIGINT:=0; items JSONB;
BEGIN
    PERFORM pipeline.check_knowledge_window_v2(sid);
    SELECT s.schema_doc INTO schema_doc FROM kb.knowledge_schema_revisions_v1 s
    WHERE s.context_key=ctx AND s.edition_key=sel#>'{window,edition}'
      AND s.schema_key=sel#>>'{review,schema_key}' AND s.revision=(sel#>>'{review,schema_revision}')::bigint;
    IF schema_doc IS NULL THEN RAISE EXCEPTION 'Missing review schema' USING ERRCODE='AV005'; END IF;
    -- Resolve each distinct cited section once. Only server-stored
    -- identities are used. The native reader checks quote, range and hash.
    FOR src IN SELECT DISTINCT item#>'{claim,evidence,source}'
        FROM pipeline.knowledge_window_items_v2 WHERE id=sid ORDER BY 1
    LOOP
        material:=pipeline.resolve_knowledge_source_section_v1(ctx,tenant,sc,src);
        IF material IS NULL THEN RAISE EXCEPTION 'Missing review source' USING ERRCODE='AV005'; END IF;
        bytes:=bytes+octet_length(material::text);
        IF bytes>16777216 THEN RAISE EXCEPTION 'Review sources too large' USING ERRCODE='AV004'; END IF;
        sources:=array_append(sources,jsonb_build_object('source',src,'material',material));
    END LOOP;
    SELECT coalesce(jsonb_agg(item ORDER BY position),'[]'::jsonb) INTO items
    FROM pipeline.knowledge_window_items_v2 WHERE id=sid;
    RETURN jsonb_build_object('schema',schema_doc,'sources',sources,'claims',items);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.verified_review_material_v2(UUID,TEXT,TEXT,JSONB,JSONB) FROM PUBLIC;

CREATE OR REPLACE FUNCTION pipeline.read_knowledge_window_v2(
    p_run UUID,p_parent_run TEXT,p_parent BYTEA,p_input BYTEA,p_instance TEXT,p_operation TEXT)
RETURNS JSONB LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET row_security=off AS $$
DECLARE tenant TEXT:=pipeline.current_session_tenant_v1();ctx TEXT;
    req JSONB;w JSONB;sc JSONB;sel JSONB;ref JSONB;frozen pipeline.knowledge_windows_v2%ROWTYPE;
    sid UUID; first_row BIGINT; page_size INTEGER; stamp BIGINT:=floor(extract(epoch FROM statement_timestamp()))::bigint;
    n BIGINT; payload_bytes BIGINT; checksum TEXT; items JSONB;expired BOOLEAN;
BEGIN
    IF tenant IS NULL OR p_operation IS NULL OR p_operation NOT IN
        ('evidence.sources.read','knowledge.verified.search','knowledge.research_questions.query')
        OR p_input IS NULL OR octet_length(p_input) NOT BETWEEN 1 AND 524288
    THEN RAISE EXCEPTION 'Invalid window request' USING ERRCODE='AV001'; END IF;
    req:=convert_from(p_input,'UTF8')::jsonb;w:=req->'window';sc:=w->'scope';
    ctx:='topic|'||(sc->>'site_key')||'|'||(sc->>'topic_key');
    first_row:=(w->>'offset')::bigint;page_size:=(w->>'limit')::int;
    IF sc->>'tenant_id' IS DISTINCT FROM tenant OR first_row IS NULL OR first_row<0
       OR page_size IS NULL OR page_size NOT BETWEEN 1 AND 16
       OR coalesce(ctx,'') COLLATE "C" !~ '^topic[|][a-z0-9][a-z0-9_-]{0,63}[|][a-z0-9][a-z0-9_-]{0,63}$'
       OR NOT EXISTS(SELECT FROM pipeline.tenant_context_ownership o WHERE o.context_key=ctx AND o.tenant_id=tenant)
    THEN RAISE EXCEPTION 'Window scope denied' USING ERRCODE='AV001'; END IF;
    PERFORM pipeline.require_site_architect_single_external_v2(
        p_run,p_parent_run,p_parent,p_input,p_instance,ctx,p_operation,'postgres_store',
        'postgres.'||p_operation,p_operation||'.request',2,2);
    sel:=jsonb_strip_nulls(req #- '{window,snapshot}' #- '{window,offset}' #- '{window,limit}');
    -- Pre-upgrade evidence/fact windows may have embedded a different
    -- edition's policy. Require a fresh read instead of mixing generations.
    IF p_operation IN ('evidence.sources.read','knowledge.verified.search') THEN
        sel:=sel||jsonb_build_object('edition_policy_version',2);
    END IF;
    IF sel ? 'review' THEN
        IF p_operation<>'knowledge.verified.search' OR first_row<>0 OR page_size<>1
           OR sel#>'{window,edition}' IS NULL OR sel->'include_history' IS DISTINCT FROM 'false'::jsonb
           OR sel ?| ARRAY['claim_key','subject','predicate_key','as_of_utc_seconds']
           OR (coalesce((sel#>>'{review,pair_offset}')::bigint,0)<>0 AND w->>'snapshot' IS NULL)
        THEN RAISE EXCEPTION 'Invalid review scope' USING ERRCODE='AV001'; END IF;
        sel:=sel #- '{review,pair_offset}';
    END IF;
    ref:=nullif(w->'snapshot','null'::jsonb);
    IF ref IS NULL THEN
        IF first_row<>0 THEN RAISE EXCEPTION 'Snapshot required' USING ERRCODE='AV005'; END IF;
        PERFORM pg_advisory_xact_lock(hashtextextended('window|'||p_run::text||'|'||p_instance,0));
        SELECT * INTO frozen FROM pipeline.knowledge_windows_v2 WHERE run_id=p_run AND instance=p_instance;
        IF NOT FOUND THEN
            -- Serialize allocation only for the admitted tenant. At most 32
            -- live payloads, each limited to 10,000 rows and 16 MiB of JSON.
            PERFORM pg_advisory_xact_lock(hashtextextended('knowledge-window-tenant|'||tenant,0));
            PERFORM pipeline.prune_knowledge_window_items_v2(tenant,stamp);
            IF (SELECT count(*) FROM pipeline.knowledge_windows_v2 w
                WHERE w.tenant_id=tenant AND w.assessed_at>stamp-86400)>=32
            THEN RAISE EXCEPTION 'Knowledge window capacity exceeded' USING ERRCODE='AV004'; END IF;
            sid:=gen_random_uuid();
            IF sel ? 'review' THEN
                PERFORM pipeline.freeze_verified_review_v2(sid,ctx,tenant,req,sel);
            ELSE
                PERFORM pipeline.freeze_knowledge_rows_v2(sid,ctx,tenant,p_operation,req,sel);
            END IF;
            SELECT count(*),coalesce(sum(octet_length(item::text)),0)
                INTO n,payload_bytes FROM pipeline.knowledge_window_items_v2 WHERE id=sid;
            IF n>10000 OR payload_bytes>16777216
            THEN RAISE EXCEPTION 'Knowledge window result too large; narrow selection' USING ERRCODE='AV004'; END IF;
            SELECT encode(public.digest(sel::text||'|'||p_operation||'|'||coalesce(
                string_agg(encode(public.digest(item::text,'sha256'),'hex'),'' ORDER BY position),''),'sha256'),'hex')
                INTO checksum FROM pipeline.knowledge_window_items_v2 WHERE id=sid;
            ref:=jsonb_build_object('scope',sc,'snapshot_id',sid,'count',n,'sha256',checksum,'expires_at',stamp+86400);
            INSERT INTO pipeline.knowledge_windows_v2 VALUES(sid,p_run,p_instance,tenant,ctx,p_operation,sel,stamp,ref)
                RETURNING * INTO frozen;
        ELSE ref:=frozen.reference;END IF;
    ELSE
        SELECT * INTO frozen FROM pipeline.knowledge_windows_v2 WHERE id=(ref->>'snapshot_id')::uuid;
    END IF;
    IF frozen.reference IS DISTINCT FROM ref OR frozen.tenant_id IS DISTINCT FROM tenant
       OR frozen.context_key IS DISTINCT FROM ctx OR frozen.operation IS DISTINCT FROM p_operation
       OR frozen.selection IS DISTINCT FROM sel OR first_row>(ref->>'count')::bigint
    THEN RAISE EXCEPTION 'Unknown or altered read boundary' USING ERRCODE='AV005'; END IF;
    expired:=(ref->>'expires_at')::bigint<=stamp;
    IF expired THEN
        DELETE FROM pipeline.knowledge_window_items_v2 WHERE id=frozen.id;
        items:='[]'::jsonb;
    ELSIF sel ? 'review' THEN
        RETURN jsonb_build_object('snapshot',ref,'assessed_at',frozen.assessed_at,'expired',false,
            'rows','[]'::jsonb,'review',pipeline.verified_review_material_v2(frozen.id,ctx,tenant,sc,sel));
    ELSE
        items:=pipeline.frozen_knowledge_page_v2(frozen.id,first_row,page_size,(ref->>'count')::bigint);
    END IF;
    RETURN jsonb_build_object('snapshot',ref,'assessed_at',frozen.assessed_at,'expired',expired,'rows',items);
END;
$$;

COMMIT;
