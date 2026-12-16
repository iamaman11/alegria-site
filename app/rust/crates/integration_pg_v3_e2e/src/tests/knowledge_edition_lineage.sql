-- Exercise the immutable receipt joins, including legacy writes that have
-- no entry in knowledge_editions_v2. Run inside a rolled-back transaction.
CREATE ROLE edition_test_issuer NOLOGIN;
GRANT USAGE ON SCHEMA pipeline TO edition_test_issuer;
GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO edition_test_issuer;
GRANT EXECUTE ON FUNCTION pipeline.current_session_tenant_v1() TO edition_test_issuer;
INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES('edition_test_issuer','edition_test');
INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES('topic|edition_test|rates','edition_test');
SET LOCAL SESSION AUTHORIZATION edition_test_issuer;
INSERT INTO pipeline.operation_dag_business_runs_v1
    (run_id,tenant_id,context_key,parent_workflow_id,plan_hash,expires_at)
    SELECT id,'edition_test','topic|edition_test|rates','alegria-operation-dag-v2-'||id,
        repeat('0',64),now()+interval '1 hour'
    FROM (SELECT gen_random_uuid() AS id FROM generate_series(1,5)) runs;
RESET SESSION AUTHORIZATION;

DO $$
DECLARE
    ctx TEXT:='topic|edition_test|rates';
    tenant TEXT:='edition_test';
    schema_doc JSONB:='{"schema_key":"rates","revision":1,
        "scope":{"tenant_id":"edition_test","site_key":"edition_test","topic_key":"rates"}}';
    ch JSONB:='{"market":"ch","language":"de"}';
    de JSONB:='{"market":"de","language":"de"}';
    fr JSONB:='{"market":"ch","language":"fr"}';
    editions JSONB[]:=ARRAY[NULL,ch,de,fr,ch];
    run_key UUID; sha TEXT; ed JSONB; found_policy JSONB; result JSONB;
    source JSONB:='{"source_key":"authored:guide","snapshot_ref":"same","section_id":"0"}';
    candidate JSONB:=jsonb_build_object('dictionary_revision',1,'expected_revision',0,
        'claim',jsonb_build_object('scope',schema_doc->'scope','schema_key','rates','schema_revision',1,
            'claim_key','limit','evidence',jsonb_build_object('source',source)));
    operation TEXT;input_doc JSONB;
    sid UUID; selection JSONB;
BEGIN
    INSERT INTO kb.authored_source_snapshots_v1(context_key,source_key,snapshot_key,material,summary)
        VALUES(ctx,'guide','same','{"observed_at_utc_seconds":101}','{"source_key":"guide","snapshot_key":"same","scope":{"tenant_id":"edition_test"}}'),
              (ctx,'guide','next','{"observed_at_utc_seconds":100}','{}');
    FOR i IN 1..5 LOOP
        SELECT run_id INTO run_key FROM pipeline.operation_dag_business_runs_v1
            WHERE context_key=ctx ORDER BY run_id OFFSET i-1 LIMIT 1;
        sha:=encode(public.digest(run_key::text,'sha256'),'hex');ed:=editions[i];
        IF ed IS NOT NULL THEN
            INSERT INTO pipeline.knowledge_editions_v2 VALUES(run_key,'test',ctx,ed,NULL);
        END IF;
        INSERT INTO kb.source_policy_revisions_v1
            (context_key,source_kind,source_key,revision,policy_doc,recorded_by)
            VALUES(ctx,'authored','guide',i,jsonb_build_object('revision',i),'editor');
        INSERT INTO pipeline.source_policy_receipts_v1
            (run_id,instance,dispatch_key,input_sha256,context_key,source_kind,source_key,revision)
            VALUES(run_key,'test',sha,sha,ctx,'authored','guide',i);
        INSERT INTO pipeline.authored_source_receipts_v1
            (run_id,instance,dispatch_key,input_sha256,context_key,source_key,snapshot_key,
             observed_at_utc_seconds,recorded_at)
            VALUES(run_key,'test',sha,sha,ctx,'guide','same',100+i,now()-interval '1 hour');
        IF i=3 THEN
            -- Later registration with an earlier declared date, only in DE.
            INSERT INTO pipeline.knowledge_editions_v2 VALUES(run_key,'later',ctx,de,NULL);
            INSERT INTO pipeline.authored_source_receipts_v1
                (run_id,instance,dispatch_key,input_sha256,context_key,source_key,snapshot_key,observed_at_utc_seconds)
                VALUES(run_key,'later',repeat('a',64),sha,ctx,'guide','next',100);
        END IF;
        IF i=2 THEN
            INSERT INTO kb.knowledge_schema_revisions_v1(context_key,schema_key,revision,schema_doc)
                VALUES(ctx,'rates',1,schema_doc);
            INSERT INTO pipeline.knowledge_schema_commit_receipts_v1
                (run_id,instance,dispatch_key,input_sha256,context_key,schema_key,revision)
                VALUES(run_key,'test',sha,sha,ctx,'rates',1);
            INSERT INTO kb.knowledge_entity_dictionary_revisions_v1
                (context_key,schema_key,schema_revision,revision,dictionary) VALUES(ctx,'rates',1,1,
                    schema_doc||'{"schema_revision":1,"entities":[],"relations":[]}'::jsonb);
            INSERT INTO pipeline.knowledge_entity_dictionary_receipts_v1
                (run_id,instance,dispatch_key,input_sha256,context_key,schema_key,revision)
                VALUES(run_key,'test',sha,sha,ctx,'rates',1);
            INSERT INTO kb.knowledge_candidate_revisions_v1
                (context_key,claim_key,revision,schema_key,schema_revision,dictionary_revision,candidate_doc)
                VALUES(ctx,'limit',1,'rates',1,1,candidate);
            INSERT INTO pipeline.knowledge_candidate_receipts_v1
                (run_id,instance,dispatch_key,input_sha256,context_key,claim_key,revision)
                VALUES(run_key,'test',sha,sha,ctx,'limit',1);
            INSERT INTO kb.candidate_expert_decisions_v1
                (context_key,claim_key,candidate_revision,decision_revision,decision_doc,
                    recorded_by,run_id,instance,dispatch_key,input_sha256)
                VALUES(ctx,'limit',1,1,'{"conclusion":"confirm"}','editor',run_key,'test',sha,sha);
            INSERT INTO kb.verified_knowledge_revisions_v1
                (context_key,claim_key,revision,commit_doc,basis_doc,candidate_revision,decision_revision,
                    source_kind,source_key,source_policy_revision,recorded_by,run_id,instance,dispatch_key,input_sha256)
                VALUES(ctx,'limit',1,jsonb_build_object('scope',schema_doc->'scope','change',
                    jsonb_build_object('kind','confirm')),'{}',1,1,'authored','guide',2,'editor',run_key,'test',sha,sha);
        END IF;
    END LOOP;
    FOR i IN 1..4 LOOP
        ed:=editions[i];
        found_policy:=pipeline.source_policy_at_edition_v2(ctx,'authored','guide',ed);
        IF (found_policy#>>'{policy,revision}')::int IS DISTINCT FROM (CASE WHEN i=2 THEN 5 ELSE i END)
           OR pipeline.knowledge_source_changed_for_edition_v2(ctx,tenant,source,ed) IS DISTINCT FROM (i=3)
        THEN RAISE EXCEPTION 'Wrong policy or invalidation for %', ed; END IF;
    END LOOP;
    IF pipeline.source_policy_at_edition_v2(ctx,'authored','guide',ch,3) IS NOT NULL
       OR pipeline.source_policy_at_edition_v2(ctx,'authored','guide','{"market":"ch"}') IS NOT NULL
       OR pipeline.source_policy_at_edition_v2(ctx,'authored','guide',ch,2)#>>'{policy,revision}' IS DISTINCT FROM '2'
       OR pipeline.source_catalog_with_policies_v1(ctx,
          '[{"kind":"authored","summary":{"source_key":"guide"}}]')#>>'{0,policy,policy,revision}' IS DISTINCT FROM '1'
    THEN RAISE EXCEPTION 'Unexpected fallback or exact policy selection'; END IF;
    result:=pipeline.resolve_knowledge_admissibility_v1(ctx,tenant,'limit');
    IF result#>>'{policy,policy,revision}' IS DISTINCT FROM '5'
       OR result#>>'{basis,observed_at_utc_seconds}' IS DISTINCT FROM '102'
       OR result#>>'{basis,authored,observed_at_utc_seconds}' IS DISTINCT FROM '102'
       OR result->>'candidate_receipt_valid' IS DISTINCT FROM 'true'
    THEN RAISE EXCEPTION 'Admission crossed edition boundaries: %',result; END IF;
    result:=pipeline.resolve_verified_knowledge_read_v1(ctx,tenant,'limit','current',NULL);
    IF result#>>'{policy,policy,revision}' IS DISTINCT FROM '2'
       OR result#>>'{current_admission,policy,policy,revision}' IS DISTINCT FROM '5'
       OR result#>>'{basis,authored,observed_at_utc_seconds}' IS DISTINCT FROM '102'
    THEN RAISE EXCEPTION 'Verified read mixed historical and current policy'; END IF;
    input_doc:='{"policy":{"source":{"kind":"authored","key":"guide"}}}';
    PERFORM pipeline.check_knowledge_lineage_v2(ctx,tenant,'evidence.source_policy.commit',input_doc,ch);
    BEGIN
        PERFORM pipeline.check_knowledge_lineage_v2(ctx,tenant,'evidence.source_policy.commit',input_doc,
            '{"market":"ch","language":"it"}');
        RAISE EXCEPTION 'Accepted a policy for an unobserved edition';
    EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
    END;
    -- Exercise the same projection queries as E06 and K12. Rows are
    -- materialized before metadata, as in the actual deferred-FK writer.
    selection:=jsonb_build_object('window',jsonb_build_object('scope',schema_doc->'scope'),
        'source_key','authored:guide','snapshot_ref','same');
    sid:=gen_random_uuid();
    PERFORM pipeline.freeze_knowledge_rows_v2(sid,ctx,tenant,'evidence.sources.read',selection,selection);
    IF (SELECT count(*) FROM pipeline.knowledge_window_items_v2 WHERE id=sid)<>4
       OR (SELECT item#>>'{source,policy,policy,revision}' FROM pipeline.knowledge_window_items_v2
            WHERE id=sid AND item->'edition'=ch) IS DISTINCT FROM '5'
       OR (SELECT item#>>'{source,observation_count}' FROM pipeline.knowledge_window_items_v2
            WHERE id=sid AND item->'edition'=ch) IS DISTINCT FROM '2'
       OR pipeline.frozen_knowledge_page_v2(sid,0,2,4)#>>'{0,source,policy,policy,revision}' IS DISTINCT FROM '1'
    THEN RAISE EXCEPTION 'Source catalog lost an edition or merged receipts'; END IF;
    INSERT INTO pipeline.knowledge_windows_v2 VALUES(sid,run_key,'catalog',tenant,ctx,
        'evidence.sources.read',selection,1,'{}');
    DELETE FROM pipeline.knowledge_window_items_v2 WHERE id=sid AND position=1;
    BEGIN
        PERFORM pipeline.frozen_knowledge_page_v2(sid,0,2,4);
        RAISE EXCEPTION 'A later row silently replaced a missing row';
    EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
    END;
    PERFORM pipeline.prune_knowledge_window_items_v2(tenant,86402);
    IF EXISTS(SELECT FROM pipeline.knowledge_window_items_v2 WHERE id=sid)
       OR NOT EXISTS(SELECT FROM pipeline.knowledge_windows_v2 WHERE id=sid)
    THEN RAISE EXCEPTION 'Expired payload retained or retry marker lost'; END IF;

    FOREACH ed IN ARRAY ARRAY[ch,de,fr] LOOP
        sid:=gen_random_uuid();
        selection:=jsonb_build_object('window',jsonb_build_object('scope',schema_doc->'scope','edition',ed),
            'include_history',false);
        PERFORM pipeline.freeze_knowledge_rows_v2(sid,ctx,tenant,'knowledge.verified.search',selection,selection);
        INSERT INTO pipeline.knowledge_windows_v2 VALUES(sid,run_key,sid::text,tenant,ctx,
            'knowledge.verified.search',selection,1,'{}');
        IF ed=ch THEN
            result:=pipeline.frozen_knowledge_page_v2(sid,0,1,1);
            IF result#>'{0,edition}' IS DISTINCT FROM ch
               OR result#>>'{0,candidate,claim,claim_key}' IS DISTINCT FROM 'limit'
               OR result#>>'{0,source_changed}' IS DISTINCT FROM 'false'
               OR result#>>'{0,policy_changed}' IS DISTINCT FROM 'true'
            THEN RAISE EXCEPTION 'Wrong edition or invalidation in verified search: %',result; END IF;
        ELSIF EXISTS(SELECT FROM pipeline.knowledge_window_items_v2 WHERE id=sid) THEN
            RAISE EXCEPTION 'Foreign fact in verified search for %',ed;
        END IF;
    END LOOP;

    FOR operation,input_doc IN VALUES
        ('knowledge.schema.commit','{"schema":{"schema_key":"rates"},"expected_revision":1}'::jsonb),
        ('knowledge.entities.commit','{"dictionary":{"schema_key":"rates","schema_revision":1},"expected_revision":0}'),
        ('knowledge.candidate.commit',candidate),
        ('knowledge.verified.commit','{"claim_key":"limit","change":{"candidate_revision":1},"expected_revision":0}')
    LOOP
        PERFORM pipeline.check_knowledge_lineage_v2(ctx,tenant,operation,input_doc,ch);
        FOREACH ed IN ARRAY ARRAY[NULL,de,fr] LOOP
            BEGIN
                PERFORM pipeline.check_knowledge_lineage_v2(ctx,tenant,operation,input_doc,ed);
                RAISE EXCEPTION '% accepted another edition %',operation,ed;
            EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
            END;
        END LOOP;
    END LOOP;
    BEGIN
        PERFORM pipeline.check_knowledge_lineage_v2(ctx,tenant,'knowledge.candidate.commit',
            jsonb_set(candidate,'{claim,evidence,source,snapshot_ref}','"next"'),ch);
        RAISE EXCEPTION 'Accepted a foreign snapshot of the same source';
    EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
    END;
END;
$$;
