-- Isolated operator setup. Bind the existing warranty test corpus to one
-- workspace, then run the same graph recipe under its own signed policy.
DO $$
DECLARE
    topic text := 'topic|furniture-shop|warranty';
    project text := 'site|furniture-shop';
    workspace text := 'workspace|graph-integration';
    sample pipeline.knowledge_graph_receipts_v1%ROWTYPE;
BEGIN
    SELECT * INTO STRICT sample FROM pipeline.knowledge_graph_receipts_v1
        WHERE context_key=topic ORDER BY run_id LIMIT 1;
    INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
        VALUES(workspace,sample.tenant_id);
    INSERT INTO site.site_project_revisions_v1
        (site_context,workspace_context,revision,project,run_id,instance,dispatch_key,input_sha256)
        VALUES(project,workspace,1,'{"site_key":"furniture-shop","revision":1,"title":"Furniture","purpose":"Catalog","locales":["en"]}',
            sample.run_id,'graph-fixture-project',repeat('1',64),repeat('2',64));
    INSERT INTO site.site_topic_revisions_v1
        (topic_context,site_context,revision,topic,run_id,instance,dispatch_key,input_sha256)
        VALUES(topic,project,1,'{"site_key":"furniture-shop","topic_key":"warranty","revision":1,"title":"Warranty","purpose":"Warranty terms"}',
            sample.run_id,'graph-fixture-topic',repeat('3',64),repeat('4',64));
    INSERT INTO pipeline.site_architect_execution_policies_v1(
        start_role,context_key,tenant_id,principal_id,revision,allowed_effects,
        max_source_bytes,max_effect_dispatches,max_run_seconds,max_voyage_run_cost_micros)
    SELECT start_role,workspace,tenant_id,principal_id,1,
        ARRAY['postgres.graph.knowledge_history.prepare','neo4j.graph.projection.materialize',
              'neo4j.graph.neighborhood.read','neo4j.graph.impact.analyze'],
        max_source_bytes,max_effect_dispatches,max_run_seconds,0
    FROM pipeline.site_architect_execution_policies_v1
    WHERE context_key=topic AND principal_id='ci-native-principal';
    IF NOT FOUND
       OR NOT pipeline.site_architect_policy_context_matches_v1(workspace,topic,sample.tenant_id)
       OR pipeline.site_architect_policy_context_matches_v1('workspace|ci-sites',topic,sample.tenant_id)
    THEN RAISE EXCEPTION 'Workspace fixture scope invalid'; END IF;
END;
$$;
