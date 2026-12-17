BEGIN;
CREATE ROLE b3pg LOGIN NOINHERIT PASSWORD 'b3-pg-fixture';
CREATE ROLE b3web LOGIN NOINHERIT PASSWORD 'b3-web-fixture';
CREATE ROLE b3policy LOGIN NOINHERIT PASSWORD 'b3-policy-fixture';
GRANT CONNECT ON DATABASE b3app TO b3pg, b3web, b3policy;
GRANT USAGE ON SCHEMA pipeline TO b3web, b3policy;
GRANT EXECUTE ON FUNCTION pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea),
    pipeline.begin_web_crawl_effect_v2(uuid,text,text,text,text,text,bytea,bytea,boolean),
    pipeline.read_web_crawl_checkpoint_v2(uuid,text,text,text,bytea,bytea),
    pipeline.confirm_web_owner_effect_v1(text,uuid,bytea) TO b3web;
GRANT EXECUTE ON FUNCTION pipeline.authorize_site_architect_local_run_v1(uuid,text,text,bytea),
    pipeline.verify_site_architect_local_start_v1(uuid,text,text,bytea) TO b3policy;
INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id)
VALUES ('b3policy','mcp-fixture');
INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
VALUES ('topic|shop|delivery','mcp-fixture');
INSERT INTO pipeline.site_architect_execution_policies_v1(
    start_role,context_key,tenant_id,principal_id,revision,enabled,allowed_effects,
    max_source_bytes,max_effect_dispatches,max_run_seconds,max_voyage_run_cost_micros
) VALUES ('b3policy','topic|shop|delivery','mcp-fixture','mcp-b3-fixture',1,false,
    ARRAY['postgres.knowledge.schema.read'],524288,1,30,0);
COMMIT;
