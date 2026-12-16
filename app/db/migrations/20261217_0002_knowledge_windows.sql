-- Durable, scope-bound windows over a single statement snapshot. Freeze the
-- exact records (including decisions and source status), not just an offset.
BEGIN;
SET LOCAL lock_timeout='5s';

CREATE TABLE pipeline.knowledge_windows_v2 (
    id UUID PRIMARY KEY, run_id UUID NOT NULL REFERENCES pipeline.operation_dag_business_runs_v1(run_id),
    instance TEXT NOT NULL, tenant_id TEXT NOT NULL, context_key TEXT NOT NULL, operation TEXT NOT NULL,
    selection JSONB NOT NULL, assessed_at BIGINT NOT NULL, reference JSONB NOT NULL,
    UNIQUE(run_id,instance)
);
CREATE TABLE pipeline.knowledge_window_items_v2 (
    id UUID NOT NULL REFERENCES pipeline.knowledge_windows_v2(id) DEFERRABLE INITIALLY DEFERRED,
    position BIGINT NOT NULL, item JSONB NOT NULL, PRIMARY KEY(id,position)
);
ALTER TABLE pipeline.knowledge_windows_v2 ENABLE ROW LEVEL SECURITY;
ALTER TABLE pipeline.knowledge_window_items_v2 ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON pipeline.knowledge_windows_v2,pipeline.knowledge_window_items_v2 FROM PUBLIC;
CREATE INDEX knowledge_window_retention ON pipeline.knowledge_windows_v2(tenant_id,assessed_at);
-- Expiration discards only the temporary payload. Keep the small reference
-- as a tombstone so retry of the original run cannot create a new snapshot.
CREATE FUNCTION pipeline.prune_knowledge_window_items_v2(p_tenant TEXT,p_stamp BIGINT)
RETURNS VOID LANGUAGE sql SET search_path=pg_catalog AS $$
    DELETE FROM pipeline.knowledge_window_items_v2 i USING (
        SELECT w.id FROM pipeline.knowledge_windows_v2 w
        WHERE w.tenant_id=p_tenant AND w.assessed_at<=p_stamp-86400
          AND EXISTS(SELECT FROM pipeline.knowledge_window_items_v2 x WHERE x.id=w.id)
        ORDER BY w.assessed_at,w.id LIMIT 32
    ) expired WHERE i.id=expired.id
$$;
REVOKE ALL ON FUNCTION pipeline.prune_knowledge_window_items_v2(TEXT,BIGINT) FROM PUBLIC;

CREATE FUNCTION pipeline.read_knowledge_window_v2(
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
                        END)
                FROM jsonb_array_elements(pipeline.source_catalog_with_policies_v1(ctx,items))
                    WITH ORDINALITY AS x(item,ord)
                LEFT JOIN LATERAL (
                    SELECT m.edition,min(a.observed_at_utc_seconds) AS first_observed,
                        max(a.observed_at_utc_seconds) AS latest_observed,
                        count(DISTINCT a.observed_at_utc_seconds) AS observation_count,
                        floor(extract(epoch FROM min(a.recorded_at)))::bigint AS first_recorded
                    FROM pipeline.authored_source_receipts_v1 a
                    JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=a.run_id
                    LEFT JOIN pipeline.knowledge_editions_v2 m ON m.run_id=a.run_id AND m.instance=a.instance
                    WHERE a.context_key=ctx AND b.tenant_id=tenant
                      AND a.source_key=x.item#>>'{summary,source_key}'
                      AND a.snapshot_key=x.item#>>'{summary,snapshot_key}'
                    GROUP BY m.edition
                ) e ON true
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
                    'source_changed',coalesce(pipeline.knowledge_source_changed_v2(ctx,tenant,
                        c.candidate_doc#>'{claim,evidence,source}'),false),
                    'policy_changed',EXISTS(SELECT FROM kb.source_policy_revisions_v1 p
                        WHERE p.context_key=ctx AND p.source_kind=k.source_kind AND p.source_key=k.source_key
                          AND p.revision>k.source_policy_revision))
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
    ELSE
        SELECT coalesce(jsonb_agg(page.item ORDER BY page.position),'[]'::jsonb) INTO items
        FROM (SELECT i.item,i.position FROM pipeline.knowledge_window_items_v2 i
              WHERE i.id=frozen.id AND i.position>=first_row ORDER BY i.position LIMIT page_size) page;
    END IF;
    RETURN jsonb_build_object('snapshot',ref,'assessed_at',frozen.assessed_at,'expired',expired,'rows',items);
END;
$$;
REVOKE ALL ON FUNCTION pipeline.read_knowledge_window_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT) FROM PUBLIC;
COMMIT;
