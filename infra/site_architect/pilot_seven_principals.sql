-- Windows B siteArchitect pilot: DBA-only role/ACL preparation, no credentials.
-- Run manually on the isolated pilot PostgreSQL database using psql -X
-- -v ON_ERROR_STOP=1 -1 -f infra/site_architect/pilot_seven_principals.sql.
-- Re-runnable. This file cannot approve an Access user, attest a raw page,
-- issue a one-use grant, or grant Temporal Start. New roles are NOLOGIN,
-- with no password; an independent DBA must later enable each distinct
-- LOGIN with separately managed credentials and verify their identity.

DO $pilot_preconditions$
DECLARE
    pilot_role name;
    role_meta record;
    roles name[] := ARRAY[
      'sa_pilot_business', 'sa_pilot_source', 'sa_pilot_approver',
      'sa_pilot_request_issuer', 'sa_pilot_operator', 'sa_pilot_reader',
      'sa_pilot_status']::name[];
BEGIN
    IF NOT (SELECT rolsuper FROM pg_catalog.pg_roles WHERE rolname = session_user)
       OR current_user <> session_user THEN
        RAISE EXCEPTION 'dedicated DBA superuser LOGIN required to prepare pilot SQL identities';
    END IF;
    IF current_database() <> 'alegria' THEN
        RAISE EXCEPTION 'wrong database; expected alegria pilot PostgreSQL database';
    END IF;
    IF to_regclass('pipeline.tenant_role_ownership') IS NULL OR
       to_regclass('pipeline.tenant_context_ownership') IS NULL OR
       to_regclass('pipeline.operation_dag_one_step_request_grants_v1') IS NULL OR
       to_regclass('pipeline.operation_dag_one_step_principal_policies_v1') IS NULL OR
       to_regclass('pipeline.operation_dag_one_step_start_principals_v1') IS NULL OR
       to_regclass('pipeline.operation_dag_external_source_attestations_v1') IS NULL OR
       to_regclass('raw.pages') IS NULL THEN
        RAISE EXCEPTION 'authoritative native admission migrations must be applied first';
    END IF;
    -- The marker is DBA-owned, never granted to any pilot LOGIN. A role with
    -- the right *name* and tenant row is insufficient evidence of provenance:
    -- only this file may introduce a newly created OID into the marker.
    CREATE TABLE IF NOT EXISTS pipeline.site_architect_pilot_role_provision_v1 (
        role_name name PRIMARY KEY,
        role_oid oid NOT NULL UNIQUE,
        tenant_id text NOT NULL CHECK (tenant_id = 'site-architect-pilot'),
        bootstrap_revision smallint NOT NULL CHECK (bootstrap_revision = 1),
        provisioned_by name NOT NULL DEFAULT session_user,
        provisioned_at timestamptz NOT NULL DEFAULT clock_timestamp()
    );
    IF NOT EXISTS (
        SELECT 1 FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_roles r ON r.oid = c.relowner
        WHERE c.oid = 'pipeline.site_architect_pilot_role_provision_v1'::regclass
          AND c.relkind = 'r' AND r.rolsuper
    ) THEN
        RAISE EXCEPTION 'pilot role provenance marker must be a DBA-owned table';
    END IF;
    FOREACH pilot_role IN ARRAY roles LOOP
        IF NOT EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = pilot_role) THEN
            EXECUTE format('CREATE ROLE %I NOLOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE NOCREATEDB NOREPLICATION PASSWORD NULL', pilot_role);
            INSERT INTO pipeline.site_architect_pilot_role_provision_v1
                (role_name,role_oid,tenant_id,bootstrap_revision)
            SELECT pilot_role, oid, 'site-architect-pilot', 1
              FROM pg_catalog.pg_roles WHERE rolname = pilot_role;
        ELSIF NOT EXISTS (
            SELECT 1 FROM pipeline.site_architect_pilot_role_provision_v1 m
            JOIN pg_catalog.pg_roles r ON r.oid = m.role_oid
            WHERE m.role_name = pilot_role AND r.rolname = pilot_role
              AND m.tenant_id = 'site-architect-pilot'
              AND m.bootstrap_revision = 1
        ) THEN
            RAISE EXCEPTION 'pre-existing or replaced unmarked SQL role; refuse name collision: %', pilot_role;
        END IF;
        SELECT rol.oid, rol.rolsuper, rol.rolinherit, rol.rolbypassrls,
               rol.rolcreaterole, rol.rolcreatedb, rol.rolreplication
          INTO STRICT role_meta
          FROM pg_catalog.pg_roles rol WHERE rol.rolname = pilot_role;
        IF role_meta.rolsuper OR role_meta.rolinherit OR role_meta.rolbypassrls OR
           role_meta.rolcreaterole OR role_meta.rolcreatedb OR role_meta.rolreplication OR
           EXISTS (SELECT 1 FROM pg_catalog.pg_auth_members WHERE member = role_meta.oid) OR
           EXISTS (SELECT 1 FROM pg_catalog.pg_auth_members WHERE roleid = role_meta.oid) THEN
            RAISE EXCEPTION 'SQL pilot role has unsafe flags or role membership: %', pilot_role;
        END IF;
    END LOOP;
    -- Context and user principal policy are NOT created by this role script.
    -- Their independent DBA approval depends on a real Access authentication.
    INSERT INTO pipeline.tenant_role_ownership(role_name, tenant_id)
      SELECT unnest(roles), 'site-architect-pilot'
      ON CONFLICT (role_name) DO NOTHING;
    IF (SELECT count(*) FROM pipeline.tenant_role_ownership
          WHERE role_name = ANY(roles) AND tenant_id = 'site-architect-pilot') <> 7 THEN
        RAISE EXCEPTION 'one or more roles are already bound to a different tenant';
    END IF;
    EXECUTE format('GRANT CONNECT ON DATABASE %I TO %s', current_database(),
        (SELECT string_agg(quote_ident(role_name::text), ',')
           FROM unnest(roles) AS role_values(role_name)));
END;
$pilot_preconditions$;

REVOKE ALL ON pipeline.site_architect_pilot_role_provision_v1 FROM PUBLIC;

GRANT USAGE ON SCHEMA pipeline TO
    sa_pilot_business,sa_pilot_source,sa_pilot_approver,sa_pilot_request_issuer,
    sa_pilot_operator,sa_pilot_reader,sa_pilot_status;
GRANT USAGE ON SCHEMA raw TO sa_pilot_source;
GRANT SELECT ON raw.pages TO sa_pilot_source;
GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO sa_pilot_business;
GRANT INSERT,UPDATE(revoked_at)
    ON pipeline.operation_dag_external_source_attestations_v1 TO sa_pilot_source;
GRANT INSERT ON pipeline.operation_dag_one_step_request_approvals_v1 TO sa_pilot_approver;
GRANT SELECT ON pipeline.operation_dag_one_step_request_approvals_v1,
    pipeline.operation_dag_one_step_principal_policies_v1 TO sa_pilot_request_issuer;
GRANT INSERT ON pipeline.operation_dag_one_step_request_grants_v1 TO sa_pilot_request_issuer;
GRANT SELECT ON pipeline.operation_dag_business_runs_v1,
    pipeline.operation_dag_external_source_attestations_v1 TO sa_pilot_reader;
GRANT SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO sa_pilot_operator;
GRANT SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO sa_pilot_status;
GRANT EXECUTE ON FUNCTION pipeline.one_step_limits_valid_v1(jsonb),
    pipeline.one_step_expected_valid_v1(jsonb,text)
    TO sa_pilot_approver,sa_pilot_request_issuer;
GRANT EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(
    uuid,uuid,text,text,text,text,text,uuid),
    pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid),
    pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text)
    TO sa_pilot_operator;

DO $pilot_assertion$
DECLARE
    audit_role name;
    audit_table text;
    audit_function text;
    audit_privilege text;
    audit_column record;
    expected_access boolean;
    actual_access boolean;
BEGIN
    -- Audit every DML/table-level right, plus *every column* privilege on
    -- every controlled relation. has_table_privilege alone misses malicious
    -- UPDATE(column) on a pre-existing role with the right name.
    FOR audit_role IN SELECT unnest(ARRAY[
        'sa_pilot_business', 'sa_pilot_source', 'sa_pilot_approver',
        'sa_pilot_request_issuer', 'sa_pilot_operator', 'sa_pilot_reader',
        'sa_pilot_status']::name[])
    LOOP
      FOR audit_table IN SELECT unnest(ARRAY[
          'pipeline.operation_dag_business_runs_v1',
          'pipeline.operation_dag_external_source_attestations_v1',
          'pipeline.operation_dag_one_step_request_approvals_v1',
          'pipeline.operation_dag_one_step_request_grants_v1',
          'pipeline.operation_dag_one_step_principal_policies_v1',
          'pipeline.operation_dag_one_step_start_principals_v1',
          'pipeline.tenant_role_ownership',
          'pipeline.tenant_context_ownership',
          'pipeline.site_architect_pilot_role_provision_v1',
          'raw.pages']::text[])
      LOOP
        FOREACH audit_privilege IN ARRAY ARRAY[
            'SELECT','INSERT','UPDATE','DELETE','TRUNCATE','REFERENCES','TRIGGER']
        LOOP
          SELECT EXISTS (
            SELECT 1 FROM (VALUES
              ('sa_pilot_business', 'pipeline.operation_dag_business_runs_v1', 'INSERT'),
              ('sa_pilot_source', 'pipeline.operation_dag_external_source_attestations_v1', 'INSERT'),
              ('sa_pilot_source', 'raw.pages', 'SELECT'),
              ('sa_pilot_approver', 'pipeline.operation_dag_one_step_request_approvals_v1', 'INSERT'),
              ('sa_pilot_request_issuer', 'pipeline.operation_dag_one_step_request_approvals_v1', 'SELECT'),
              ('sa_pilot_request_issuer', 'pipeline.operation_dag_one_step_principal_policies_v1', 'SELECT'),
              ('sa_pilot_request_issuer', 'pipeline.operation_dag_one_step_request_grants_v1', 'INSERT'),
              ('sa_pilot_operator', 'pipeline.operation_dag_one_step_request_grants_v1', 'SELECT'),
              ('sa_pilot_reader', 'pipeline.operation_dag_business_runs_v1', 'SELECT'),
              ('sa_pilot_reader', 'pipeline.operation_dag_external_source_attestations_v1', 'SELECT'),
              ('sa_pilot_status', 'pipeline.operation_dag_one_step_request_grants_v1', 'SELECT')
            ) AS allowed(role_name, relation_name, privilege_name)
            WHERE allowed.role_name = audit_role::text
              AND allowed.relation_name = audit_table
              AND allowed.privilege_name = audit_privilege
          ) INTO expected_access;
          actual_access := has_table_privilege(audit_role, audit_table, audit_privilege);
          IF actual_access IS DISTINCT FROM expected_access THEN
            RAISE EXCEPTION 'unapproved table privilege: role=%, table=%, privilege=%',
                audit_role, audit_table, audit_privilege;
          END IF;
        END LOOP;
        -- Table SELECT/INSERT etc. also imply column rights. The only
        -- exception is source attestation UPDATE(revoked_at), never a full
        -- UPDATE grant and never UPDATE on raw.pages.
        FOR audit_column IN
            SELECT attname FROM pg_catalog.pg_attribute
             WHERE attrelid = audit_table::regclass AND attnum > 0 AND NOT attisdropped
        LOOP
          FOREACH audit_privilege IN ARRAY ARRAY[
              'SELECT','INSERT','UPDATE','REFERENCES']
          LOOP
            SELECT EXISTS (
              SELECT 1 FROM (VALUES
                ('sa_pilot_business', 'pipeline.operation_dag_business_runs_v1', 'INSERT'),
                ('sa_pilot_source', 'pipeline.operation_dag_external_source_attestations_v1', 'INSERT'),
                ('sa_pilot_source', 'raw.pages', 'SELECT'),
                ('sa_pilot_approver', 'pipeline.operation_dag_one_step_request_approvals_v1', 'INSERT'),
                ('sa_pilot_request_issuer', 'pipeline.operation_dag_one_step_request_approvals_v1', 'SELECT'),
                ('sa_pilot_request_issuer', 'pipeline.operation_dag_one_step_principal_policies_v1', 'SELECT'),
                ('sa_pilot_request_issuer', 'pipeline.operation_dag_one_step_request_grants_v1', 'INSERT'),
                ('sa_pilot_operator', 'pipeline.operation_dag_one_step_request_grants_v1', 'SELECT'),
                ('sa_pilot_reader', 'pipeline.operation_dag_business_runs_v1', 'SELECT'),
                ('sa_pilot_reader', 'pipeline.operation_dag_external_source_attestations_v1', 'SELECT'),
                ('sa_pilot_status', 'pipeline.operation_dag_one_step_request_grants_v1', 'SELECT')
              ) AS allowed(role_name, relation_name, privilege_name)
              WHERE allowed.role_name = audit_role::text
                AND allowed.relation_name = audit_table
                AND allowed.privilege_name = audit_privilege
            ) OR (
              audit_role = 'sa_pilot_source' AND
              audit_table = 'pipeline.operation_dag_external_source_attestations_v1' AND
              audit_privilege = 'UPDATE' AND audit_column.attname = 'revoked_at'
            ) INTO expected_access;
            actual_access := has_column_privilege(
                audit_role, audit_table, audit_column.attname, audit_privilege);
            IF actual_access IS DISTINCT FROM expected_access THEN
              RAISE EXCEPTION 'unapproved column privilege: role=%, table=%, column=%, privilege=%',
                  audit_role, audit_table, audit_column.attname, audit_privilege;
            END IF;
          END LOOP;
        END LOOP;
      END LOOP;
      IF has_schema_privilege(audit_role,'raw','USAGE') IS DISTINCT FROM
          (audit_role = 'sa_pilot_source') OR
         NOT has_schema_privilege(audit_role,'pipeline','USAGE') OR
         has_schema_privilege(audit_role,'raw','CREATE') OR
         has_schema_privilege(audit_role,'pipeline','CREATE') OR
         has_database_privilege(audit_role,current_database(),'CREATE') THEN
         RAISE EXCEPTION 'unapproved schema privilege: role=%', audit_role;
      END IF;
      FOR audit_function IN SELECT unnest(ARRAY[
          'pipeline.one_step_limits_valid_v1(jsonb)',
          'pipeline.one_step_limits_within_v1(jsonb,jsonb)',
          'pipeline.one_step_expected_valid_v1(jsonb,text)',
          'pipeline.guard_one_step_dba_provision_v1()',
          'pipeline.one_step_is_separate_login_v1()',
          'pipeline.guard_operation_dag_one_step_approval_v1()',
          'pipeline.guard_operation_dag_one_step_grant_v1()',
          'pipeline.guard_operation_dag_business_run_v1()',
          'pipeline.guard_operation_dag_external_source_attestation_v1()',
          'pipeline.guard_operation_dag_run_governance_v2()',
          'pipeline.guard_v1_run_against_active_v2()',
          'pipeline.operation_dag_governance_matches_v2(uuid,text,text,text,text,text,text,boolean)',
          'pipeline.consume_pg_vector_projection_owner_v2(uuid,uuid,text,text,text,text,text,text,text,text,text,text,text,bytea)',
          'pipeline.operation_artifact_receipt_matches_v2(uuid,text,uuid,text,text,text,text,text,text,text,text,text,text,jsonb)',
          'pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid)',
          'pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid)',
          'pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text)'
      ]::text[])
      LOOP
        expected_access := (
            audit_role IN ('sa_pilot_approver','sa_pilot_request_issuer') AND
            audit_function IN ('pipeline.one_step_limits_valid_v1(jsonb)',
                'pipeline.one_step_expected_valid_v1(jsonb,text)')
        ) OR (
            audit_role = 'sa_pilot_operator' AND
            audit_function IN (
                'pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid)',
                'pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid)',
                'pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text)')
        );
        actual_access := has_function_privilege(audit_role, audit_function, 'EXECUTE');
        IF actual_access IS DISTINCT FROM expected_access THEN
          RAISE EXCEPTION 'unapproved function EXECUTE: role=%, signature=%',
              audit_role, audit_function;
        END IF;
      END LOOP;
    END LOOP;
END;
$pilot_assertion$;

-- All seven roles still need different externally provisioned LOGIN secrets.
-- This script never grants a principal policy, creates synthetic source data,
-- inserts business-run approval, accepts Access proof or starts a workflow.
