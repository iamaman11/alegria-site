-- Isolated acceptance database only. Use after web-fixture.sql.
BEGIN;
SELECT format('CREATE ROLE b3editorial LOGIN NOINHERIT PASSWORD %L', :'pass')
WHERE NOT EXISTS(SELECT FROM pg_roles WHERE rolname='b3editorial')
\gexec
GRANT USAGE ON SCHEMA pipeline TO b3editorial;
INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES('b3editorial','mcp-fixture');
GRANT EXECUTE ON FUNCTION
    pipeline.begin_editorial_generation_v1(uuid,text,text,text,bytea,bytea,bytea,text,text,text),
    pipeline.confirm_editorial_generation_v1(uuid,uuid,text,bytea,bytea,bigint,integer,bigint),
    pipeline.read_editorial_generation_admission_v1(uuid,text,bytea,bytea),
    pipeline.read_editorial_generation_receipt_v1(uuid,text,text,text),
    pipeline.begin_editorial_suggestion_v1(uuid,text,bytea,bytea,text,text,text,bytea),
    pipeline.confirm_editorial_suggestion_v1(uuid,text,bytea,bytea,bigint,integer,bigint)
    TO b3editorial;
UPDATE pipeline.site_architect_execution_policies_v1
SET revision=revision+1, allowed_effects=allowed_effects || ARRAY['editorial.provider.suggest','postgres.evidence.source_policy.commit']
WHERE start_role='b3policy' AND context_key='workspace|accept';
COMMIT;
