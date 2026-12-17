-- Grow only verified knowledge windows. Freeze one extra row so an
-- oversized selection is rejected before minting the reference. Keep the
-- byte, concurrency and lifetime caps and existing grants unchanged.
BEGIN;
SET LOCAL lock_timeout='5s';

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
                AND c.edition_key=e.subject_edition_key
                  AND c.revision>(e.subject->>'revision')::bigint))
        FROM kb.research_question_revisions_v1 q
        LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
        LEFT JOIN LATERAL (SELECT de.decision_doc FROM kb.candidate_expert_decisions_v1 de
            WHERE de.context_key=ctx AND de.claim_key=e.subject->>'claim_key'
                AND de.edition_key=e.subject_edition_key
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
            SELECT v.*,max(v.revision) OVER(PARTITION BY v.claim_key,v.edition_key) AS latest
            FROM kb.verified_knowledge_revisions_v1 v
            WHERE v.context_key=ctx AND v.commit_doc->'scope'=sc
              AND (req->>'claim_key' IS NULL OR v.claim_key=req->>'claim_key')
              AND (req->>'as_of_utc_seconds' IS NULL OR
                floor(extract(epoch FROM v.recorded_at))<=(req->>'as_of_utc_seconds')::bigint)
        )
        SELECT sid,row_number() OVER(ORDER BY k.claim_key COLLATE "C",k.edition_key,k.revision)-1,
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
                k.candidate_edition_key<>k.edition_key OR k.policy_edition_key<>coalesce(e.edition,'{}'::jsonb)
                OR (pipeline.source_policy_at_edition_v2(ctx,k.source_kind,k.source_key,e.edition)
                    #>>'{policy,revision}')::bigint IS DISTINCT FROM k.source_policy_revision))
        FROM versions k LEFT JOIN pipeline.knowledge_editions_v2 e USING(run_id,instance)
        LEFT JOIN kb.knowledge_candidate_revisions_v1 c ON c.context_key=ctx AND c.claim_key=k.claim_key
            AND c.edition_key=k.candidate_edition_key
            AND c.revision=k.candidate_revision
        LEFT JOIN kb.candidate_expert_decisions_v1 d ON d.context_key=ctx AND d.claim_key=k.claim_key
            AND d.edition_key=k.candidate_edition_key
            AND d.candidate_revision=k.candidate_revision AND d.decision_revision=k.decision_revision
        WHERE ((req->>'include_history')::boolean OR k.latest=k.revision)
          AND (sel#>'{window,edition}' IS NULL OR e.edition=sel#>'{window,edition}')
          AND (sel->'subject' IS NULL OR c.candidate_doc#>'{claim,subject}'=req->'subject')
          AND (req->>'predicate_key' IS NULL OR c.candidate_doc#>>'{claim,predicate_key}'=req->>'predicate_key')
        ORDER BY k.claim_key COLLATE "C",k.edition_key,k.revision LIMIT 12289;
    END IF;
END;
$$;

CREATE OR REPLACE FUNCTION pipeline.freeze_verified_review_v2(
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
        ORDER BY k.claim_key COLLATE "C" LIMIT 12289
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
            -- live payloads, each limited to 12,288 verified rows and 16 MiB of JSON.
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
            IF n>(CASE WHEN p_operation='knowledge.verified.search' THEN 12288 ELSE 10000 END) OR payload_bytes>16777216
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
