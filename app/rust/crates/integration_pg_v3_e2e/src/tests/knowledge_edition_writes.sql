-- Run after knowledge_edition_lineage.sql in the same disposable transaction.
-- Exercise the installed-policy SQL boundaries with distinct Start and owner
-- logins. No table privileges for either. The typed Temporal cases separately
-- exercise the Rust validators and parent compiler.
CREATE ROLE edition_test_start LOGIN NOINHERIT;
CREATE ROLE edition_test_owner LOGIN NOINHERIT;
INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id)
    VALUES('edition_test_start','edition_test'),('edition_test_owner','edition_test');
GRANT USAGE ON SCHEMA pipeline TO edition_test_start,edition_test_owner;
GRANT EXECUTE ON FUNCTION pipeline.authorize_site_architect_local_run_v1(UUID,TEXT,TEXT,BYTEA)
    TO edition_test_start;
GRANT EXECUTE ON FUNCTION
    pipeline.read_site_state_for_run_v1(UUID,TEXT,TEXT,TEXT,TEXT,TEXT,BYTEA,BYTEA),
    pipeline.read_knowledge_schema_v2(UUID,TEXT,BYTEA,BYTEA,TEXT),
    pipeline.read_knowledge_entity_dictionary_v1(UUID,TEXT,BYTEA,BYTEA,TEXT),
    pipeline.read_source_policy_v1(UUID,TEXT,BYTEA,BYTEA,TEXT),
    pipeline.commit_source_policy_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT),
    pipeline.commit_knowledge_schema_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT),
    pipeline.write_knowledge_entity_dictionary_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,BOOLEAN),
    pipeline.write_knowledge_candidate_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,BOOLEAN),
    pipeline.commit_research_question_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT),
    pipeline.record_candidate_expert_decision_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT),
    pipeline.write_verified_knowledge_v1(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT,BOOLEAN),
    pipeline.read_knowledge_window_v2(UUID,TEXT,BYTEA,BYTEA,TEXT,TEXT)
    TO edition_test_owner;
INSERT INTO pipeline.site_architect_execution_policies_v1
    (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds)
    VALUES('edition_test_start','topic|edition_test|rates','edition_test','editor',1,
        ARRAY['postgres.site_state.read','postgres.knowledge.schema.read','postgres.knowledge.entities.read','postgres.evidence.source_policy.read',
              'postgres.knowledge.schema.commit','postgres.knowledge.entities.commit',
              'postgres.evidence.source_policy.commit','postgres.knowledge.candidate.commit',
              'postgres.knowledge.research_question.commit','postgres.knowledge.research_questions.query',
              'postgres.knowledge.expert_decision.record',
              'postgres.knowledge.verified.commit','postgres.knowledge.verified.search','postgres.evidence.sources.read'],
        524288,1,600);

CREATE FUNCTION pg_temp.edition_operation(op TEXT,doc JSONB,probe BOOLEAN DEFAULT false)
RETURNS JSONB LANGUAGE plpgsql AS $$
DECLARE
    rid UUID:=gen_random_uuid(); parent TEXT:=gen_random_uuid()::text;
    effect TEXT:=CASE WHEN op='site.state.read' THEN 'postgres.site_state.read' ELSE 'postgres.'||op END;
    dispatch TEXT:=encode(public.digest(rid::text,'sha256'),'hex');
    sc JSONB:=jsonb_build_object('tenant_id','edition_test','run_id',rid);
    legacy_schema TEXT:=CASE op
        WHEN 'knowledge.schema.read' THEN 'knowledge.schema_read_request'
        WHEN 'knowledge.entities.read' THEN 'knowledge.entities_read_request'
        WHEN 'evidence.source_policy.read' THEN 'evidence.source_policy_read'
    END;
    version_no INTEGER:=CASE WHEN legacy_schema IS NULL THEN 2 ELSE 1 END;
    operation JSONB:=jsonb_build_object('id',op,'revision',version_no);
    payload BYTEA:=convert_to(doc::text,'UTF8');
    input_bytes JSONB; start_bytes BYTEA; answer JSONB; previous JSONB;
BEGIN
    SELECT jsonb_agg(get_byte(payload,i) ORDER BY i) INTO input_bytes
        FROM generate_series(0,octet_length(payload)-1) i;
    start_bytes:=convert_to(jsonb_build_object('schema_revision',6,
        'plan',jsonb_build_object('scope',sc,'hash',dispatch,'allowed_effects',jsonb_build_array(effect),
            'nodes',jsonb_build_array(jsonb_build_object('instance','test','operation',operation,
                'permitted_effects',jsonb_build_array(effect),
                'inputs','{"input":{"source":"external","artifact":"data"}}'::jsonb))),
        'owner_commands',jsonb_build_object('test',jsonb_build_object('owner','postgres_store',
            'operation',operation,'command_bytes','[123,125]'::jsonb)),
        'admitted',jsonb_build_object('data',jsonb_build_object('scope',sc,
            'schema',jsonb_build_object('id',coalesce(legacy_schema,op||'.request'),'revision',version_no),'payload',input_bytes)))::text,'UTF8');
    SET LOCAL SESSION AUTHORIZATION edition_test_start;
    PERFORM pipeline.authorize_site_architect_local_run_v1(rid,'topic|edition_test|rates','editor',start_bytes);
    RESET SESSION AUTHORIZATION;
    SET LOCAL SESSION AUTHORIZATION edition_test_owner;
    FOR attempt IN 1..2 LOOP
        CASE op
        WHEN 'site.state.read' THEN
            answer:=pipeline.read_site_state_for_run_v1(rid,'test','edition_test','topic|edition_test|rates',
                parent,dispatch,start_bytes,payload);
        WHEN 'knowledge.schema.read' THEN
            answer:=pipeline.read_knowledge_schema_v2(rid,parent,start_bytes,payload,'test');
        WHEN 'knowledge.entities.read' THEN
            answer:=pipeline.read_knowledge_entity_dictionary_v1(rid,parent,start_bytes,payload,'test');
        WHEN 'evidence.source_policy.read' THEN
            answer:=pipeline.read_source_policy_v1(rid,parent,start_bytes,payload,'test');
        WHEN 'knowledge.schema.commit' THEN
            answer:=pipeline.commit_knowledge_schema_v2(rid,parent,start_bytes,payload,dispatch,'test');
        WHEN 'knowledge.entities.commit' THEN
            answer:=pipeline.write_knowledge_entity_dictionary_v1(rid,parent,start_bytes,payload,dispatch,'test',true);
        WHEN 'evidence.source_policy.commit' THEN
            answer:=pipeline.commit_source_policy_v1(rid,parent,start_bytes,payload,dispatch,'test');
        WHEN 'knowledge.candidate.commit' THEN
            answer:=pipeline.write_knowledge_candidate_v1(rid,parent,start_bytes,payload,dispatch,'test',true);
        WHEN 'knowledge.research_question.commit' THEN
            answer:=pipeline.commit_research_question_v1(rid,parent,start_bytes,payload,dispatch,'test');
        WHEN 'knowledge.expert_decision.record' THEN
            answer:=pipeline.record_candidate_expert_decision_v1(rid,parent,start_bytes,payload,dispatch,'test');
        WHEN 'knowledge.verified.commit' THEN
            answer:=pipeline.write_verified_knowledge_v1(rid,parent,start_bytes,payload,dispatch,'test',NOT probe);
            IF NOT probe THEN answer:=answer->'receipt'; END IF;
        WHEN 'knowledge.verified.search','knowledge.research_questions.query','evidence.sources.read' THEN
            answer:=pipeline.read_knowledge_window_v2(rid,parent,start_bytes,payload,'test',op);
        END CASE;
        IF (answer IS NULL AND legacy_schema IS NULL) OR (attempt=2 AND answer IS DISTINCT FROM previous)
        THEN RAISE EXCEPTION 'Non-repeatable SQL result for %',op; END IF;
        previous:=answer;
    END LOOP;
    RESET SESSION AUTHORIZATION;
    RETURN answer;
END;
$$;

DO $$
DECLARE
    sc JSONB:='{"tenant_id":"edition_test","site_key":"edition_test","topic_key":"rates"}';
    ch JSONB:='{"market":"ch","language":"de"}';
    de JSONB:='{"market":"de","language":"de"}';
    fr JSONB:='{"market":"ch","language":"fr"}';
    ed JSONB; doc JSONB; result JSONB; schema_doc JSONB; dictionary_doc JSONB; version_doc JSONB;
BEGIN
    FOREACH ed IN ARRAY ARRAY[de,fr] LOOP
        schema_doc:=jsonb_build_object('scope',sc,'schema_key','rates','revision',1,
            'entity_types',jsonb_build_array(ed->>'language'));
        doc:=jsonb_build_object('edition',ed,'request',jsonb_build_object('expected_revision',0,'schema',schema_doc));
        result:=pg_temp.edition_operation('knowledge.schema.commit',doc);
        IF result->'schema' IS DISTINCT FROM schema_doc THEN RAISE EXCEPTION 'Wrong schema'; END IF;
        BEGIN
            PERFORM pg_temp.edition_operation('knowledge.schema.commit',doc);
            RAISE EXCEPTION 'Accepted stale schema CAS';
        EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
        END;
        dictionary_doc:=schema_doc||'{"schema_revision":1,"entities":[],"relations":[]}'::jsonb;
        doc:=jsonb_build_object('edition',ed,'request',jsonb_build_object('expected_revision',0,'dictionary',dictionary_doc));
        result:=pg_temp.edition_operation('knowledge.entities.commit',doc);
        IF result->'schema' IS DISTINCT FROM schema_doc OR result#>>'{receipt,revision}' IS DISTINCT FROM '1'
        THEN RAISE EXCEPTION 'Dictionary bound to foreign schema'; END IF;
        BEGIN
            PERFORM pg_temp.edition_operation('knowledge.entities.commit',doc);
            RAISE EXCEPTION 'Accepted stale dictionary';
        EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
        END;
    END LOOP;

    -- With only scoped schemas/entries, neither legacy lookup can pick
    -- an arbitrary one. Only the original unlabelled policy is visible.
    FOREACH version_doc IN ARRAY ARRAY['{"kind":"current"}'::jsonb,'{"kind":"exact","revision":1}'::jsonb] LOOP
        doc:=jsonb_build_object('scope',sc,'schema_key','rates','version',version_doc);
        IF pg_temp.edition_operation('knowledge.schema.read',doc)->>'kind' IS DISTINCT FROM 'not_found'
           OR pg_temp.edition_operation('knowledge.entities.read',doc) IS NOT NULL
        THEN RAISE EXCEPTION 'Implicit edition in a legacy dependency read'; END IF;
        doc:=jsonb_build_object('scope',sc,'source','{"kind":"authored","key":"guide"}'::jsonb,'version',version_doc);
        IF pg_temp.edition_operation('evidence.source_policy.read',doc)#>>'{policy,revision}' IS DISTINCT FROM '1'
        THEN RAISE EXCEPTION 'Implicit edition in a legacy policy read'; END IF;
    END LOOP;
    IF pg_temp.edition_operation('evidence.source_policy.read',jsonb_set(doc,'{version,revision}','5')) IS NOT NULL
    THEN RAISE EXCEPTION 'Unlabelled read obtained a scoped policy'; END IF;
END;
$$;

DO $$
DECLARE
    ctx TEXT:='topic|edition_test|rates';
    sc JSONB:='{"tenant_id":"edition_test","site_key":"edition_test","topic_key":"rates"}';
    ch JSONB:='{"market":"ch","language":"de"}';
    de JSONB:='{"market":"de","language":"de"}';
    fr JSONB:='{"market":"ch","language":"fr"}';
    ed JSONB; doc JSONB; result JSONB; search JSONB; source_policy JSONB; fact JSONB;
    source JSONB:='{"source_key":"authored:guide","snapshot_ref":"same","section_id":"0"}';
BEGIN
    source_policy:=jsonb_build_object('scope',sc,'source','{"kind":"authored","key":"guide"}'::jsonb,
        'revision',5,'status','enabled','reason','French edition','freshness_ttl_days',50000,
        'authority','{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"publisher"}'::jsonb);
    doc:=jsonb_build_object('edition',fr,'request',jsonb_build_object('expected_revision',4,'policy',source_policy));
    result:=pg_temp.edition_operation('evidence.source_policy.commit',doc);
    IF result->'policy' IS DISTINCT FROM source_policy THEN RAISE EXCEPTION 'Lost local policy'; END IF;
    BEGIN
        PERFORM pg_temp.edition_operation('evidence.source_policy.commit',doc);
        RAISE EXCEPTION 'Accepted stale policy';
    EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
    END;
    FOREACH ed IN ARRAY ARRAY[ch,fr] LOOP
        result:=pg_temp.edition_operation('evidence.sources.read',
            jsonb_build_object('source_key','authored:guide','snapshot_ref','same',
                'window',jsonb_build_object('scope',sc,'edition',ed,'limit',4,'offset',0)));
        IF result#>>'{snapshot,count}' IS DISTINCT FROM '1'
           OR result#>>'{rows,0,source,policy,policy,revision}' IS DISTINCT FROM '5'
           OR result#>'{rows,0,source,policy,policy}' IS DISTINCT FROM
                (CASE WHEN ed=fr THEN source_policy ELSE '{"revision":5}'::jsonb END)
        THEN RAISE EXCEPTION 'Mixed policy #5 for %',ed; END IF;
    END LOOP;

    -- The same numbered schema in another edition must not advance the
    -- French candidate's current versions or supply its dictionary.
    doc:=jsonb_build_object('edition',de,'request',jsonb_build_object('expected_revision',1,'schema',
        jsonb_build_object('scope',sc,'schema_key','rates','revision',2)));
    PERFORM pg_temp.edition_operation('knowledge.schema.commit',doc);
    doc:=jsonb_build_object('edition',de,'request',jsonb_build_object('expected_revision',1,'dictionary',
        jsonb_build_object('scope',sc,'schema_key','rates','revision',2,'schema_revision',2,
            'entities','[]'::jsonb,'relations','[]'::jsonb)));
    result:=pg_temp.edition_operation('knowledge.entities.commit',doc);
    IF result#>>'{previous,entity_types,0}' IS DISTINCT FROM 'de'
       OR result#>>'{schema,revision}' IS DISTINCT FROM '2'
    THEN RAISE EXCEPTION 'Dictionary previous revision or schema crossed editions'; END IF;
    doc:=jsonb_build_object('edition',fr,'request',jsonb_build_object('revision',1,
        'expected_revision',0,'dictionary_revision',1,'claim',jsonb_build_object('scope',sc,
        'claim_key','limit-fr','schema_key','rates','schema_revision',1,
        'evidence',jsonb_build_object('source',source))));
    BEGIN
        PERFORM pg_temp.edition_operation('knowledge.candidate.commit',
            jsonb_set(doc,'{request,claim,schema_revision}','2'));
        RAISE EXCEPTION 'Accepted another edition''s schema version';
    EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
    END;
    BEGIN
        PERFORM pg_temp.edition_operation('knowledge.candidate.commit',jsonb_set(doc,'{request,dictionary_revision}','2'));
        RAISE EXCEPTION 'Accepted foreign dictionary';
    EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
    END;
    result:=pg_temp.edition_operation('knowledge.candidate.commit',doc);
    IF result#>>'{schema,entity_types,0}' IS DISTINCT FROM 'fr'
       OR result#>>'{dictionary,entity_types,0}' IS DISTINCT FROM 'fr'
       OR result->>'committed' IS DISTINCT FROM 'true'
    THEN RAISE EXCEPTION 'Wrong candidate basis: %',result; END IF;

    -- A separately seeded expert decision is required for confirmation.
    INSERT INTO kb.candidate_expert_decisions_v1
        (context_key,claim_key,candidate_revision,decision_revision,decision_doc,
         recorded_by,run_id,instance,dispatch_key,input_sha256)
        SELECT ctx,'limit-fr',1,1,'{"conclusion":"confirm","decision_revision":1}',
            'editor',r.run_id,'decision',r.dispatch_key,r.input_sha256
        FROM pipeline.knowledge_candidate_receipts_v1 r WHERE r.context_key=ctx AND r.claim_key='limit-fr';
    fact:=jsonb_build_object('edition',fr,'request',jsonb_build_object(
        'scope',sc,'claim_key','limit-fr','revision',1,'expected_revision',0,'reason','Confirmed',
        'change','{"kind":"confirm","candidate_revision":1,"decision_revision":1,"source_policy_revision":5}'::jsonb));
    BEGIN
        PERFORM pg_temp.edition_operation('knowledge.verified.commit',jsonb_set(fact,'{edition}',ch));
        RAISE EXCEPTION 'Accepted another edition''s candidate';
    EXCEPTION WHEN SQLSTATE 'AV005' THEN NULL;
    END;
    result:=pg_temp.edition_operation('knowledge.verified.commit',fact);
    IF result#>>'{basis,source_policy_revision}' IS DISTINCT FROM '5'
    THEN RAISE EXCEPTION 'Wrong confirmation basis: %',result; END IF;
    result:=pipeline.resolve_verified_knowledge_read_v1(ctx,'edition_test','limit-fr','exact',1);
    IF result#>'{policy,policy}' IS DISTINCT FROM source_policy
       OR result#>>'{basis,dictionary,entity_types,0}' IS DISTINCT FROM 'fr'
    THEN RAISE EXCEPTION 'Historical read crossed editions'; END IF;

    -- Updating CH/de must not invalidate CH/fr, even for the same source.
    doc:=jsonb_build_object('edition',ch,'request',jsonb_build_object('expected_revision',5,
        'policy',source_policy||'{"revision":6,"status":"withdrawn"}'::jsonb));
    PERFORM pg_temp.edition_operation('evidence.source_policy.commit',doc);
    FOREACH ed IN ARRAY ARRAY[ch,de,fr] LOOP
        search:=jsonb_build_object('claim_key','limit-fr','include_history',false,
            'window',jsonb_build_object('scope',sc,'edition',ed,'limit',4,'offset',0));
        result:=pg_temp.edition_operation('knowledge.verified.search',search);
        IF result#>>'{snapshot,count}' IS DISTINCT FROM (CASE WHEN ed=fr THEN '1' ELSE '0' END)
           OR (ed=fr AND result#>>'{rows,0,policy_changed}' IS DISTINCT FROM 'false')
        THEN RAISE EXCEPTION 'Wrong search result for %: %',ed,result; END IF;
    END LOOP;
    PERFORM pg_temp.edition_operation('evidence.source_policy.commit',jsonb_set(doc,'{edition}',fr));
    result:=pg_temp.edition_operation('knowledge.verified.search',search);
    IF result#>>'{rows,0,policy_changed}' IS DISTINCT FROM 'true'
    THEN RAISE EXCEPTION 'Missed local policy change'; END IF;
END;
$$;

-- Match the existing long-URL catalog contract without weakening admission.
DO $$
DECLARE
    ctx TEXT:='topic|edition_test|rates';
    url TEXT:='https://example.test/';
    result JSONB;
BEGIN
    WHILE length(url)<4096 LOOP url:=url||gen_random_uuid()::text; END LOOP;
    url:=left(url,4096);
    INSERT INTO kb.source_policy_revisions_v1 (context_key,source_kind,source_key,revision,policy_doc,recorded_by)
        VALUES(ctx,'captured',url,1,'{"revision":1}','editor');
    result:=pipeline.source_catalog_with_policies_v1(ctx,jsonb_build_array(
        jsonb_build_object('kind','captured','source_key',url),
        jsonb_build_object('kind','captured','source_key',left(url,4095)),
        jsonb_build_object('kind','authored','summary',jsonb_build_object('source_key','guide'))));
    IF result#>>'{0,policy,policy,revision}' IS DISTINCT FROM '1'
       OR result#>'{1,policy}' IS DISTINCT FROM 'null'::jsonb
       OR result#>>'{2,policy,policy,revision}' IS DISTINCT FROM '1'
       OR pipeline.source_policy_at_edition_v2(ctx,'captured',url,NULL) IS NOT NULL
    THEN RAISE EXCEPTION 'Catalog compatibility leaked into scoped policy selection'; END IF;
END;
$$;
