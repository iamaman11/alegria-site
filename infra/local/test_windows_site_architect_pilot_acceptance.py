"""Static safety contract for the independent Windows B ACQ-01 pilot preparation.

Runs without Windows, Docker, PostgreSQL, network, SQL credentials or Temporal.
The physical end-to-end PostgreSQL/Temporal grant test remains the positive
runtime authority check; this file guards the checked-in operator boundary.
"""

import pathlib
import re
import unittest


ROOT = pathlib.Path(__file__).resolve().parents[2]
WINDOWS = (ROOT / "infra/local/windows_site_architect_pilot_acceptance.ps1").read_text()
ROLES = (ROOT / "infra/site_architect/pilot_seven_principals.sql").read_text()
DOCS = (ROOT / "infra/site_architect/README.md").read_text()
NATIVE = (
    ROOT / "app/rust/services/temporal_acquisition_pure/src/pilot_classify_fixture_json.rs"
).read_text()

PRINCIPALS = (
    "sa_pilot_business",
    "sa_pilot_source",
    "sa_pilot_approver",
    "sa_pilot_request_issuer",
    "sa_pilot_operator",
    "sa_pilot_reader",
    "sa_pilot_status",
)


class OfflineFixtureBoundary(unittest.TestCase):
    def test_export_is_explicit_offline_with_no_temporal_or_sql_credentials(self):
        self.assertIn("[ValidateSet('Plan', 'ExportFixture')]", WINDOWS)
        self.assertIn("[string]$Action = 'Plan'", WINDOWS)
        self.assertIn("'--network','none'", WINDOWS)
        self.assertIn("'--read-only','--cap-drop','ALL'", WINDOWS)
        self.assertIn("'--security-opt','no-new-privileges'", WINDOWS)
        self.assertIn("--export-pilot-classify-fixture-v1", WINDOWS)
        self.assertIn("[IO.FileMode]::CreateNew", WINDOWS)
        self.assertIn("$acl.AreAccessRulesProtected", WINDOWS)
        self.assertIn("$ownerInfo.HostConfig.NetworkMode -cne $script:isolatedNetwork", WINDOWS)
        self.assertIn(".Config.Labels.'by.alegria.source-head-sha'", WINDOWS)
        self.assertNotRegex(WINDOWS, r"(?im)^\s*&\s*\$docker\s+(?:build|compose|exec|pull|push)\b")
        self.assertNotRegex(WINDOWS, r"(?i)DATABASE_URL_FILE|\bPGPASSWORD\b|\bStart-Workflow\b")
        self.assertNotIn("--issue-request-v1", WINDOWS)
        self.assertNotIn("--issue-source-v1", WINDOWS)
        self.assertNotIn("type=bind", WINDOWS)
        self.assertIn("'--export-pilot-classify-fixture-v1','-'", WINDOWS)
        self.assertIn("-StandardInput $fixtureInput", WINDOWS)

    def test_native_fixture_contract_matches_operator_checks(self):
        self.assertIn('const PILOT_TENANT: &str = "site-architect-pilot"', NATIVE)
        self.assertIn('"synthetic_fixture_not_authorized_not_started"', NATIVE)
        self.assertIn(".example.test/approved-directory", NATIVE)
        self.assertIn("max_provider_requests: 0", NATIVE)
        self.assertIn("max_effect_dispatches: 0", NATIVE)
        self.assertIn("max_charge_minor_units: 0", NATIVE)
        for required in (
            "synthetic_fixture_not_authorized_not_started",
            "site-architect-pilot",
            "acquisition.classify_source_page",
            "max_provider_requests -ne 0",
            "max_effect_dispatches -ne 0",
            "max_charge_minor_units -ne 0",
            "@($Fixture.run.plan.nodes).Count -ne 1",
        ):
            self.assertIn(required, WINDOWS)


class IndependentSqlOwners(unittest.TestCase):
    def test_audited_function_signatures_match_native_migrations_and_public_is_revoked(self):
        # Verify the SQL grant-audit catalog against the canonical migrations,
        # so a wrong manually typed signature cannot make a live DBA bootstrap
        # fail halfway through after CREATE ROLE/GRANT.
        block = re.search(
            r"FOR audit_function IN SELECT unnest\(ARRAY\[(.*?)\]::text\[\]\)",
            ROLES,
            re.DOTALL,
        )
        self.assertIsNotNone(block)
        audited = set(re.findall(r"'(pipeline\.[a-z0-9_]+\([^']*\))'", block.group(1)))
        self.assertEqual(len(audited), 17, "function ACL audit count unexpectedly changed")
        migrations = "\n".join(
            path.read_text()
            for path in sorted((ROOT / "app/db/migrations").glob("*.sql"))
        )
        declared = {}
        revoked = set()
        for name, arguments in re.findall(
            r"(?i)\bCREATE\s+FUNCTION\s+(pipeline\.[a-z0-9_]+)\s*\((.*?)\)\s*RETURNS\b",
            migrations,
            re.DOTALL,
        ):
            types = [
                argument.strip().split()[-1].lower()
                for argument in arguments.split(",")
                if argument.strip()
            ]
            signature = f"{name.lower()}({','.join(types)})"
            declared[signature] = name
        for name, arguments in re.findall(
            r"(?i)\bREVOKE\s+ALL\s+ON\s+FUNCTION\s+"
            r"(pipeline\.[a-z0-9_]+)\s*\((.*?)\)\s+FROM\s+PUBLIC\s*;",
            migrations,
            re.DOTALL,
        ):
            types = [part.strip().lower() for part in arguments.split(",") if part.strip()]
            revoked.add(f"{name.lower()}({','.join(types)})")
        self.assertEqual(audited - declared.keys(), set(), "audited signature absent from migration")
        self.assertEqual(audited - revoked, set(), "audited function accidentally executable by PUBLIC")

    def test_all_seven_have_no_initial_login_and_no_password(self):
        for principal in PRINCIPALS:
            self.assertIn(f"'{principal}'", ROLES)
        self.assertIn("CREATE ROLE %I NOLOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS", ROLES)
        self.assertIn("NOCREATEROLE NOCREATEDB NOREPLICATION PASSWORD NULL", ROLES)
        self.assertIn("pg_catalog.pg_auth_members", ROLES)
        self.assertIn("current_user <> session_user", ROLES)
        self.assertIn("tenant_role_ownership", ROLES)
        self.assertIn("'site-architect-pilot'", ROLES)
        self.assertIn("site_architect_pilot_role_provision_v1", ROLES)
        self.assertIn("role_oid oid NOT NULL UNIQUE", ROLES)
        self.assertIn("m.bootstrap_revision = 1", ROLES)
        self.assertIn("r.oid = m.role_oid", ROLES)
        self.assertIn("pre-existing or replaced unmarked SQL role", ROLES)
        self.assertLess(
            ROLES.index("dedicated DBA superuser LOGIN required"),
            ROLES.index("CREATE TABLE IF NOT EXISTS pipeline.site_architect_pilot_role_provision_v1"),
        )
        self.assertEqual(len(PRINCIPALS), len(set(PRINCIPALS)))

    def test_authorities_remain_independent_and_status_is_non_mutating(self):
        for positive in (
            "GRANT SELECT ON raw.pages TO sa_pilot_source",
            "GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO sa_pilot_business",
            "TO sa_pilot_approver",
            "TO sa_pilot_request_issuer",
            "TO sa_pilot_operator",
            "TO sa_pilot_status",
            "has_schema_privilege(audit_role,'raw','USAGE')",
            "has_table_privilege(audit_role, audit_table, audit_privilege)",
            "has_column_privilege(",
            "has_function_privilege(audit_role, audit_function, 'EXECUTE')",
            "has_schema_privilege(audit_role,'raw','CREATE')",
            "has_schema_privilege(audit_role,'pipeline','CREATE')",
            "has_database_privilege(audit_role,current_database(),'CREATE')",
        ):
            self.assertIn(positive, ROLES)
        # NO fixture, approval, grant, or Start is ever emitted by the DBA
        # bootstrap. Only the immutable tenant <-> SQL LOGIN binding is written.
        for forbidden in (
            r"(?i)\bINSERT\s+INTO\s+pipeline\.operation_dag_one_step_request_approvals_v1",
            r"(?i)\bINSERT\s+INTO\s+pipeline\.operation_dag_one_step_request_grants_v1",
            r"(?i)\bINSERT\s+INTO\s+raw\.pages",
            r"(?i)\bINSERT\s+INTO\s+pipeline\.operation_dag_one_step_principal_policies_v1",
            r"(?i)\bALTER\s+ROLE\s+\w+\s+LOGIN",
        ):
            self.assertNotRegex(ROLES, forbidden)
        # Reused names are not enough: a DBA-owned OID provenance marker plus
        # every table/column/function ACL is checked, including column UPDATE.
        for required in (
            "unapproved table privilege",
            "unapproved column privilege",
            "unapproved function EXECUTE",
            "'SELECT','INSERT','UPDATE','DELETE','TRUNCATE','REFERENCES','TRIGGER'",
            "'SELECT','INSERT','UPDATE','REFERENCES'",
            "audit_column.attname = 'revoked_at'",
            "pipeline.operation_dag_one_step_start_principals_v1",
            "pipeline.tenant_context_ownership",
            "pipeline.site_architect_pilot_role_provision_v1",
            "pipeline.one_step_limits_within_v1(jsonb,jsonb)",
            "pipeline.guard_operation_dag_one_step_grant_v1()",
            "pipeline.guard_operation_dag_external_source_attestation_v1()",
        ):
            self.assertIn(required, ROLES)

    def test_docs_preserve_independent_authorization_and_no_live_start(self):
        self.assertIn("pilot_seven_principals.sql", DOCS)
        self.assertIn("windows_site_architect_pilot_acceptance.ps1", DOCS)
        self.assertIn("start_outcome_unknown", DOCS)
        self.assertIn("`reserved_by`", DOCS)
        self.assertIn("NO-GO", DOCS)


if __name__ == "__main__":
    unittest.main()
