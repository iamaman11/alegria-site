-- Fresh disposable web acceptance database only. No provider credentials.
BEGIN;
SELECT format('CREATE ROLE %I LOGIN NOINHERIT PASSWORD %L', r, :'pass')
FROM unnest(ARRAY['b3pg','b3policy','b3web','auditreader','schema_reader','schema_writer','raw_owner']) r
\gexec
GRANT USAGE ON SCHEMA pipeline TO b3pg,b3policy,b3web,auditreader,schema_reader,schema_writer,raw_owner;
INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id)
SELECT r,'mcp-fixture' FROM unnest(ARRAY['b3pg','b3policy','b3web','auditreader','schema_reader','schema_writer','raw_owner']) r;
GRANT EXECUTE ON FUNCTION pipeline.read_site_identity_for_run_v1(uuid,text,text,text,text,text,bytea,bytea),pipeline.read_site_state_for_run_v1(uuid,text,text,text,text,text,bytea,bytea),pipeline.read_knowledge_evidence_for_run_v1(uuid,text,text,text,text,text,bytea,bytea) TO auditreader;
GRANT EXECUTE ON FUNCTION pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb) TO b3pg;
GRANT EXECUTE ON FUNCTION pipeline.begin_web_crawl_effect_v2(uuid,text,text,text,text,text,bytea,bytea,boolean),pipeline.read_web_crawl_checkpoint_v2(uuid,text,text,text,bytea,bytea) TO b3web;
GRANT EXECUTE ON FUNCTION pipeline.commit_media_library_v2(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.list_media_library_v2(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.read_media_usage_v2(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.commit_media_library_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_media_library_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.list_media_library_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.read_media_usage_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.commit_site_design_v2(uuid,text,bytea,bytea,text,text,jsonb) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.pin_astro_snapshot_v1(uuid,text,bytea,bytea,text,text,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.resolve_site_design_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.commit_site_design_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_site_design_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.list_site_design_history_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.commit_cms_content_v2(uuid,text,bytea,bytea,text,text,jsonb) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.request_cms_review_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.review_cms_content_v2(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.commit_cms_content_v1(uuid,text,bytea,bytea,text,text,boolean,jsonb) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_cms_content_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.list_cms_content_history_v2(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.list_cms_content_review_history_v2(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.compare_saved_content_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.list_cms_content_history_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.review_cms_content_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_cms_content_comparison_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.list_cms_content_review_history_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.select_cms_authored_approved_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.commit_page_route_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_page_route_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.read_site_inventory_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.read_site_plan_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea),
    pipeline.confirm_web_owner_effect_v1(text,uuid,bytea) TO b3web;
GRANT EXECUTE ON FUNCTION pipeline.read_raw_source_capture_v1(uuid,text,text,text,bytea,bytea),
    pipeline.record_raw_source_registration_v1(uuid,text,text,text,text,text,bytea,bytea,bigint) TO raw_owner;
GRANT USAGE ON SCHEMA raw TO raw_owner;
GRANT INSERT,SELECT ON raw.pages,raw.sections TO raw_owner;
GRANT USAGE ON SEQUENCE raw.pages_id_seq,raw.sections_id_seq TO raw_owner;
GRANT EXECUTE ON FUNCTION pipeline.commit_site_topic_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.upload_site_plan_v1(uuid,text,bytea,bytea,text,text,jsonb) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.commit_site_plan_v2(uuid,text,bytea,bytea,text,text,jsonb) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.commit_page_route_v2(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_site_plan_v2(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.read_site_inventory_v2(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.commit_site_topic_v2(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.list_site_topics_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.create_site_project_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.commit_site_project_v2(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.commit_site_project_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.list_site_projects_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.commit_knowledge_schema_v2(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_schema_v2(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.write_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text,text,boolean) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.import_authored_source_v1(uuid,text,bytea,bytea,text,text,text,integer),
    pipeline.import_supplied_pdf_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer),
    pipeline.import_supplied_office_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_source_catalog_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.prepare_source_embeddings_v1(uuid,text,bytea,bytea,text),
    pipeline.prepare_source_rerank_v1(uuid,text,bytea,bytea,text),
    pipeline.review_source_search_v1(uuid,text,bytea,bytea,text),
    pipeline.review_source_search_v2(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.commit_source_policy_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_source_policy_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.write_knowledge_candidate_v1(uuid,text,bytea,bytea,text,text,boolean) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_candidate_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.record_candidate_expert_decision_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.query_candidate_expert_decisions_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_admissibility_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.write_verified_knowledge_v1(uuid,text,bytea,bytea,text,text,boolean) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_verified_knowledge_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.search_verified_knowledge_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.commit_research_question_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.query_research_questions_v1(uuid,text,bytea,bytea,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_window_v2(uuid,text,bytea,bytea,text,text) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.record_source_fragment_decision_v1(uuid,text,bytea,bytea,text,text) TO schema_writer;
GRANT EXECUTE ON FUNCTION pipeline.read_source_fragment_decision_v1(uuid,text,bytea,bytea,text),
    pipeline.read_source_matrix_revision_v1(uuid,text,bytea,bytea,text),
    pipeline.prepare_knowledge_graph_history_v1(uuid,text,bytea,bytea,text),
    pipeline.prepare_page_inventory_graph_v1(uuid,text,bytea,bytea,text),
    pipeline.prepare_topic_graph_v1(uuid,text,bytea,bytea,text),
    pipeline.prepare_site_graph_v1(uuid,text,bytea,bytea,text),
    pipeline.read_graph_revision_pair_v1(uuid,text,bytea,bytea,text),
    pipeline.knowledge_graph_receipt_v1(uuid,text,bytea,bytea,text,text,bytea) TO schema_reader;
GRANT EXECUTE ON FUNCTION pipeline.authorize_site_architect_local_run_v1(uuid,text,text,bytea) TO b3policy;
GRANT EXECUTE ON FUNCTION pipeline.verify_site_architect_local_start_v1(uuid,text,text,bytea) TO b3policy;

INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ('workspace|accept','mcp-fixture');
INSERT INTO pipeline.site_architect_execution_policies_v1(
    start_role,context_key,tenant_id,principal_id,revision,allowed_effects,
    max_source_bytes,max_effect_dispatches,max_run_seconds,max_voyage_run_cost_micros)
VALUES ('b3policy','workspace|accept','mcp-fixture','32085907-1ada-4de0-89da-642cb58cbcba',1,
    ARRAY['postgres.site.project.create','postgres.site.project.edit','postgres.site.project.commit','postgres.site.project.list','postgres.site.topic.commit','postgres.site.topic.edit','postgres.site_plan.commit_v2','postgres.page_route.commit_v2','postgres.site_plan.read_v2','postgres.site_plan.read','postgres.page_route.read','postgres.site_inventory.read_v2','postgres.site.topic.list',
 'postgres.design.site_spec.commit','postgres.design.site_spec.commit_v2','postgres.design.site_spec.read','postgres.design.site_spec.history','postgres.design.site_spec.resolve',
 'postgres.publishing.snapshot.read','publication.astro.build','publication.preview.read_v2',
 'postgres.media.library.commit_v2','postgres.media.library.list_v2','postgres.media.library.usage_v2',
 'publication.media.materialize','publication.media.rendition_v2','postgres.media.library.read','postgres.media.library.list','postgres.media.library.usage','publication.media.inspect',
 'postgres.cms.content.commit_v2','postgres.cms.content.request_review','postgres.cms.content.review_v2',
 'postgres.cms.content.compare_saved','postgres.cms.content.read','postgres.cms.content.history','postgres.cms.content.approved','postgres.cms.content.review_history','postgres.cms.content.review',
 'postgres.site_state.read','postgres.evidence.authored_source.import','postgres.evidence.sources.read',
 'web.public_page.fetch_and_persist','web.site.crawl_and_persist','evidence.raw_source.register'],
    524288,6,600,0);
COMMIT;
