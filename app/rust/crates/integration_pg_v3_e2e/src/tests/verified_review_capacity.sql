-- A single conflicting observation beyond the former 10,000-row cap.

DO $$
DECLARE
ctx TEXT:='topic|edition_test|rates'; ed JSONB:='{"market": "ch", "language": "de"}'; sc JSONB:='{"tenant_id": "edition_test", "site_key": "edition_test", "topic_key": "rates"}';
rid UUID:=(SELECT run_id FROM pipeline.operation_dag_business_runs_v1 WHERE context_key=ctx LIMIT 1);
BEGIN
INSERT INTO kb.authored_source_snapshots_v1(context_key,source_key,snapshot_key,material,summary)
VALUES(ctx,'1ef40b624755f7c95193e107acb2fabca6dfa47b6a2e65614fca6d052109338b','bfda03c020ac95b8410827326b5f31aea4c1fb6c5cba180ca9fd606df40d4542','{"scope": {"tenant_id": "edition_test", "site_key": "edition_test", "topic_key": "rates"}, "origin": "author_statement", "origin_reference": "measure", "permission": "internal_research", "observed_at_utc_seconds": 101, "text": "Width is 1600 mm. Width is 1800 mm."}','{}');
INSERT INTO pipeline.knowledge_editions_v2 VALUES(rid,'scale',ctx,ed,NULL);
INSERT INTO pipeline.authored_source_receipts_v1(run_id,instance,dispatch_key,input_sha256,context_key,source_key,snapshot_key,observed_at_utc_seconds) VALUES(rid,'scale',repeat('8',64),repeat('1',64),ctx,'1ef40b624755f7c95193e107acb2fabca6dfa47b6a2e65614fca6d052109338b','bfda03c020ac95b8410827326b5f31aea4c1fb6c5cba180ca9fd606df40d4542',101);
PERFORM pg_temp.edition_operation('evidence.source_policy.commit',jsonb_build_object('edition',ed,'request',jsonb_build_object('expected_revision',0,'policy',jsonb_build_object('scope',sc,'source',jsonb_build_object('kind','authored','key','1ef40b624755f7c95193e107acb2fabca6dfa47b6a2e65614fca6d052109338b'),'revision',1,'status','enabled','reason','Updated','freshness_ttl_days',50000,'authority','{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"publisher"}'::jsonb))));
INSERT INTO kb.knowledge_schema_revisions_v1(context_key,schema_key,revision,schema_doc,edition_key)
VALUES(ctx,'scale',1,'{"scope": {"tenant_id": "edition_test", "site_key": "edition_test", "topic_key": "rates"}, "schema_key": "scale", "revision": 1, "entity_types": ["table"], "applicability_dimensions": [], "units": [], "predicates": [{"key": "width", "subject_type": "table", "value_type": {"kind": "integer"}, "cardinality": "single", "applicability_dimensions": [], "global_allowed": true}]}',ed);
INSERT INTO kb.knowledge_entity_dictionary_revisions_v1(context_key,schema_key,schema_revision,revision,dictionary,edition_key,schema_edition_key)
VALUES(ctx,'scale',1,1,jsonb_build_object('scope',sc,'schema_key','scale','schema_revision',1,'revision',1,'entities','[]'::jsonb,'relations','[]'::jsonb),ed,ed);
INSERT INTO kb.knowledge_candidate_revisions_v1(context_key,claim_key,revision,schema_key,schema_revision,dictionary_revision,candidate_doc,edition_key,schema_edition_key,dictionary_edition_key)
SELECT ctx,k,1,'scale',1,1,jsonb_build_object('expected_revision',0,'revision',1,'dictionary_revision',1,'claim',
 CASE WHEN i=10011 THEN '{"scope": {"tenant_id": "edition_test", "site_key": "edition_test", "topic_key": "rates"}, "schema_key": "scale", "schema_revision": 1, "predicate_key": "width", "applicability": {"kind": "global"}, "validity": {"kind": "timeless"}, "value": {"kind": "integer", "value": 1800}, "evidence": {"source": {"source_key": "authored:1ef40b624755f7c95193e107acb2fabca6dfa47b6a2e65614fca6d052109338b", "snapshot_ref": "bfda03c020ac95b8410827326b5f31aea4c1fb6c5cba180ca9fd606df40d4542", "section_id": "0"}, "section_content_hash": "10eb1ebead3112368e02568a35394c4687797ed1b8802722f8cfd6c722ed6b79", "byte_start": 18, "byte_end": 35, "quote": "Width is 1800 mm."}}'::jsonb ELSE '{"scope": {"tenant_id": "edition_test", "site_key": "edition_test", "topic_key": "rates"}, "schema_key": "scale", "schema_revision": 1, "predicate_key": "width", "applicability": {"kind": "global"}, "validity": {"kind": "timeless"}, "value": {"kind": "integer", "value": 1600}, "evidence": {"source": {"source_key": "authored:1ef40b624755f7c95193e107acb2fabca6dfa47b6a2e65614fca6d052109338b", "snapshot_ref": "bfda03c020ac95b8410827326b5f31aea4c1fb6c5cba180ca9fd606df40d4542", "section_id": "0"}, "section_content_hash": "10eb1ebead3112368e02568a35394c4687797ed1b8802722f8cfd6c722ed6b79", "byte_start": 0, "byte_end": 17, "quote": "Width is 1600 mm."}}'::jsonb END||
 jsonb_build_object('claim_key',k,'subject',jsonb_build_object('entity_key',CASE WHEN i=10011 THEN 't00001' ELSE k END,'entity_type','table'))),ed,ed,ed
FROM (SELECT i,'t'||lpad(i::text,5,'0') k FROM generate_series(1,10011) i) x;
INSERT INTO kb.candidate_expert_decisions_v1(context_key,claim_key,candidate_revision,decision_revision,decision_doc,recorded_by,run_id,instance,dispatch_key,input_sha256,edition_key)
SELECT ctx,claim_key,1,1,'{}','editor',rid,claim_key,encode(digest('d'||claim_key,'sha256'),'hex'),repeat('0',64),ed FROM kb.knowledge_candidate_revisions_v1 WHERE schema_key='scale';
INSERT INTO kb.verified_knowledge_revisions_v1(context_key,claim_key,revision,commit_doc,basis_doc,candidate_revision,decision_revision,source_kind,source_key,source_policy_revision,recorded_by,run_id,instance,dispatch_key,input_sha256,edition_key,candidate_edition_key,policy_edition_key)
SELECT ctx,claim_key,1,jsonb_build_object('scope',sc,'change',jsonb_build_object('kind','confirm')),'{}',1,1,'authored','1ef40b624755f7c95193e107acb2fabca6dfa47b6a2e65614fca6d052109338b',1,'editor',rid,claim_key,encode(digest('v'||claim_key,'sha256'),'hex'),repeat('0',64),ed,ed,ed
FROM kb.knowledge_candidate_revisions_v1 WHERE schema_key='scale';
END;
$$;

DO $$
DECLARE
    query JSONB:='{"include_history": false, "review": {"schema_key": "scale", "schema_revision": 1, "pair_offset": 0}, "window": {"scope": {"tenant_id": "edition_test", "site_key": "edition_test", "topic_key": "rates"}, "edition": {"market": "ch", "language": "de"}, "limit": 1, "offset": 0}}';
    result JSONB;
BEGIN
    result:=pg_temp.edition_operation('knowledge.verified.search',query);
    IF result#>>'{snapshot,count}' IS DISTINCT FROM '10011'
        OR result#>>'{review,claims,0,claim,claim_key}' IS DISTINCT FROM 't00001'
        OR result#>>'{review,claims,10010,claim,claim_key}' IS DISTINCT FROM 't10011'
        OR result#>>'{review,claims,10010,claim,subject,entity_key}' IS DISTINCT FROM 't00001'
    THEN RAISE EXCEPTION 'Missing cross-boundary observation'; END IF;
END;
$$;
