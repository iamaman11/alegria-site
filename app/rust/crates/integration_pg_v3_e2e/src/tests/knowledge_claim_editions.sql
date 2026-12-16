-- Upgrade from existing scoped candidates with decisions recorded through v1.
DO $$
DECLARE
    ctx TEXT:='topic|edition_test|rates';
    sc JSONB:='{"tenant_id":"edition_test","site_key":"edition_test","topic_key":"rates"}';
    ch JSONB:='{"market":"ch","language":"de"}';
    fr JSONB:='{"market":"ch","language":"fr"}';
    ed JSONB; doc JSONB; result JSONB; search JSONB; decision JSONB; fact JSONB;
    source JSONB:='{"source_key":"authored:guide","snapshot_ref":"same","section_id":"0"}';
BEGIN
    result:=pipeline.resolve_verified_knowledge_read_v2(ctx,'edition_test','limit-fr','exact',1,fr);
    IF result#>>'{candidate,claim,claim_key}' IS DISTINCT FROM 'limit-fr'
       OR result#>>'{decision,decision,conclusion}' IS DISTINCT FROM 'confirm'
       OR result#>>'{candidate_receipt_valid}' IS DISTINCT FROM 'true'
       OR pipeline.resolve_verified_knowledge_read_v1(ctx,'edition_test','limit-fr','exact',1) IS NOT NULL
    THEN RAISE EXCEPTION 'Lost original links during upgrade: %',result; END IF;

    FOREACH ed IN ARRAY ARRAY[ch,fr] LOOP
        doc:=jsonb_build_object('edition',ed,'request',jsonb_build_object('expected_revision',6,
            'policy',jsonb_build_object('scope',sc,'source','{"kind":"authored","key":"guide"}'::jsonb,
                'revision',7,'status','enabled','reason','Updated','freshness_ttl_days',50000,
                'authority','{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"publisher"}'::jsonb)));
        PERFORM pg_temp.edition_operation('evidence.source_policy.commit',doc);
        doc:=jsonb_build_object('edition',ed,'request',jsonb_build_object('revision',1,
            'expected_revision',0,'dictionary_revision',1,'claim',jsonb_build_object('scope',sc,
            'claim_key','same','schema_key','rates','schema_revision',1,
            'subject','{"entity_key":"table-a","entity_type":"table"}'::jsonb,'predicate_key','width',
            'evidence',jsonb_build_object('source',source,'quote',ed->>'language'))));
        PERFORM pg_temp.edition_operation('knowledge.candidate.commit',doc);
        decision:=jsonb_build_object('edition',ed,'request',jsonb_build_object('scope',sc,
            'claim_key','same','candidate_revision',1,'expected_decision_revision',0,'decision_revision',1,
            'conclusion','confirm','reason',ed->>'language','additional_evidence','[]'::jsonb));
        fact:=jsonb_build_object('edition',ed,'request',jsonb_build_object('scope',sc,'claim_key','same',
            'revision',1,'expected_revision',0,'reason','confirmed',
            'change','{"kind":"confirm","candidate_revision":1,"decision_revision":1,"source_policy_revision":7}'::jsonb));
        BEGIN
            PERFORM pg_temp.edition_operation('knowledge.verified.commit',fact);
            RAISE EXCEPTION 'Confirmed without local expert decision';
        EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
        END;
        PERFORM pg_temp.edition_operation('knowledge.expert_decision.record',decision);
        BEGIN
            PERFORM pg_temp.edition_operation('knowledge.expert_decision.record',decision);
            RAISE EXCEPTION 'Accepted stale expert decision';
        EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
        END;
        -- Probe the exact owner-resolved input before the SQL-only write.
        -- Rust evaluates the competitors in the separate native scenario.
        result:=pg_temp.edition_operation('knowledge.verified.commit',fact,true);
        IF ed=ch THEN
            IF jsonb_array_length(result->'competitors') IS DISTINCT FROM 0
            THEN RAISE EXCEPTION 'Unexpected competitor before first edition: %',result; END IF;
        ELSE
            IF jsonb_array_length(result->'competitors') IS DISTINCT FROM 1
               OR result#>'{competitors,0,edition}' IS DISTINCT FROM ch
               OR result#>>'{competitors,0,candidate,claim,claim_key}' IS DISTINCT FROM 'same'
               OR result#>'{competitors,0,schema_matches}' IS DISTINCT FROM 'false'::jsonb
            THEN RAISE EXCEPTION 'Same-key foreign edition omitted or schema conflated: %',result; END IF;
        END IF;
        PERFORM pg_temp.edition_operation('knowledge.verified.commit',fact);
        PERFORM pg_temp.edition_operation('knowledge.research_question.commit',
            jsonb_build_object('edition',ed,'subject','{"kind":"candidate","claim_key":"same","revision":1}'::jsonb,
                'request',jsonb_build_object('scope',sc,'question_key',ed->>'language',
                    'question','What is the limit?','reason','review','state','open',
                    'expected_revision',0,'revision',1)));
    END LOOP;
    -- Superseding a candidate does not change the question's original decision.
    doc:=jsonb_set(doc,'{request,expected_revision}','1');
    PERFORM pg_temp.edition_operation('knowledge.candidate.commit',jsonb_set(doc,'{request,revision}','2'));
    result:=pg_temp.edition_operation('knowledge.research_questions.query',
        jsonb_build_object('open_only',true,'include_history',false,
            'window',jsonb_build_object('scope',sc,'limit',4,'offset',0)));
    IF result#>>'{snapshot,count}' IS DISTINCT FROM '2'
       OR result#>>'{rows,0,decision,reason}' IS DISTINCT FROM 'de'
       OR result#>>'{rows,0,superseded}' IS DISTINCT FROM 'false'
       OR result#>>'{rows,1,decision,reason}' IS DISTINCT FROM 'fr'
       OR result#>>'{rows,1,superseded}' IS DISTINCT FROM 'true'
    THEN RAISE EXCEPTION 'Review crossed editions: %',result; END IF;

    fact:=jsonb_build_object('edition',ch,'request',jsonb_build_object('scope',sc,'claim_key','same',
        'revision',2,'expected_revision',1,'reason','local withdrawal','change','{"kind":"revoke"}'::jsonb));
    PERFORM pg_temp.edition_operation('knowledge.verified.commit',fact);
    search:=jsonb_build_object('claim_key','same','include_history',false,
        'window',jsonb_build_object('scope',sc,'limit',4,'offset',0));
    result:=pg_temp.edition_operation('knowledge.verified.search',search);
    IF result#>>'{snapshot,count}' IS DISTINCT FROM '2'
       OR result#>>'{rows,0,receipt,commit,change,kind}' IS DISTINCT FROM 'revoke'
       OR result#>>'{rows,1,decision,reason}' IS DISTINCT FROM 'fr'
       OR result#>>'{rows,1,candidate,claim,evidence,quote}' IS DISTINCT FROM 'fr'
    THEN RAISE EXCEPTION 'Revocation crossed editions: %',result; END IF;
    result:=pg_temp.edition_operation('knowledge.verified.search',jsonb_set(search,'{include_history}','true'));
    IF result#>>'{snapshot,count}' IS DISTINCT FROM '3'
       OR result#>>'{rows,0,decision,reason}' IS DISTINCT FROM 'de'
    THEN RAISE EXCEPTION 'History crossed editions: %',result; END IF;
    result:=pipeline.resolve_verified_knowledge_read_v2(ctx,'edition_test','same','current',NULL,fr);
    IF result#>>'{decision,decision,reason}' IS DISTINCT FROM 'fr'
       OR result#>>'{current_admission,candidate,revision}' IS DISTINCT FROM '2'
       OR result#>>'{current_admission,decision}' IS NOT NULL
       OR result#>>'{latest_revision}' IS DISTINCT FROM '1'
       OR pipeline.resolve_verified_knowledge_read_v1(ctx,'edition_test','same','current',NULL) IS NOT NULL
    THEN RAISE EXCEPTION 'Wrong current decision: %',result; END IF;
END;
$$;
