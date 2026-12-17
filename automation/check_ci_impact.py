#!/usr/bin/env python3
"""Offline regression fixtures for the Rust dependency impact analyzer."""

from __future__ import annotations

import unittest
import json
import re
import tomllib
from tempfile import TemporaryDirectory
from pathlib import Path
from unittest.mock import patch

from ci_impact import (
    E2E_ARCH_SHARDS, E2E_SHARD_RUNS, E2E_VERIFY_SHARDS,
    E2E_RUNNER_PARTITIONS, E2E_PG_SHARDS, E2E_OUTBOX_SHARDS, E2E_QDRANT_SHARDS,
    PG_EFFECT_SHARDS, PG_EFFECT_TEST_NAMES,
    FULL_CI_PR_OWNERS, FULL_VERIFY_E2E_SUITES, SUITE_OWNERS, TRUTH_FIXTURE_PREFIX,
    WORKER_E2E_PREPARE, analyze, changed_paths,
    affected_crates_for_lock_change, declared_workspace_owners, parsed_lock_graph,
    e2e_shard_commands_for_report,
    main_cache_prime_required,
    scoped_native_e2e_suites_for_report, scoped_native_e2e_routes_for_report,
    suite_commands_by_ci_job, suite_commands_for_report, suite_environment_for_report,
    truth_fixture_ids_for_paths,
    worker_release_decision, workspace_graph,
)
from dev_rust_feedback import commands_for_report
from run_main_cache_prime import prime_commands_for_report, release_dependency_commands_for_report
from scoped_ci_artifacts import FULL_RELEASE_COMMANDS
from run_workspace_tests import workspace_test_groups, test_command
from run_scoped_cargo_feedback import require_clean_truth_filter_environment

NONTRUTH_FULL_CI_OWNERS = set(FULL_CI_PR_OWNERS) - {"rust-e2e-truth-harness", "rust-truth-e2e"}


class ImpactFixtures(unittest.TestCase):
    def setUp(self) -> None:
        self.root = Path("/synthetic/repo")
        self.owners = {
            "app/rust/crates/contracts": "contracts",
            "app/rust/crates/primitives": "primitives",
            "app/rust/crates/graph_neo4j": "graph_neo4j",
            "app/rust/crates/http_client": "http_client",
            "app/rust/crates/infrastructure": "infrastructure",
            "app/rust/crates/runtime_composition": "runtime_composition",
            "app/rust/crates/integration_harness": "integration_harness",
            "app/rust/crates/integration_outbox_e2e": "integration_outbox_e2e",
            "app/rust/crates/integration_pg_v3_e2e": "integration_pg_v3_e2e",
            "app/rust/crates/integration_graph_e2e": "integration_graph_e2e",
            "app/rust/crates/integration_qdrant_e2e": "integration_qdrant_e2e",
            "app/rust/crates/integration_qdrant_temporal_e2e": "integration_qdrant_temporal_e2e",
            "app/rust/crates/integration_pg_app_e2e": "integration_pg_app_e2e",
            "app/rust/crates/integration_temporal_e2e": "integration_temporal_e2e",
            "app/rust/crates/runtime_models": "runtime_models",
            "app/rust/crates/seo_application": "seo_application",
            "app/rust/crates/seo_domain": "seo_domain",
            "app/rust/crates/seo_ports": "seo_ports",
            "app/rust/crates/seo_steps": "seo_steps",
            "app/rust/crates/vector_qdrant": "vector_qdrant",
            "app/rust/services/gsc_sync": "gsc_sync",
            "app/rust/services/cli_tools": "cli_tools",
            "app/rust/services/analytics_svc": "analytics_svc",
            "app/rust/services/temporal": "temporal_worker",
            "app/rust/services/outbox_worker": "outbox_worker",
        }
        self.reverse = {
            "contracts": {"primitives"},
            "primitives": {"temporal_worker"},
            "graph_neo4j": {"analytics_svc", "temporal_worker", "runtime_composition"},
            "http_client": {"gsc_sync"},
            "infrastructure": {"runtime_composition"},
            "runtime_composition": {"temporal_worker", "outbox_worker", "integration_harness"},
            "integration_harness": set(),
            "integration_outbox_e2e": set(),
            "integration_pg_v3_e2e": set(),
            "integration_graph_e2e": set(),
            "integration_qdrant_e2e": set(),
            "integration_qdrant_temporal_e2e": set(),
            "integration_pg_app_e2e": set(),
            "integration_temporal_e2e": set(),
            "runtime_models": {"seo_steps", "seo_application"},
            "seo_application": set(),
            "seo_domain": {"seo_application", "seo_ports"},
            "seo_ports": set(),
            "seo_steps": {"seo_application", "temporal_worker"},
            "vector_qdrant": {"temporal_worker", "runtime_composition"},
            "gsc_sync": set(),
            "cli_tools": set(),
            "analytics_svc": set(),
            "temporal_worker": set(),
            "outbox_worker": set(),
        }

    def test_workspace_default_test_groups_cover_every_cargo_member_once(self) -> None:
        workspace = self.root / "app/rust"
        metadata = self.cargo_metadata()
        groups = workspace_test_groups(metadata, workspace)
        self.assertEqual(set(groups["crates"]) | set(groups["services"]), set(self.owners.values()))
        self.assertFalse(set(groups["crates"]) & set(groups["services"]))
        for group, names in groups.items():
            command = test_command(groups, group)
            self.assertEqual(command[:4], ["cargo", "test", "--locked", "--timings"])
            self.assertEqual(command[5::2], names)
            self.assertNotIn("--lib", command)
            self.assertNotIn("--no-run", command)
        with self.assertRaisesRegex(ValueError, "partition incomplete"):
            workspace_test_groups({**metadata, "workspace_members":
                                   [*metadata["workspace_members"], "missing"]}, workspace)
        bad = {**metadata, "packages": [
            {**metadata["packages"][0], "manifest_path": str(workspace / "unknown/pkg/Cargo.toml")},
            *metadata["packages"][1:],
        ]}
        with self.assertRaisesRegex(ValueError, "unreviewed"):
            workspace_test_groups(bad, workspace)

    def cargo_metadata(self) -> dict:
        # Cargo metadata's target kinds, not a second manually maintained
        # Cargo dependency graph, decide what can produce reusable rlibs.
        binary_only = {"cli_tools", "gsc_sync", "temporal_worker", "analytics_svc"}
        packages = [
            {
                "id": f"workspace#{name}",
                "name": name,
                "manifest_path": str(self.root / path / "Cargo.toml"),
                "targets": [{"kind": ["bin" if name in binary_only else "lib"]}],
            }
            for path, name in self.owners.items()
        ]
        return {
            "workspace_members": [pkg["id"] for pkg in packages],
            "packages": packages,
        }

    def impact(self, *paths: str, lock_snapshots: tuple[str, str] | None = None) -> dict:
        return analyze(
            list(paths), self.owners, self.reverse, head="HEAD", base="BASE",
            lock_snapshots=lock_snapshots,
        )

    def test_ci_only_main_merge_is_full_pr_but_not_a_new_worker_image(self) -> None:
        paths = [
            ".github/workflows/ci.yml", "automation/ci_impact.py", "automation/check_ci_impact.py",
            "automation/scoped_ci_artifacts.py", "automation/check_scoped_ci_artifacts.py",
            "automation/report_ci_critical_path.py", "automation/test_report_ci_critical_path.py",
            "automation/run_workspace_tests.py", "automation/check_sqlx_offline_contract.py",
        ]
        report = self.impact(*paths)
        self.assertEqual(report["scope"], "full")
        self.assertEqual(set(report["selected_ci_jobs"]), set(FULL_CI_PR_OWNERS) - {
            "rust-e2e-truth-harness", "rust-truth-e2e",
        })
        self.assertIn("temporal-worker", report["selected_images"])
        self.assertTrue(e2e_shard_commands_for_report(report)["graph"])
        decision = worker_release_decision(report, paths, manual=False)
        self.assertFalse(decision["worker_required"])
        self.assertEqual(decision["reason"], "ci_operator_maintenance_only")

    def test_windows_stack_lifecycle_is_native_operator_only(self) -> None:
        path = "infra/local/windows_stack.ps1"
        report = self.impact(path)
        self.assertEqual(report["scope"], "none")
        self.assertIn("windows-operator-smoke", report["selected_ci_jobs"])
        self.assertNotIn("rust-e2e-pg-harness", report["selected_ci_jobs"])
        decision = worker_release_decision(report, [path], manual=False)
        self.assertFalse(decision["worker_required"])

    def test_exact_mcp_tests_select_worker_checks_without_rust_or_release(self) -> None:
        for path in (
            "infra/cloudflare/site-architect-mcp/src/operation_views.test.ts",
            "infra/cloudflare/site-architect-mcp/src/run_outputs.test.ts",
            "infra/cloudflare/site-architect-mcp/src/saved_input.test.ts",
            "infra/cloudflare/site-architect-mcp/src/site_plan_view.test.ts",
            "infra/cloudflare/site-architect-mcp/test/worker-mcp.test.mjs",
        ):
            with self.subTest(path=path):
                report = self.impact(path)
                self.assertEqual(report["scope"], "none")
                self.assertEqual(report["selected_ci_jobs"], ["cloudflare-static-build"])
                self.assertFalse(report["selected_suites"])
                self.assertFalse(report["selected_images"])
                self.assertFalse(worker_release_decision(report, [path], manual=False)["worker_required"])
                self.assertFalse(main_cache_prime_required([path]))
                mixed = self.impact(path, "app/rust/Cargo.toml")
                self.assertEqual(mixed["scope"], "full")
                self.assertEqual(set(mixed["selected_ci_jobs"]), NONTRUTH_FULL_CI_OWNERS)
        for path in (
            "infra/cloudflare/site-architect-mcp/src/native.ts",
            "infra/cloudflare/site-architect-mcp/src/new.test.ts",
            "infra/cloudflare/site-architect-mcp/test/loopback-admission.ts",
            "infra/cloudflare/site-architect-mcp/package-lock.json",
        ):
            self.assertEqual(self.impact(path)["scope"], "full")

    def test_product_matrix_selects_cloud_mcp_guide_checks(self) -> None:
        report = self.impact(
            "app/rust/crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json"
        )
        self.assertIn("cloudflare-static-build", report["selected_ci_jobs"])

    def test_windows_staging_regressions_do_not_compile_rust(self) -> None:
        for path in (
            "automation/check_windows_staging_rollback.py",
            "automation/smoke_windows_staging_reconcile.ps1",
            "automation/smoke_windows_staging_docker_boundary.ps1",
            "automation/smoke_windows_staging_image_artifact.ps1",
        ):
            with self.subTest(path=path):
                report = self.impact(path)
                self.assertEqual(report["scope"], "none")
                self.assertEqual(set(report["selected_ci_jobs"]), {"verify", "windows-operator-smoke"})
                self.assertFalse(report["selected_suites"])
                self.assertFalse(worker_release_decision(report, [path], manual=False)["worker_required"])
        self.assertEqual(self.impact("infra/local/windows_staging_image.ps1")["scope"], "full")

    def test_site_architect_control_is_a_native_parser_only_input(self) -> None:
        path = "infra/local/windows_site_architect_control.ps1"
        report = self.impact(path)
        self.assertEqual(report["scope"], "none")
        self.assertEqual(set(report["selected_ci_jobs"]), {
            "verify", "windows-operator-smoke",
        })
        self.assertFalse(report["selected_suites"])
        decision = worker_release_decision(report, [path], manual=False)
        self.assertFalse(decision["worker_required"])
        # An unreviewed neighboring operator script must not inherit the
        # exact parser-backed exemption and silently lose a required owner.
        unknown = self.impact("infra/local/new_site_architect_control.ps1")
        self.assertEqual(unknown["scope"], "full")

    def test_site_architect_pilot_operators_have_offline_windows_owner(self) -> None:
        for path in (
            "infra/local/windows_site_architect_plan.ps1",
            "infra/local/windows_site_architect_images.ps1",
            "infra/local/windows_site_architect_image_verify.ps1",
            "infra/local/windows_site_architect_process.ps1",
            "infra/local/windows_site_architect_transport.ps1",
            "infra/local/windows_site_architect_pure_owners.ps1",
            "infra/local/windows_site_architect_direct_pure.ps1",
            "automation/smoke_windows_site_architect_image_artifact.ps1",
            "automation/smoke_windows_site_architect_direct_pure.ps1",
        ):
            with self.subTest(path=path):
                report = self.impact(path)
                self.assertEqual(report["scope"], "none")
                self.assertEqual(set(report["selected_ci_jobs"]), {
                    "verify", "windows-operator-smoke",
                })
                self.assertFalse(report["selected_suites"])
                self.assertFalse(worker_release_decision(report, [path], manual=False)["worker_required"])

    def test_site_architect_pilot_compose_avoids_unrelated_worker_image(self) -> None:
        for path in (
            "infra/site_architect/compose.transport-pilot.yml",
            "infra/site_architect/compose.pure-owners-pilot.yml",
        ):
            with self.subTest(path=path):
                report = self.impact(path)
                self.assertFalse(worker_release_decision(report, [path], manual=False)["worker_required"])

    def test_docker_control_pr_is_operator_only_without_worker_rebuild(self) -> None:
        paths = [
            "automation/check_ci_impact.py",
            "automation/ci_impact.py",
            "automation/smoke_windows_stack.ps1",
            "automation/smoke_windows_site_architect_image_artifact.ps1",
            "infra/local/README.md",
            "infra/local/windows_site_architect_control.ps1",
            "infra/local/windows_site_architect_plan.ps1",
            "infra/local/windows_site_architect_images.ps1",
            "infra/local/windows_site_architect_image_verify.ps1",
            "infra/local/windows_site_architect_process.ps1",
            "infra/local/windows_site_architect_pure_owners.ps1",
            "infra/local/windows_site_architect_direct_pure.ps1",
            "infra/local/windows_site_architect_transport.ps1",
            "automation/smoke_windows_site_architect_direct_pure.ps1",
            "infra/site_architect/compose.transport-pilot.yml",
            "infra/site_architect/compose.pure-owners-pilot.yml",
        ]
        report = self.impact(*paths)
        self.assertFalse(worker_release_decision(report, paths, manual=False)["worker_required"])

    def test_pr104_acquisition_and_reviewed_policy_edits_keep_all_live_suites(self) -> None:
        """Reproduce the seven-file PR #104 shape, including the real lock delta.

        The separate pure-owner binary is an isolated leaf; the exact known
        JSON policy/checker and operator README must not turn it into a global
        Cargo rebuild, but all dependent live suites (including PG to Acquisition) stay mandatory.
        """
        leaf = "temporal_acquisition_pure"
        owners = {**self.owners, "app/rust/services/temporal_acquisition_pure": leaf}
        reverse = {**self.reverse, leaf: set()}
        before = self.lock((leaf, "0.1.0", ("serde_json 1.0.0",)),
                           ("serde_json", "1.0.0", ()),
                           ("serde", "1.0.0", ()),
                           ("uuid", "1.0.0", ()))
        after = self.lock((leaf, "0.1.0", ("serde 1.0.0", "serde_json 1.0.0", "uuid 1.0.0")),
                          ("serde_json", "1.0.0", ()),
                          ("serde", "1.0.0", ()),
                          ("uuid", "1.0.0", ()))
        paths = [
            "app/rust/Cargo.lock",
            "app/rust/services/temporal_acquisition_pure/Cargo.toml",
            "app/rust/services/temporal_acquisition_pure/src/main.rs",
            "app/rust/services/temporal_acquisition_pure/src/pilot_classify_fixture_json.rs",
            "automation/check_json_boundary_policy.py",
            "automation/check_json_boundary_policy_tests.py",
            "infra/site_architect/README.md",
        ]
        report = analyze(paths, owners, reverse, head="HEAD", base="BASE",
                         lock_snapshots=(before, after))
        self.assertEqual(report["scope"], "scoped")
        self.assertFalse(report["full_scope_reasons"])
        self.assertEqual(report["affected_crates"], [leaf])
        self.assertEqual(set(report["selected_suites"]), {
            "acquisition_native_v2", "one_step_grant_native_v1", "semantic_pure_native_v2",
            "pg_effect_v3",
        })
        self.assertEqual(set(report["selected_ci_jobs"]), {
            "architecture-and-rust", "rust-scoped-cargo-tests", "rust-scoped-native-e2e",
            "rust-scoped-runtime-compiler", "rust-scoped-harness-compiler",
            "rust-security", "verify",
        })
        self.assertEqual(
            {name for name, _ in suite_commands_by_ci_job(report)["architecture-and-rust"]},
            set(report["selected_suites"]),
        )

    def test_scoped_native_matrix_is_exact_source_selected_suites(self) -> None:
        report = self.impact("app/rust/services/temporal/src/main.rs")
        self.assertEqual(report["scope"], "scoped")
        self.assertTrue(report["selected_suites"])
        self.assertEqual(
            scoped_native_e2e_suites_for_report(report),
            sorted(report["selected_suites"]),
        )
        self.assertIn("rust-scoped-native-e2e", report["selected_ci_jobs"])
        self.assertEqual(report["ci_job_status"]["rust-scoped-native-e2e"], "required")
        for name in ("rust-scoped-runtime-compiler", "rust-scoped-harness-compiler"):
            self.assertIn(name, report["selected_ci_jobs"])
            self.assertEqual(report["ci_job_status"][name], "required")

        google_scoped = self.impact("app/rust/services/gsc_sync/src/main.rs")
        self.assertEqual(google_scoped["scope"], "scoped")
        self.assertEqual(google_scoped["selected_suites"], ["pg_effect_v3"])
        for name in ("rust-scoped-native-e2e", "rust-scoped-runtime-compiler",
                     "rust-scoped-harness-compiler", "rust-scoped-cargo-tests"):
            self.assertIn(name, google_scoped["selected_ci_jobs"])
        self.assertEqual(scoped_native_e2e_suites_for_report(google_scoped), ["pg_effect_v3"])
        self.assertEqual(scoped_native_e2e_routes_for_report(google_scoped), list(PG_EFFECT_SHARDS))
        for source in ("docs/ARCHITECTURE_BOUNDARIES.md", "automation/ci_impact.py"):
            with self.subTest(source=source):
                other = self.impact(source)
                self.assertNotIn("rust-scoped-native-e2e", other["selected_ci_jobs"])
                self.assertNotIn("rust-scoped-runtime-compiler", other["selected_ci_jobs"])
                self.assertNotIn("rust-scoped-harness-compiler", other["selected_ci_jobs"])
                self.assertNotIn("rust-scoped-cargo-tests", other["selected_ci_jobs"])
                self.assertEqual(scoped_native_e2e_suites_for_report(other), ["not_applicable"])

    def test_scoped_native_matrix_rejects_missing_extra_stale_or_inconsistent_evidence(self) -> None:
        report = self.impact("app/rust/services/temporal/src/main.rs")
        self.assertGreaterEqual(len(report["selected_suites"]), 1)
        self.assertEqual(report["source_sha"], report["head_sha"])
        variants = [
            {**report, "selected_suites": report["selected_suites"][:-1]},
            {**report, "selected_suites": [*report["selected_suites"], "invented"]},
            {**report, "selected_suites": [*report["selected_suites"], report["selected_suites"][0]]},
            {**report, "source_sha": "stale-source"},
            {**report, "selected_ci_jobs": [job for job in report["selected_ci_jobs"]
                                            if job != "rust-scoped-native-e2e"]},
            {**report, "selected_ci_jobs": [job for job in report["selected_ci_jobs"]
                                            if job != "rust-scoped-runtime-compiler"]},
            {**report, "selected_ci_jobs": [job for job in report["selected_ci_jobs"]
                                            if job != "rust-scoped-harness-compiler"]},
            {**report, "selected_ci_jobs": [job for job in report["selected_ci_jobs"]
                                            if job != "rust-scoped-cargo-tests"]},
            {**report, "ci_job_status": {**report["ci_job_status"],
                                         "rust-scoped-native-e2e": "not_applicable"}},
            {**report, "selected_suites": [], "suite_reasons": {}},
            {**report, "mandatory_full_ci_gate": False},
        ]
        for index, invalid in enumerate(variants):
            with self.subTest(variant=index):
                with self.assertRaises(ValueError):
                    scoped_native_e2e_suites_for_report(invalid)

        full = self.impact("automation/ci_impact.py")
        self.assertEqual(full["scope"], "full")
        illegal_full = {**full, "selected_ci_jobs": [*full["selected_ci_jobs"],
                                                     "rust-scoped-native-e2e",
                                                     "rust-scoped-cargo-tests"],
                        "ci_job_status": {**full["ci_job_status"],
                                          "rust-scoped-native-e2e": "required",
                                          "rust-scoped-cargo-tests": "required"}}
        with self.assertRaises(ValueError):
            scoped_native_e2e_suites_for_report(illegal_full)

    def test_new_native_temporal_test_helper_fails_closed_to_real_cargo_package_suites(self) -> None:
        """An unlisted helper must not compile successfully while its E2E stays skipped."""
        crate = "integration_qdrant_temporal_e2e"
        owners = {**self.owners, f"app/rust/crates/{crate}": crate}
        reverse = {**self.reverse, crate: set()}
        path = f"app/rust/crates/{crate}/src/tests/new_one_node_helper.rs"
        report = analyze([path], owners, reverse, head="HEAD", base="BASE")
        expected = {
            name for name, rule in SUITE_OWNERS.items()
            if rule["command"][rule["command"].index("-p") + 1] == crate
        }
        self.assertEqual("scoped", report["scope"])
        self.assertGreater(len(expected), 1)
        self.assertEqual(expected, set(report["selected_suites"]))
        for name in expected:
            self.assertIn("unmapped source in native test package", " ".join(report["suite_reasons"][name]))

        # Existing independently owned test files keep the precise selection;
        # there is no blanket fan-out merely because a known E2E file changed.
        known = analyze(
            [f"app/rust/crates/{crate}/src/tests/native_temporal_truth_tests.rs"],
            owners, reverse, head="HEAD", base="BASE",
        )
        self.assertIn("truth_native_v2", known["selected_suites"])
        self.assertNotIn("dataforseo_native_v2", known["selected_suites"])

    def test_shared_real_provider_fixtures_fail_closed_across_both_e2e_crates(self) -> None:
        report = self.impact("app/rust/crates/integration_data_fixtures/src/postgres.rs")
        self.assertEqual(report["scope"], "full")
        self.assertEqual(set(report["selected_ci_jobs"]), set(FULL_CI_PR_OWNERS) - {
            "rust-e2e-truth-harness", "rust-truth-e2e",
        })
        self.assertIn("outbox_a14", report["selected_suites"])
        self.assertIn("knowledge_a13", report["selected_suites"])
        self.assertIn("pg_effect_v3", report["selected_suites"])
        self.assertIn("temporal_restart", report["selected_suites"])
        self.assertIn("graph_query", report["selected_suites"])
        self.assertNotIn("truth_certification", report["selected_suites"])
        shards = e2e_shard_commands_for_report(report)
        self.assertEqual(sum(count for rows in shards.values()
                             for _, _, _, count in rows), 60 + len(PG_EFFECT_TEST_NAMES))
        self.assertTrue(all(shards[shard] for shard in E2E_SHARD_RUNS
                            if shard != "truth_certification"))

    def test_full_ci_real_e2e_suites_are_partitioned_once_between_existing_owners(self) -> None:
        report = self.impact(".github/workflows/ci.yml", "app/rust/services/temporal/src/main.rs")
        self.assertEqual(report["scope"], "full")
        self.assertTrue({
            "rust-e2e-graph-harness", "rust-e2e-qdrant-harness", "rust-e2e-qdrant-temporal-harness",
            "rust-e2e-qdrant-effects-binaries", "rust-e2e-pg-app-harness",
            "rust-e2e-temporal-harness", "rust-e2e-pg-harness", "rust-e2e-outbox-harness",
            "rust-e2e-legacy-binaries", "rust-e2e-v3-binaries",
            "rust-graph-e2e", "rust-qdrant-e2e", "rust-qdrant-temporal-e2e",
            "rust-qdrant-temporal-legacy-e2e",
            "rust-pg-app-e2e", "rust-temporal-legacy-e2e",
            "rust-temporal-v3-e2e", "rust-outbox-e2e",
        } <= set(report["selected_ci_jobs"]))
        self.assertTrue(FULL_VERIFY_E2E_SUITES <= set(SUITE_OWNERS))
        assignments = suite_commands_by_ci_job(report)
        architecture = dict(assignments["architecture-and-rust"])
        verify = dict(assignments["verify"])
        selected = dict(suite_commands_for_report(report))
        self.assertFalse(set(architecture) & set(verify))
        self.assertEqual(architecture | verify, selected)
        self.assertEqual(set(verify), FULL_VERIFY_E2E_SUITES)
        self.assertIn("cms_review_revision", verify)
        self.assertIn("truth_adjudication_integrity", verify)
        self.assertIn("pure_dag_v3", verify)
        self.assertIn("pg_effect_v3", verify)
        self.assertNotIn("pure_dag_v3", architecture)
        self.assertNotIn("pg_effect_v3", architecture)
        self.assertIn("temporal_restart", architecture)
        self.assertIn("pg_temporal_v3", architecture)
        self.assertIn("temporal_qdrant_v8", architecture)
        for owner in ("pg_effect_v3", "pg_temporal_v3"):
            self.assertEqual(SUITE_OWNERS[owner]["command"][3], "integration_pg_v3_e2e")
        self.assertEqual(SUITE_OWNERS["outbox_a14"]["command"][3], "integration_outbox_e2e")
        package_owners = {
            "integration_harness": {"truth_certification"},
            "integration_graph_e2e": {"graph_query"},
            "integration_qdrant_e2e": {"knowledge_a13", "vector_projection", "vector_admitted_projection"},
            "integration_qdrant_temporal_e2e": {
                "temporal_qdrant_v8", "temporal_mixed_v6_contract", "temporal_mixed_v7_produced",
                "temporal_mixed_v2_native", "dataforseo_native_v2",
                "acquisition_native_v2", "one_step_grant_native_v1",
                "seo_steps_native_v2", "truth_native_v2", "mixed_pure_composition_native_v1",
                "semantic_pure_native_v2",
            },
            "integration_temporal_e2e": {"temporal_restart", "pure_dag_v3", "draft_qa_scenario"},
            "integration_pg_app_e2e": {"draft_qa_pg_persistence", "publishing_a17",
                                       "truth_adjudication_integrity", "cms_review_revision", "planning_atomicity",
                                       "dataforseo_owner_pg_v1", "dataforseo_paid_owner_pg_v2",
                                       "external_source_attestation_pg_v1",
                                       "one_step_grant_pg_v1"},
            "integration_pg_v3_e2e": {"pg_effect_v3", "pg_temporal_v3"},
            "integration_outbox_e2e": {"outbox_a14"},
        }
        self.assertEqual(set().union(*package_owners.values()), set(SUITE_OWNERS))
        for package, suites in package_owners.items():
            for suite in suites:
                self.assertEqual(SUITE_OWNERS[suite]["command"][3], package)
        self.assertEqual(SUITE_OWNERS["pg_temporal_v3"]["command"][7], "temporal_effect_v3_")
        self.assertEqual(SUITE_OWNERS["pg_temporal_v3"]["runtime_binaries"], {
            "INTEGRATION_PG_EFFECT_WORKER_BIN": "temporal_pg_effects",
        })
        self.assertIn("INTEGRATION_TEMPORAL_WORKER_BIN", SUITE_OWNERS["temporal_restart"]["runtime_binaries"])

    def test_pg_v3_package_is_physically_isolated_and_owns_each_test_once(self) -> None:
        root = Path(__file__).resolve().parents[1]
        owner_root = root / "app/rust/crates/integration_pg_v3_e2e"
        manifest = tomllib.loads((owner_root / "Cargo.toml").read_text(encoding="utf-8"))
        self.assertEqual(manifest["package"]["name"], "integration_pg_v3_e2e")
        self.assertEqual(manifest["features"]["default"], [])
        self.assertEqual(set(manifest["features"]["e2e"]), {
            "dep:" + name for name in manifest["dependencies"]
        })
        self.assertTrue(all(isinstance(spec, dict) and spec.get("optional") is True
                            for spec in manifest["dependencies"].values()))
        self.assertFalse({
            "integration_harness", "runtime_composition", "infrastructure",
            "graph_neo4j", "vector_qdrant", "temporal_worker", "outbox_worker",
        } & set(manifest["dependencies"]))

        new_lib = (owner_root / "src/lib.rs").read_text(encoding="utf-8")
        monolith = (root / "app/rust/crates/integration_harness/src/lib.rs").read_text(encoding="utf-8")
        self.assertIn('#[cfg(all(test, feature = "e2e"))]', new_lib)
        names = (
            "pg_v3_truth_review_effect_tests.rs",
            "pg_v3_truth_source_observation_tests.rs",
            "pg_v3_manual_editorial_task_tests.rs",
            "pg_v3_automatic_editorial_owner_tests.rs",
            "pg_v3_knowledge_vector_owner_tests.rs",
            "pg_v3_site_plan_owner_tests.rs",
            "pg_v3_cms_review_owner_tests.rs",
            "pg_v3_native_web_owner_tests.rs",
            "pg_v3_admission_race_tests.rs",
            "pg_v3_operator_cli_tests.rs",
            "pg_v5_ordered_children_tests.rs",
            "pg_v6_tenant_ingress_tests.rs",
            "pg_v3_temporal_cross_queue_tests.rs",
        )
        physical_test_names: list[str] = []
        explicit_live_test_names: list[str] = []
        for filename in names:
            with self.subTest(filename=filename):
                self.assertEqual(new_lib.count(f'include!("tests/{filename}")'), 1)
                self.assertNotIn(filename, monolith)
                source = (owner_root / "src/tests" / filename).read_text(encoding="utf-8")
                expected = {
                    "pg_v3_truth_review_effect_tests.rs": 3,
                    "pg_v3_truth_source_observation_tests.rs": 1,
                    "pg_v3_manual_editorial_task_tests.rs": 1,
                    "pg_v3_automatic_editorial_owner_tests.rs": 1,
                    "pg_v3_knowledge_vector_owner_tests.rs": 2,
                    "pg_v3_site_plan_owner_tests.rs": 4,
                    "pg_v3_cms_review_owner_tests.rs": 1,
                    "pg_v3_native_web_owner_tests.rs": 2,
                    "pg_v3_admission_race_tests.rs": 3,
                    "pg_v3_operator_cli_tests.rs": 3,
                    "pg_v5_ordered_children_tests.rs": 1,
                    "pg_v6_tenant_ingress_tests.rs": 1,
                    "pg_v3_temporal_cross_queue_tests.rs": 1,
                }[filename]
                self.assertEqual(source.count("#[tokio::test]"), expected)
                declared = re.findall(
                    r"#\[tokio::test\]\s+((?:#\[[^\]]+\]\s+)*)async fn ([a-z0-9_]+)\s*\(",
                    source,
                )
                self.assertEqual(len(declared), source.count("#[tokio::test]"))
                for attributes, name in declared:
                    if re.search(r"#\[ignore(?:\s*=|\])", attributes):
                        explicit_live_test_names.append(name)
                    else:
                        physical_test_names.append(name)
                self.assertFalse((root / "app/rust/crates/integration_harness/src/tests" / filename).exists())
        self.assertIn("pg_v3_raw_source_concurrent_update_is_fenced", physical_test_names)
        self.assertIn("pg_v3_native_operator_cli_least_privilege_issue_revoke", physical_test_names)
        self.assertIn("pg_v3_v4_live_parent_child_operator_attestation_effect_receipt", physical_test_names)
        self.assertIn("pg_v3_v5_live_ordered_two_child_operator_attestations", physical_test_names)
        self.assertIn("pg_v3_tenant_context_rls_blocks_unprovisioned_cross_tenant_effect", physical_test_names)
        self.assertIn("pg_v3_hitl_concurrent_mutation_fenced", physical_test_names)
        self.assertIn("pg_v3_tenant_ingress_native_login_and_rls_provenance", physical_test_names)
        self.assertIn("pg_v3_truth_source_observation_independent_policy_and_exact_bytes", physical_test_names)
        self.assertIn("pg_v3_manual_editorial_task_native_login_and_immutable_identity", physical_test_names)
        self.assertIn("pg_v3_automatic_editorial_native_owner_denies_unadmitted_start", physical_test_names)
        self.assertIn("pg_v3_knowledge_vector_native_owner_denies_unadmitted_start", physical_test_names)
        self.assertIn("pg_v3_site_plan_native_commit_and_stale_snapshot", physical_test_names)
        self.assertEqual(PG_EFFECT_SHARDS["pg_effect_site_workspace"],
                         ("pg_v3_native_site_workspace_and_delivery",))
        self.assertIn("pg_v3_native_site_workspace_and_delivery", physical_test_names)
        self.assertIn("pg_v3_mixed_site_planning_and_sources", physical_test_names)
        self.assertIn("pg_v3_site_vector_receipts", physical_test_names)
        self.assertIn("pg_v3_mixed_site_planning_and_sources", PG_EFFECT_SHARDS["pg_effect_sources"])
        self.assertIn("pg_v3_site_vector_receipts", PG_EFFECT_SHARDS["pg_effect_sources"])
        self.assertNotIn("pg_v3_site_vector_receipts", PG_EFFECT_SHARDS["pg_effect_site_plan"])
        self.assertNotIn("pg_v3_mixed_site_planning_and_sources", PG_EFFECT_SHARDS["pg_effect_site_plan"])
        self.assertIn("pg_v3_cms_native_independent_review_and_selection", physical_test_names)
        self.assertIn("pg_v3_native_web_owner_denies_both_unadmitted_starts_and_fences_sql_receipts", physical_test_names)
        self.assertEqual({name for name in physical_test_names if name.startswith("pg_v3_")},
                         PG_EFFECT_TEST_NAMES)
        self.assertEqual(len([name for name in physical_test_names if name.startswith("temporal_effect_v3_")]), 1)
        self.assertEqual(len(physical_test_names), len(PG_EFFECT_TEST_NAMES) + 1,
                         "a new PG E2E must be assigned to a mandatory filter")
        self.assertEqual(explicit_live_test_names, [
            "live_paid_editorial_independent_generate",
            "live_paid_knowledge_vector_independent_search",
            "live_native_web_owner_capture_and_raw_registration",
        ])
        self.assertEqual(len(set(physical_test_names + explicit_live_test_names)),
                         len(physical_test_names) + len(explicit_live_test_names))
        for name in explicit_live_test_names:
            self.assertNotIn("pg_v3_", name)
            self.assertNotIn("temporal_effect_v3_", name)
        self.assertEqual(set(SUITE_OWNERS["pg_effect_v3"]["paths"]) & {
            "app/rust/crates/integration_harness/src/lib.rs",
        }, set())
        planned = [name for shard in PG_EFFECT_SHARDS
                   for suite, name, count in E2E_SHARD_RUNS[shard]
                   if suite == "pg_effect_v3" and count == 1]
        self.assertEqual(set(planned), {name for name in physical_test_names if name.startswith("pg_v3_")})
        self.assertEqual(len(planned), len(set(planned)))
        self.assertEqual(set(planned), PG_EFFECT_TEST_NAMES)
        self.assertIn("app/db/migrations/20261125_0013_tenant_quarantine_preflight_v1.sql",
                      SUITE_OWNERS["pg_effect_v3"]["paths"])
        quarantine = self.impact("app/db/migrations/20261125_0013_tenant_quarantine_preflight_v1.sql")
        self.assertEqual(quarantine["scope"], "full")
        self.assertIn("pg_effect_v3", quarantine["selected_suites"])
        self.assertTrue(all(E2E_SHARD_RUNS[shard] for shard in PG_EFFECT_SHARDS))
        self.assertIn(("pure_dag_v3", "pure_v3_", 1), E2E_SHARD_RUNS["temporal_pure"])
        self.assertEqual(E2E_SHARD_RUNS["pg_temporal"], (("pg_temporal_v3", "temporal_effect_v3_", 1),))

    def test_pg_runner_does_not_require_legacy_harness_or_drop_live_shards(self) -> None:
        self.assertEqual(E2E_PG_SHARDS, ("pg_temporal", *PG_EFFECT_SHARDS))
        self.assertEqual(E2E_RUNNER_PARTITIONS["rust-pg-local-e2e"], ("pg_temporal", "pg_effect_admission"))
        self.assertEqual(set(E2E_RUNNER_PARTITIONS["rust-pg-e2e"]), set(E2E_PG_SHARDS) - {"pg_temporal", "pg_effect_admission"})
        self.assertEqual(E2E_OUTBOX_SHARDS, ("outbox",))
        self.assertEqual(
            set().union(*(set(names) for names in E2E_RUNNER_PARTITIONS.values())),
            set(E2E_SHARD_RUNS),
        )
        self.assertEqual(sum(len(names) for names in E2E_RUNNER_PARTITIONS.values()), len(E2E_SHARD_RUNS))
        self.assertEqual({suite for shard in E2E_PG_SHARDS
                          for suite, *_ in E2E_SHARD_RUNS[shard]}, {"pg_temporal_v3", "pg_effect_v3"})
        self.assertEqual(SUITE_OWNERS["outbox_a14"]["runtime_binaries"], {
            "INTEGRATION_OUTBOX_WORKER_BIN": "outbox_worker",
        })
        self.assertEqual(E2E_SHARD_RUNS["outbox"], (("outbox_a14", "outbox_a14_", 9),))
        self.assertEqual(E2E_SHARD_RUNS["qdrant_knowledge"], (("knowledge_a13", "knowledge_a13_", 5),))
        self.assertEqual(E2E_SHARD_RUNS["vector"], (
            ("vector_projection", "qdrant_rest_outbox_upsert_is_visible_to_grpc_retrieval", 1),
            ("vector_admitted_projection", "admitted_qdrant_keyword_projection_recovers_after_receipt_failure_without_second_rpc", 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_qdrant"], (
            ("temporal_qdrant_v8", "qdrant_v8_native_temporal_history_operator_real_effect", 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_mixed_v6"], (
            ("temporal_mixed_v6_contract", "mixed_v6_", 3),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_mixed_v7"], (
            ("temporal_mixed_v7_produced", "mixed_v7_", 2),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_mixed_v2"], (
            ("temporal_mixed_v2_native", "mixed_v2_native_", 2),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_dataforseo"], (
            ("dataforseo_native_v2", "dataforseo_native_v2_", 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_acquisition"], (
            ("acquisition_native_v2", "acquisition_native_v2_", 2),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_grant_composition"], (
            ("one_step_grant_native_v1", "one_step_grant_native_v1_", 1),
            ("mixed_pure_composition_native_v1", "mixed_pure_native_", 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_seo_steps"], (
            ("seo_steps_native_v2", "seo_steps_native_v2_", 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_truth"], (
            ("truth_native_v2", "truth_native_v2_", 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_semantic"], (
            ("semantic_pure_native_v2", "semantic_pure_native_v2_", 1),
        ))
        self.assertEqual(
            SUITE_OWNERS["semantic_pure_native_v2"]["runtime_binaries"]["INTEGRATION_SEMANTIC_PURE_OWNER_BIN"],
            "temporal_semantic_pure",
        )
        self.assertEqual(
            SUITE_OWNERS["semantic_pure_native_v2"]["runtime_binaries"]["INTEGRATION_ACQUISITION_PURE_OWNER_BIN"],
            "temporal_acquisition_pure",
        )
        for name, owner_bin in (
            ("seo_steps_native_v2", "temporal_seo_steps_pure"),
            ("truth_native_v2", "temporal_truth_pure"),
        ):
            self.assertIn(owner_bin, SUITE_OWNERS[name]["prepare"])
            self.assertIn(owner_bin, SUITE_OWNERS[name]["runtime_binaries"].values())
            self.assertEqual(SUITE_OWNERS[name]["command"][7], f"{name}_")
            self.assertIn(owner_bin, SUITE_OWNERS["one_step_grant_native_v1"]["prepare"])
            self.assertIn(owner_bin, SUITE_OWNERS["one_step_grant_native_v1"]["runtime_binaries"].values())
        self.assertEqual(
            SUITE_OWNERS["one_step_grant_native_v1"]["runtime_binaries"]["INTEGRATION_SEO_STEPS_PURE_OWNER_BIN"],
            "temporal_seo_steps_pure",
        )
        self.assertEqual(
            SUITE_OWNERS["one_step_grant_native_v1"]["runtime_binaries"]["INTEGRATION_TRUTH_PURE_OWNER_BIN"],
            "temporal_truth_pure",
        )
        self.assertEqual(
            SUITE_OWNERS["one_step_grant_native_v1"]["runtime_binaries"]["INTEGRATION_SEMANTIC_PURE_OWNER_BIN"],
            "temporal_semantic_pure",
        )
        self.assertIn(
            "temporal_semantic_pure", SUITE_OWNERS["one_step_grant_native_v1"]["prepare"]
        )
        self.assertIn(
            "app/db/migrations/20261130_0004_ex02_pure_one_step_grant_v1.sql",
            SUITE_OWNERS["one_step_grant_native_v1"]["paths"],
        )
        self.assertEqual(
            SUITE_OWNERS["acquisition_native_v2"]["runtime_binaries"]["INTEGRATION_ACQUISITION_SOURCE_ISSUER_BIN"],
            "acquisition_source_issuer",
        )
        self.assertIn(
            "acquisition_source_issuer", SUITE_OWNERS["acquisition_native_v2"]["prepare"]
        )
        self.assertEqual(SUITE_OWNERS["temporal_qdrant_v8"]["runtime_binaries"], {
            "INTEGRATION_EFFECT_DAG_WORKER_BIN": "temporal_orchestrator_legacy_qdrant_v1",
            "INTEGRATION_QDRANT_EFFECT_WORKER_BIN": "temporal_qdrant_effects",
        })
        self.assertEqual(SUITE_OWNERS["temporal_qdrant_v8"]["stage_binaries"], {
            "temporal_orchestrator_legacy_qdrant_v1": "temporal_orchestrator",
        })
        self.assertIn("temporal_orchestrator/legacy-qdrant-v1",
                      SUITE_OWNERS["temporal_qdrant_v8"]["prepare"][-1])
        self.assertIn("temporal_orchestrator/legacy-workflows",
                      SUITE_OWNERS["temporal_qdrant_v8"]["prepare"][-1])
        self.assertEqual(SUITE_OWNERS["temporal_mixed_v6_contract"]["runtime_binaries"], {
            "INTEGRATION_EFFECT_DAG_WORKER_BIN": "temporal_orchestrator",
            "INTEGRATION_QDRANT_EFFECT_WORKER_BIN": "temporal_qdrant_effects",
            "INTEGRATION_PG_EFFECT_WORKER_BIN": "temporal_pg_effects",
        })
        self.assertEqual(SUITE_OWNERS["temporal_mixed_v6_contract"]["command"][7], "mixed_v6_")
        self.assertEqual(SUITE_OWNERS["temporal_mixed_v7_produced"]["command"][7], "mixed_v7_")
        self.assertEqual(SUITE_OWNERS["temporal_mixed_v2_native"]["command"][7], "mixed_v2_native_")
        self.assertEqual(
            SUITE_OWNERS["temporal_mixed_v7_produced"]["runtime_binaries"],
            SUITE_OWNERS["temporal_mixed_v6_contract"]["runtime_binaries"],
        )
        self.assertEqual(
            SUITE_OWNERS["temporal_mixed_v2_native"]["runtime_binaries"],
            SUITE_OWNERS["temporal_mixed_v6_contract"]["runtime_binaries"],
        )
        self.assertIn("20261125_0023_qdrant_owner_v2_admission.sql",
                      " ".join(SUITE_OWNERS["temporal_mixed_v2_native"]["paths"]))
        self.assertIn("20261125_0021_pg_vector_projection_v1.sql",
                      " ".join(SUITE_OWNERS["temporal_mixed_v7_produced"]["paths"]))
        self.assertIn("temporal_pg_effects", SUITE_OWNERS["temporal_mixed_v6_contract"]["prepare"])
        self.assertEqual(SUITE_OWNERS["temporal_qdrant_v8"]["command"][3],
                         "integration_qdrant_temporal_e2e")
        self.assertIn("app/db/migrations/20261125_0014_qdrant_projection_run_status_start_fence.sql",
                      SUITE_OWNERS["temporal_qdrant_v8"]["paths"])
        self.assertIn("app/db/migrations/20261125_0010_qdrant_projection_operator_ledger.sql",
                      SUITE_OWNERS["vector_admitted_projection"]["paths"])
        self.assertIn("app/db/migrations/20261125_0012_qdrant_projection_immutable_receipts_and_revocation.sql",
                      SUITE_OWNERS["vector_admitted_projection"]["paths"])
        self.assertIn("app/db/migrations/20261125_0014_qdrant_projection_run_status_start_fence.sql",
                      SUITE_OWNERS["vector_admitted_projection"]["paths"])
        for migration in (
            "20261125_0010_qdrant_projection_operator_ledger.sql",
            "20261125_0012_qdrant_projection_immutable_receipts_and_revocation.sql",
            "20261125_0014_qdrant_projection_run_status_start_fence.sql",
        ):
            with self.subTest(migration=migration):
                report = self.impact("app/db/migrations/" + migration)
                self.assertEqual(report["scope"], "full")
                self.assertIn("vector_admitted_projection", report["selected_suites"])
                self.assertIn(
                    ("vector_admitted_projection", "admitted_qdrant_keyword_projection_recovers_after_receipt_failure_without_second_rpc", 1),
                    [(suite, filter_, count) for suite, _, filter_, count in
                     e2e_shard_commands_for_report(report)["vector"]],
                )
        self.assertIn(("publishing_a17", "publishing_a17_", 1),
                      E2E_SHARD_RUNS["pg_app_delivery"])

    def test_real_qdrant_owner_discovers_each_native_projection_test_exactly_once(self) -> None:
        # All seven tests use a real Qdrant container. The new PG-admitted
        # external effect must never disappear behind the older qdrant_rest_
        # filter or become a mock-only Python surface test.
        root = Path(__file__).resolve().parents[1] / "app/rust/crates/integration_qdrant_e2e/src"
        library = (root / "lib.rs").read_text(encoding="utf-8")
        names: list[str] = []
        for filename, expected in (
            ("knowledge_read_tests.rs", 5),
            ("qdrant_rest_projection_tests.rs", 1),
            ("admitted_qdrant_projection_tests.rs", 1),
        ):
            self.assertEqual(library.count(f'include!("tests/{filename}")'), 1)
            source = (root / "tests" / filename).read_text(encoding="utf-8")
            self.assertEqual(source.count("#[tokio::test]"), expected)
            declared = re.findall(
                r"#\[tokio::test\]\s+(?:#\[[^\]]+\]\s+)*async fn ([a-z0-9_]+)\s*\(",
                source,
            )
            self.assertEqual(len(declared), expected)
            names.extend(declared)
        selected = {
            "knowledge_a13": ("knowledge_a13_", 5),
            "vector_projection": ("qdrant_rest_outbox_upsert_is_visible_to_grpc_retrieval", 1),
            "vector_admitted_projection": (
                "admitted_qdrant_keyword_projection_recovers_after_receipt_failure_without_second_rpc", 1,
            ),
        }
        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(len(names), 7)
        for suite, (prefix, count) in selected.items():
            self.assertEqual(SUITE_OWNERS[suite]["command"][3], "integration_qdrant_e2e")
            self.assertEqual(SUITE_OWNERS[suite]["command"][7], prefix)
            self.assertEqual(sum(name.startswith(prefix) for name in names), count)
        self.assertEqual({name for name in names if name.startswith("admitted_qdrant_")},
                         {"admitted_qdrant_keyword_projection_recovers_after_receipt_failure_without_second_rpc"})
        self.assertEqual({suite for rows in E2E_SHARD_RUNS.values()
                          for suite, *_ in rows if suite in selected}, set(selected))

    def test_native_temporal_qdrant_child_is_new_physical_exact_filter_not_vector_alias(self) -> None:
        root = Path(__file__).resolve().parents[1] / "app/rust/crates/integration_qdrant_temporal_e2e"
        manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
        self.assertEqual(manifest["package"]["name"], "integration_qdrant_temporal_e2e")
        self.assertEqual(manifest["features"]["default"], [])
        self.assertNotIn("integration_qdrant_e2e", manifest["dependencies"])
        library = (root / "src/lib.rs").read_text(encoding="utf-8")
        name = "qdrant_v8_native_temporal_history_operator_real_effect"
        self.assertEqual(library.count('include!("tests/native_temporal_qdrant_tests.rs")'), 1)
        test_source = (root / "src/tests/native_temporal_qdrant_tests.rs").read_text(encoding="utf-8")
        self.assertEqual(test_source.count(f"async fn {name}()"), 1)
        self.assertEqual(test_source.count("#[tokio::test]"), 1)
        for proof in ("PostgresHarness::start()", "QdrantHarness::start()",
                      "TemporalHarness::start()", "INTEGRATION_QDRANT_EFFECT_WORKER_BIN",
                      "INTEGRATION_EFFECT_DAG_WORKER_BIN"):
            self.assertIn(proof, test_source)
        self.assertEqual(E2E_SHARD_RUNS["temporal_qdrant"], (
            ("temporal_qdrant_v8", name, 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_mixed_v6"], (
            ("temporal_mixed_v6_contract", "mixed_v6_", 3),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_mixed_v7"], (
            ("temporal_mixed_v7_produced", "mixed_v7_", 2),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_mixed_v2"], (
            ("temporal_mixed_v2_native", "mixed_v2_native_", 2),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_dataforseo"], (
            ("dataforseo_native_v2", "dataforseo_native_v2_", 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_acquisition"], (
            ("acquisition_native_v2", "acquisition_native_v2_", 2),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_grant_composition"], (
            ("one_step_grant_native_v1", "one_step_grant_native_v1_", 1),
            ("mixed_pure_composition_native_v1", "mixed_pure_native_", 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_seo_steps"], (
            ("seo_steps_native_v2", "seo_steps_native_v2_", 1),
        ))
        self.assertEqual(E2E_SHARD_RUNS["temporal_truth"], (
            ("truth_native_v2", "truth_native_v2_", 1),
        ))
        self.assertNotIn("temporal_qdrant", E2E_QDRANT_SHARDS)
        self.assertEqual(E2E_RUNNER_PARTITIONS["rust-qdrant-temporal-e2e"], (
            "temporal_mixed_v6", "temporal_mixed_v7",
            "temporal_mixed_v2", "temporal_dataforseo", "temporal_acquisition", "temporal_grant_composition",
            "temporal_seo_steps", "temporal_truth", "temporal_semantic",
        ))
        self.assertEqual(E2E_RUNNER_PARTITIONS["rust-qdrant-temporal-legacy-e2e"],
                         ("temporal_qdrant",))

    def test_full_real_e2e_shards_cover_all_including_optional_certification(self) -> None:
        # Select all known live sources, including the optional canonical
        # certification fixture. Source suite selection and runner shard
        # execution must agree even when exact full-impact cargo scope varies.
        report = self.impact(
            ".github/workflows/ci.yml",
            "app/rust/crates/graph_neo4j/src/lib.rs",
            "app/rust/crates/vector_qdrant/src/lib.rs",
            "app/rust/services/temporal/src/main.rs",
            TRUTH_FIXTURE_PREFIX + "candidate.html",
        )
        self.assertEqual(report["scope"], "full")
        shards = e2e_shard_commands_for_report(report)
        self.assertEqual(set(shards), set(E2E_ARCH_SHARDS) | set(E2E_VERIFY_SHARDS))
        self.assertTrue(all(shards[shard] for shard in shards))
        self.assertEqual(
            sum(count for shard in E2E_VERIFY_SHARDS for *_, count in shards[shard]),
            36 + len(PG_EFFECT_TEST_NAMES)
        )
        self.assertEqual(
            sum(count for shard in E2E_ARCH_SHARDS for *_, count in shards[shard]), 25
        )  # Architecture regressions incl. live mixed E2E, catalog and Truth cert.
        self.assertEqual(
            [(name, test_filter) for rows in shards.values()
             for name, _, test_filter, _ in rows if name == "temporal_restart"],
            [("temporal_restart", "canonical_temporal_manual_editorial_resumes_after_worker_restart"),
             ("temporal_restart", "canonical_temporal_activity_history_wire_shape"),
             ("temporal_restart", "canonical_temporal_blocked_review_ends_for_rework_without_publication")],
        )
        expected_sources = set(SUITE_OWNERS)
        self.assertEqual({name for rows in shards.values() for name, *_ in rows}, expected_sources)

    def test_full_real_e2e_shards_fail_closed_when_unknown_or_duplicate(self) -> None:
        report = self.impact(".github/workflows/ci.yml", "app/rust/services/temporal/src/main.rs")
        self.assertEqual(report["scope"], "full")
        malformed = dict(E2E_SHARD_RUNS)
        malformed["pg_effect_admission"] = malformed["pg_effect_admission"][1:]
        with patch.dict("ci_impact.E2E_SHARD_RUNS", malformed, clear=True):
            with self.assertRaisesRegex(ValueError, "incomplete or duplicate shard coverage"):
                e2e_shard_commands_for_report(report)
        duplicated = dict(E2E_SHARD_RUNS)
        duplicated["pg_app_delivery"] = (*duplicated["pg_app_delivery"], duplicated["pg_app_delivery"][0])
        with patch.dict("ci_impact.E2E_SHARD_RUNS", duplicated, clear=True):
            with self.assertRaisesRegex(ValueError, "duplicate"):
                e2e_shard_commands_for_report(report)
        scoped = self.impact("app/rust/services/temporal/src/main.rs")
        with self.assertRaisesRegex(ValueError, "non-full"):
            e2e_shard_commands_for_report(scoped)

    def test_real_canonical_temporal_test_inventory_is_exactly_sharded(self) -> None:
        source_root = Path(__file__).resolve().parents[1] / "app/rust/crates/integration_temporal_e2e/src/tests"
        declared = set()
        for source in source_root.glob("*.rs"):
            declared.update(re.findall(
                r"(?:async\s+)?fn\s+(canonical_temporal_[a-z0-9_]+)\s*\(",
                source.read_text(encoding="utf-8"),
            ))
        expected = {filter_name for specs in E2E_SHARD_RUNS.values()
                    for suite, filter_name, _ in specs if suite == "temporal_restart"}
        self.assertEqual(declared, expected,
                         "a newly added canonical Temporal regression needs an exact E2E shard")

    def test_scoped_ci_keeps_every_selected_real_suite_in_architecture(self) -> None:
        for path in (
            "app/rust/crates/infrastructure/src/adapters/verified_rule_projection_adapter.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter/finalize_publish.rs",
            "app/rust/services/temporal/src/main.rs",
        ):
            with self.subTest(path=path):
                report = self.impact(path)
                self.assertEqual(report["scope"], "scoped")
                assignments = suite_commands_by_ci_job(report)
                self.assertEqual(assignments["verify"], [])
                self.assertEqual(
                    assignments["architecture-and-rust"], suite_commands_for_report(report),
                )

    def test_new_pure_owner_changes_select_independent_real_temporal_replay_suites(self) -> None:
        from ci_impact import (
            SEO_STEPS_NATIVE_V2_RUNTIME_BINARIES, TRUTH_NATIVE_V2_RUNTIME_BINARIES,
        )

        owners = {
            **self.owners,
            "app/rust/services/temporal_seo_steps_pure": "temporal_seo_steps_pure",
            "app/rust/services/temporal_truth_pure": "temporal_truth_pure",
            "app/rust/crates/truth_domain": "truth_domain",
        }
        reverse = {
            **self.reverse,
            "temporal_seo_steps_pure": set(),
            "temporal_truth_pure": set(),
            "truth_domain": set(),
        }
        for changed, suite in (
            ("app/rust/services/temporal_seo_steps_pure/src/main.rs", "seo_steps_native_v2"),
            ("app/rust/crates/seo_steps/src/operation_owner_schema_json.rs", "seo_steps_native_v2"),
            ("app/rust/services/temporal_truth_pure/src/main.rs", "truth_native_v2"),
            ("app/rust/crates/truth_domain/src/operations.rs", "truth_native_v2"),
        ):
            with self.subTest(changed=changed):
                report = analyze([changed], owners, reverse, head="HEAD", base="BASE")
                self.assertIn(suite, report["selected_suites"])
                command = dict(suite_commands_by_ci_job(report)["architecture-and-rust"])[suite]
                self.assertIn(f"{suite}_", command)
                self.assertEqual(
                    SUITE_OWNERS[suite]["runtime_binaries"],
                    SEO_STEPS_NATIVE_V2_RUNTIME_BINARIES
                    if suite == "seo_steps_native_v2" else TRUTH_NATIVE_V2_RUNTIME_BINARIES,
                )
                self.assertEqual(E2E_SHARD_RUNS[
                    "temporal_seo_steps" if suite == "seo_steps_native_v2" else "temporal_truth"
                ][0][-1], 1)

    def test_real_orchestrator_edit_selects_pure_and_v4_parent_child_replay_without_old_workers(self) -> None:
        from ci_impact import PURE_V3_E2E_PREPARE, PURE_V3_E2E_RUNTIME_BINARIES, WORKER_E2E_PREPARE

        impact = analyze(
            ["app/rust/services/temporal_orchestrator/src/main.rs"],
            {**self.owners, "app/rust/services/temporal_orchestrator": "temporal_orchestrator"},
            {**self.reverse, "temporal_orchestrator": set()},
            head="HEAD", base="BASE",
        )
        self.assertEqual(impact["scope"], "scoped")
        self.assertEqual(impact["selected_suites"], [
            "acquisition_native_v2", "dataforseo_native_v2", "mixed_pure_composition_native_v1", "one_step_grant_native_v1", "pg_effect_v3", "pure_dag_v3", "semantic_pure_native_v2", "seo_steps_native_v2", "temporal_mixed_v2_native",
            "temporal_mixed_v7_produced", "temporal_qdrant_v8", "truth_native_v2",
        ])
        architecture = dict(suite_commands_by_ci_job(impact)["architecture-and-rust"])
        self.assertEqual(set(architecture), {
            "acquisition_native_v2", "dataforseo_native_v2", "mixed_pure_composition_native_v1", "one_step_grant_native_v1", "pure_dag_v3", "pg_effect_v3", "semantic_pure_native_v2", "seo_steps_native_v2", "temporal_mixed_v2_native",
            "temporal_mixed_v7_produced", "temporal_qdrant_v8", "truth_native_v2",
        })
        self.assertIn("pure_v3_", architecture["pure_dag_v3"])
        self.assertNotEqual(PURE_V3_E2E_PREPARE, WORKER_E2E_PREPARE)
        self.assertEqual(PURE_V3_E2E_RUNTIME_BINARIES, {
            "INTEGRATION_PURE_DAG_ORCHESTRATOR_BIN": "temporal_orchestrator_legacy_qdrant_v1",
        })
        self.assertEqual(SUITE_OWNERS["pure_dag_v3"]["stage_binaries"], {
            "temporal_orchestrator_legacy_qdrant_v1": "temporal_orchestrator",
        })
        self.assertIn("legacy-workflows", PURE_V3_E2E_PREPARE[-1])

    def test_pure_v3_runtime_replay_is_selected_by_actual_executor_and_contract_edits(self) -> None:
        # A V3 Workflow-only source selector is insufficient: the Workflow
        # executes seo_application's pure DAG and pins operation_protocol's
        # contracts. Every direct behavioral edit must select server replay.
        owners = {**self.owners, "app/rust/crates/operation_protocol": "operation_protocol"}
        reverse = {**self.reverse, "operation_protocol": set()}
        for changed in (
            "app/rust/crates/seo_application/src/operation_adapter.rs",
            "app/rust/crates/seo_application/src/operation_adapter/tests.rs",
            "app/rust/crates/seo_application/src/execution/durable_plan.rs",
            "app/rust/crates/operation_protocol/src/lib.rs",
            "app/rust/crates/operation_protocol/src/tests.rs",
        ):
            with self.subTest(changed=changed):
                report = analyze([changed], owners, reverse, head="HEAD", base="BASE")
                self.assertEqual(report["scope"], "scoped")
                self.assertIn("pure_dag_v3", report["selected_suites"])
                architecture = dict(suite_commands_by_ci_job(report)["architecture-and-rust"])
                self.assertEqual(architecture["pure_dag_v3"], list(SUITE_OWNERS["pure_dag_v3"]["command"]))
                self.assertEqual(suite_commands_by_ci_job(report)["verify"], [])
        unrelated = analyze(
            ["app/rust/crates/seo_application/src/drafting.rs"],
            owners, reverse, head="HEAD", base="BASE",
        )
        self.assertNotIn("pure_dag_v3", unrelated["selected_suites"])

    def test_pg_v3_and_v4_parent_child_suite_requires_both_isolated_v3_binaries(self) -> None:
        changed = "app/rust/services/temporal_pg_effects/src/main.rs"
        impact = analyze(
            [changed],
            {**self.owners, "app/rust/services/temporal_pg_effects": "temporal_pg_effects"},
            {**self.reverse, "temporal_pg_effects": set()},
            head="HEAD", base="BASE",
        )
        self.assertEqual(impact["scope"], "scoped")
        self.assertEqual(set(impact["selected_suites"]), {
            "acquisition_native_v2", "dataforseo_native_v2", "one_step_grant_native_v1",
            "one_step_grant_pg_v1", "external_source_attestation_pg_v1", "pg_effect_v3",
            "pg_temporal_v3", "temporal_mixed_v2_native",
            "temporal_mixed_v7_produced",
        })
        architecture = dict(suite_commands_by_ci_job(impact)["architecture-and-rust"])
        self.assertEqual(architecture["pg_effect_v3"], list(SUITE_OWNERS["pg_effect_v3"]["command"]))
        self.assertEqual(architecture["pg_temporal_v3"], list(SUITE_OWNERS["pg_temporal_v3"]["command"]))
        self.assertEqual(SUITE_OWNERS["pg_effect_v3"]["command"][7], "pg_v3_")
        self.assertEqual(SUITE_OWNERS["pg_effect_v3"]["runtime_binaries"], {
            "INTEGRATION_PG_EFFECT_WORKER_BIN": "temporal_pg_effects",
            "INTEGRATION_EFFECT_DAG_WORKER_BIN": "temporal_orchestrator_legacy_qdrant_v1",
            "INTEGRATION_ACQUISITION_PURE_OWNER_BIN": "temporal_acquisition_pure",
            "INTEGRATION_EDITORIAL_PROVIDER_OWNER_BIN": "temporal_editorial_provider",
            "INTEGRATION_KNOWLEDGE_VECTOR_OWNER_BIN": "temporal_knowledge_vector",
            "INTEGRATION_GRAPH_OWNER_BIN": "temporal_graph_owner",
            "INTEGRATION_WEB_OWNER_BIN": "temporal_web_fetch",
            "INTEGRATION_PUBLISHING_OWNER_BIN": "temporal_worker",
            "INTEGRATION_GOOGLE_OWNER_BIN": "gsc_sync",
            "INTEGRATION_DATAFORSEO_EFFECT_WORKER_BIN": "temporal_dataforseo",
            "INTEGRATION_SEO_STEPS_PURE_OWNER_BIN": "temporal_seo_steps_pure",
        })
        self.assertIn("temporal_worker", SUITE_OWNERS["pg_effect_v3"]["prepare"])
        self.assertEqual(SUITE_OWNERS["pg_effect_v3"]["stage_binaries"], {
            "temporal_orchestrator_legacy_qdrant_v1": "temporal_orchestrator",
        })
        self.assertIn("temporal_orchestrator/legacy-workflows", SUITE_OWNERS["pg_effect_v3"]["prepare"][-1])
        self.assertIn("temporal_orchestrator", SUITE_OWNERS["pg_effect_v3"]["prepare"])
        self.assertIn("temporal_pg_effects", SUITE_OWNERS["pg_effect_v3"]["prepare"])
        self.assertEqual(SUITE_OWNERS["pg_temporal_v3"]["runtime_binaries"], {
            "INTEGRATION_PG_EFFECT_WORKER_BIN": "temporal_pg_effects",
        })
        self.assertIn("prepare", SUITE_OWNERS["pg_temporal_v3"])
        self.assertIn("runtime_binaries", SUITE_OWNERS["pg_temporal_v3"])
        helper_impact = analyze(
            ["app/rust/crates/integration_pg_v3_e2e/src/tests/pg_v3_truth_review_effect_tests.rs"],
            {**self.owners, "app/rust/services/temporal_pg_effects": "temporal_pg_effects"},
            {**self.reverse, "temporal_pg_effects": set()}, head="HEAD", base="BASE",
        )
        self.assertIn("pg_temporal_v3", helper_impact["selected_suites"])

    def test_full_only_compiler_handoff_jobs_not_selected_for_scoped_changes(self) -> None:
        full_only = {
            "rust-e2e-pure-owners", "rust-e2e-effect-owners", "rust-workspace-services",
            "rust-e2e-graph-harness", "rust-e2e-qdrant-harness", "rust-e2e-pg-app-harness",
            "rust-e2e-temporal-harness", "rust-e2e-truth-harness", "rust-e2e-pg-harness",
            "rust-e2e-outbox-harness", "rust-e2e-legacy-binaries", "rust-e2e-v3-binaries",
            *E2E_RUNNER_PARTITIONS,
        }
        for changed in (
            "app/rust/services/temporal/src/main.rs",
            "app/rust/crates/seo_domain/src/publishing.rs",
            "app/rust/services/temporal_pg_effects/src/main.rs",
        ):
            with self.subTest(changed=changed):
                report = analyze(
                    [changed],
                    {**self.owners, "app/rust/services/temporal_pg_effects": "temporal_pg_effects"},
                    {**self.reverse, "temporal_pg_effects": set()},
                    head="HEAD", base="BASE",
                )
                self.assertEqual(report["scope"], "scoped")
                self.assertFalse(full_only & set(report["selected_ci_jobs"]))
        full = self.impact(".github/workflows/ci.yml")
        self.assertEqual(full["scope"], "full")
        self.assertEqual(full_only - {"rust-e2e-truth-harness", "rust-truth-e2e"},
                         full_only & set(full["selected_ci_jobs"]))
        self.assertNotIn("rust-e2e-truth-harness", full["selected_ci_jobs"])
        fixture_full = self.impact(".github/workflows/ci.yml", TRUTH_FIXTURE_PREFIX + "candidate.html")
        self.assertIn("rust-e2e-truth-harness", fixture_full["selected_ci_jobs"])
        self.assertIn("rust-truth-e2e", fixture_full["selected_ci_jobs"])

    def test_pg_v3_e2e_is_selected_by_real_hitl_mutation_and_shared_protocol(self) -> None:
        # The V3 effect calls the existing HITL SQL owner directly. A change
        # there must exercise admitted real-PostgreSQL effects even if neither
        # the V3 wrapper nor its Temporal service changed.
        owners = {
            **self.owners,
            "app/rust/crates/postgres_store": "postgres_store",
            "app/rust/crates/operation_protocol": "operation_protocol",
        }
        reverse = {**self.reverse, "postgres_store": set(), "operation_protocol": set()}
        for changed in (
            "app/rust/crates/postgres_store/src/sqlx_hitl_adapter.rs",
            "app/rust/crates/postgres_store/src/lib.rs",
            "app/rust/crates/postgres_store/src/truth_review_effect_v3.rs",
            "app/rust/crates/operation_protocol/src/lib.rs",
            "app/rust/crates/integration_pg_v3_e2e/src/tests/pg_v3_admission_race_tests.rs",
            "app/rust/crates/integration_pg_v3_e2e/src/tests/pg_v3_operator_cli_tests.rs",
        ):
            with self.subTest(changed=changed):
                report = analyze([changed], owners, reverse, head="HEAD", base="BASE")
                self.assertEqual(report["scope"], "scoped")
                self.assertIn("pg_effect_v3", report["selected_suites"])
                architecture = dict(suite_commands_by_ci_job(report)["architecture-and-rust"])
                self.assertEqual(architecture["pg_effect_v3"], list(SUITE_OWNERS["pg_effect_v3"]["command"]))
                self.assertEqual(suite_commands_by_ci_job(report)["verify"], [])
        unrelated = analyze(
            ["app/rust/crates/postgres_store/src/sqlx_outbox_adapter.rs"],
            owners, reverse, head="HEAD", base="BASE",
        )
        self.assertNotIn("pg_effect_v3", unrelated["selected_suites"])

    def test_full_ci_suite_rebalance_rejects_ungated_or_mismatched_impact(self) -> None:
        report = self.impact(".github/workflows/ci.yml")
        for mutation in (
            {"selected_ci_jobs": ["architecture-and-rust"]},
            {"selected_ci_jobs": ["verify"]},
            {"analysis": "scoped"},
            {"scope": "scoped"},
            {"mandatory_full_ci_gate": False},
        ):
            with self.subTest(mutation=mutation):
                invalid = {**report, **mutation}
                with self.assertRaises(ValueError):
                    suite_commands_by_ci_job(invalid)

    def test_compiler_cache_and_feedback_tools_do_not_ship_into_worker(self) -> None:
        # A change to compiler orchestration still receives the full PR gate:
        # the release graph must not confuse it with a delivered Worker input.
        for path in (
            "automation/run_main_cache_prime.py",
            "automation/run_scoped_cargo_feedback.py",
            "automation/cargo_feedback.py",
            "automation/dev_rust_feedback.py",
            "automation/check_cargo_feedback.py",
        ):
            with self.subTest(path=path):
                report = self.impact(path)
                self.assertEqual(report["scope"], "full")
                self.assertEqual(set(report["selected_ci_jobs"]), NONTRUTH_FULL_CI_OWNERS)
                self.assertFalse(worker_release_decision(report, [path], manual=False)["worker_required"])

        diagnostic = "automation/report_sccache_failures.py"
        report = self.impact(diagnostic)
        self.assertEqual(report["selected_ci_jobs"], ["verify"])
        self.assertFalse(worker_release_decision(report, [diagnostic], manual=False)["worker_required"])

    def test_worker_release_rebuilds_mixed_unknown_and_real_delivery_inputs(self) -> None:
        for paths in (
            [".github/workflows/ci.yml", "automation/deploy_seo_static_cloudflare.py"],
            [".github/workflows/ci.yml", "automation/new_runtime_script.py"],
            ["app/rust/services/temporal/src/main.rs"],
        ):
            with self.subTest(paths=paths):
                report = self.impact(*paths)
                decision = worker_release_decision(report, paths, manual=False)
                self.assertTrue(decision["worker_required"])
                self.assertEqual(decision["reason"], "shared_impact_registry")

    def test_worker_cache_export_preserves_source_only_then_asset_rebase(self) -> None:
        # Exporting after a Rust edit is mandatory: the next asset-only main
        # merge must find that compiled builder image in the shared cache.
        source = ["app/rust/services/temporal/src/main.rs"]
        first = worker_release_decision(self.impact(*source), source, manual=False)
        self.assertTrue(first["worker_required"])
        self.assertTrue(first["cache_export_required"])

        # Node dependency changes alter the other expensive reusable layer.
        manifest = ["infra/cloudflare/seo-static/package.json"]
        npm = worker_release_decision(self.impact(*manifest), manifest, manual=False)
        self.assertTrue(npm["worker_required"])
        self.assertTrue(npm["cache_export_required"])

        for assets in (
            ["infra/cloudflare/seo-static/build-entry.js"],
            ["automation/deploy_seo_static_cloudflare.py"],
            ["infra/cloudflare/seo-static/build-entry.js", "automation/check_first_site_release.py"],
        ):
            with self.subTest(assets=assets):
                second = worker_release_decision(self.impact(*assets), assets, manual=False)
                self.assertTrue(second["worker_required"])
                self.assertFalse(second["cache_export_required"])

    def test_worker_cache_export_unknown_source_and_manual_are_fail_closed(self) -> None:
        for changed in (
            ["infra/cloudflare/seo-static/package.json"],
            ["infra/cloudflare/seo-static/package-lock.json"],
            ["infra/cloudflare/seo-static/npm-shrinkwrap.json"],
            ["app/rust/services/temporal/Dockerfile"],
            ["app/contracts/proto/temporal_payloads.proto"],
            ["automation/prepare_worker_build_context.py"],
            ["automation/new_release_helper.py"],
            ["app/rust/services/temporal/src/main.rs", "infra/cloudflare/seo-static/build-entry.js"],
            ["infra/cloudflare/seo-static/build-entry.js", "automation/new_release_helper.py"],
        ):
            with self.subTest(changed=changed):
                decision = worker_release_decision(self.impact(*changed), changed, manual=False)
                self.assertTrue(decision["worker_required"])
                self.assertTrue(decision["cache_export_required"])

        # A malformed lock graph still exercises the fail-closed release path,
        # without trying to resolve the synthetic BASE/HEAD test refs.
        lock_changed = ["app/rust/Cargo.lock"]
        lock_report = self.impact(*lock_changed, lock_snapshots=("invalid", "invalid"))
        lock_decision = worker_release_decision(lock_report, lock_changed, manual=False)
        self.assertTrue(lock_decision["cache_export_required"])

        asset = ["infra/cloudflare/seo-static/build-entry.js"]
        manual = worker_release_decision(self.impact(*asset), asset, manual=True)
        self.assertTrue(manual["worker_required"])
        self.assertTrue(manual["cache_export_required"])
        ci_only = [".github/workflows/ci.yml"]
        skipped = worker_release_decision(self.impact(*ci_only), ci_only, manual=False)
        self.assertFalse(skipped["worker_required"])
        self.assertFalse(skipped["cache_export_required"])

    def test_architecture_source_contract_needs_only_python_verify(self) -> None:
        path = "automation/check_expert_core_activation_contract.py"
        report = self.impact(path)
        self.assertEqual(report["scope"], "none")
        self.assertEqual(report["selected_ci_jobs"], ["verify"])
        self.assertEqual(report["affected_crates"], [])
        self.assertEqual(report["selected_images"], [])
        self.assertFalse(worker_release_decision(report, [path], manual=False)["worker_required"])

        # A policy-file change cannot hide actual executable Rust inputs.
        source = "app/rust/services/temporal/src/main.rs"
        mixed = self.impact(path, source)
        self.assertEqual(mixed["scope"], "scoped")
        self.assertIn("architecture-and-rust", mixed["selected_ci_jobs"])
        self.assertTrue(worker_release_decision(mixed, [path, source], manual=False)["worker_required"])

    def test_main_cache_prime_uses_rename_aware_dependency_inputs_only(self) -> None:
        old = "app/rust/crates/truth_domain/src/old.rs"
        new = "docs/renamed.md"
        with patch("subprocess.check_output", return_value=f"R100\0{old}\0{new}\0".encode()):
            renamed = changed_paths("OLD", "NEW", root=self.root)
        self.assertFalse(main_cache_prime_required(renamed))
        manifest = "app/rust/crates/truth_domain/Cargo.toml"
        with patch("subprocess.check_output", return_value=f"R100\0{manifest}\0{new}\0".encode()):
            renamed_manifest = changed_paths("OLD", "NEW", root=self.root)
        self.assertTrue(main_cache_prime_required(renamed_manifest))
        self.assertTrue(main_cache_prime_required(["app/rust/Cargo.lock"]))
        self.assertTrue(main_cache_prime_required(["rust-toolchain.toml"]))
        self.assertFalse(main_cache_prime_required([".github/workflows/ci.yml"]))
        self.assertFalse(main_cache_prime_required(["automation/run_main_cache_prime.py"]))
        self.assertFalse(main_cache_prime_required(["automation/report_sccache_failures.py"]))
        self.assertTrue(main_cache_prime_required(["automation/run_ci_rust_container.sh"]))
        self.assertFalse(main_cache_prime_required(["infra/cloudflare/seo-static/package.json"]))
        self.assertFalse(main_cache_prime_required(["app/rust/crates/integration_harness/src/tests/foo.rs"]))
        pg_test = "app/rust/crates/integration_pg_v3_e2e/src/tests/pg_v3_site_plan_owner_tests.rs"
        self.assertFalse(main_cache_prime_required([pg_test]))
        self.assertFalse(main_cache_prime_required([pg_test, old]))
        self.assertTrue(main_cache_prime_required(["app/rust/crates/integration_pg_v3_e2e/Cargo.toml"]))
        self.assertFalse(main_cache_prime_required(["app/rust/services/temporal/Dockerfile"]))
        self.assertFalse(main_cache_prime_required([TRUTH_FIXTURE_PREFIX + "source.html"]))
        self.assertFalse(main_cache_prime_required(["app/rust/crates/integration_harness/src/lib.rs"]))
        self.assertFalse(main_cache_prime_required([
            "app/rust/crates/integration_harness/src/tests/foo.rs", old,
        ]))
        with self.assertRaises(ValueError):
            main_cache_prime_required([])

    def test_native_release_prime_is_dependency_only_and_uses_exact_affected_graphs(self) -> None:
        for path in ("app/rust/Cargo.toml", "app/rust/Cargo.lock", "rust-toolchain.toml",
                     "automation/scoped_ci_artifacts.py", "automation/run_ci_rust_container.sh"):
            with self.subTest(path=path):
                self.assertTrue(main_cache_prime_required([path]))
        for path in ("app/rust/crates/http_client/src/lib.rs", ".github/workflows/ci.yml",
                     "automation/run_main_cache_prime.py", "automation/report_sccache_failures.py",
                     "infra/cloudflare/seo-static/package.json",
                     "app/rust/crates/integration_pg_v3_e2e/src/tests/fixture.rs"):
            self.assertFalse(main_cache_prime_required([path]))
        self.assertEqual(release_dependency_commands_for_report(
            self.impact("app/rust/crates/http_client/src/lib.rs")), [])
        self.assertEqual(release_dependency_commands_for_report(
            self.impact("app/rust/Cargo.toml")), list(FULL_RELEASE_COMMANDS.items()))
        self.assertEqual(release_dependency_commands_for_report(
            self.impact("app/rust/services/gsc_sync/Cargo.toml")),
            [("effect", FULL_RELEASE_COMMANDS["effect"])])

    def test_main_prime_compiles_cacheable_libraries_not_test_executables(self) -> None:
        report = self.impact("app/rust/crates/http_client/src/lib.rs")
        self.assertEqual(report["analysis"], "scoped")
        self.assertEqual(report["affected_crates"], ["gsc_sync", "http_client"])
        # The independent editorial provider uses this transport. Even a
        # shared HTTP client change must select its native negative E2E.
        self.assertEqual(report["selected_suites"], ["pg_effect_v3"])
        self.assertEqual(prime_commands_for_report(report, self.cargo_metadata()), [
            ["cargo", "build", "--locked", "--lib", "--package", "http_client"],
            ["cargo", "build", "--locked", "--package", "integration_pg_v3_e2e",
             "--features", "e2e", "--lib"],
        ])

    def test_main_prime_google_change_selects_only_required_e2e_harness(self) -> None:
        report = self.impact("app/rust/services/gsc_sync/src/main.rs")
        self.assertEqual(report["affected_crates"], ["gsc_sync"])
        self.assertEqual(report["selected_suites"], ["pg_effect_v3"])
        self.assertEqual(prime_commands_for_report(report, self.cargo_metadata()), [
            ["cargo", "build", "--locked", "--package", "integration_pg_v3_e2e",
             "--features", "e2e", "--lib"],
        ])

    def test_main_prime_compiles_e2e_feature_only_for_real_selected_suite(self) -> None:
        report = self.impact("app/rust/services/outbox_worker/src/worker.rs")
        self.assertEqual(report["selected_suites"], ["outbox_a14"])
        self.assertEqual(prime_commands_for_report(report, self.cargo_metadata()), [
            ["cargo", "build", "--locked", "--lib", "--package", "outbox_worker"],
            ["cargo", "build", "--locked", "--package", "integration_outbox_e2e",
             "--features", "e2e", "--lib"],
        ])

    def test_main_prime_global_unknown_and_broken_lock_fall_back_to_full_workspace(self) -> None:
        for report in (
            self.impact("app/rust/Cargo.toml"),
            self.impact("app/rust/Cargo.lock", lock_snapshots=("broken lock", "still broken")),
        ):
            with self.subTest(reason=report["full_scope_reasons"]):
                self.assertEqual(report["analysis"], "full")
                commands = prime_commands_for_report(report, self.cargo_metadata())
                self.assertEqual(commands[0][:4], ["cargo", "build", "--locked", "--lib"])
                self.assertIn("--package", commands[0])
                self.assertNotIn("--no-run", str(commands))
                self.assertNotIn("--bin", str(commands))
                expected = sorted({SUITE_OWNERS[name]["command"][3]
                                   for name in report["selected_suites"]})
                self.assertEqual(commands[1:], [
                    ["cargo", "build", "--locked", "--package", package,
                     "--features", "e2e", "--lib"] for package in expected
                ])
                self.assertGreaterEqual(len(expected), 7)

    def test_main_prime_scoped_lockfile_tracks_real_consumer_and_suite(self) -> None:
        old = self.lock(("temporal_worker", "0.1.0", ("temporalio-client 1.0.0",)),
                        ("temporalio-client", "1.0.0", ()))
        new = self.lock(("temporal_worker", "0.1.0", ("temporalio-client 1.1.0",)),
                        ("temporalio-client", "1.1.0", ()))
        report = self.impact("app/rust/Cargo.lock", lock_snapshots=(old, new))
        self.assertEqual(report["analysis"], "scoped")
        self.assertEqual(report["selected_suites"], ["temporal_restart"])
        self.assertEqual(prime_commands_for_report(report, self.cargo_metadata()), [
            ["cargo", "build", "--locked", "--package", "integration_temporal_e2e",
             "--features", "e2e", "--lib"],
        ])

    def test_main_prime_does_not_recompile_non_cacheable_runtime_processes(self) -> None:
        report = self.impact(
            "app/rust/services/temporal/src/main.rs",
            TRUTH_FIXTURE_PREFIX + "happy_path_publish_allowed.html",
        )
        self.assertIn("truth_certification", report["selected_suites"])
        self.assertIn("temporal_restart", report["selected_suites"])
        commands = prime_commands_for_report(report, self.cargo_metadata())
        self.assertNotIn(list(WORKER_E2E_PREPARE), commands)
        e2e = [command for command in commands if "--features" in command]
        self.assertEqual(e2e, [
            ["cargo", "build", "--locked", "--package", package,
             "--features", "e2e", "--lib"]
            for package in sorted({SUITE_OWNERS[name]["command"][3]
                                   for name in report["selected_suites"]})
        ])
        self.assertIn("integration_harness", [command[4] for command in e2e])
        self.assertIn("integration_temporal_e2e", [command[4] for command in e2e])

    def test_main_prime_rejects_missing_selected_e2e_library(self) -> None:
        report = self.impact("app/rust/crates/http_client/src/lib.rs")
        metadata = self.cargo_metadata()
        for package in metadata["packages"]:
            if package["name"] == "integration_pg_v3_e2e":
                package["targets"] = [{"kind": ["bin"]}]
        with self.assertRaisesRegex(ValueError, "without integration_pg_v3_e2e library"):
            prime_commands_for_report(report, metadata)

    def test_main_prime_rejects_unrecognized_e2e_command_shape(self) -> None:
        report = self.impact("app/rust/crates/http_client/src/lib.rs")
        with patch("run_main_cache_prime.suite_commands_for_report",
                   return_value=[("pg_effect_v3", ["cargo", "test", "--workspace"])]):
            with self.assertRaisesRegex(ValueError, "unsupported cache-prime E2E command"):
                prime_commands_for_report(report, self.cargo_metadata())

    def test_main_prime_rejects_affected_crate_missing_from_cargo_metadata(self) -> None:
        report = self.impact("app/rust/crates/http_client/src/lib.rs")
        metadata = self.cargo_metadata()
        metadata["packages"] = [p for p in metadata["packages"] if p["name"] != "http_client"]
        with self.assertRaisesRegex(ValueError, "incomplete Cargo metadata"):
            prime_commands_for_report(report, metadata)

    def test_editorial_policy_only_changes_select_real_temporal_consumer(self) -> None:
        # A domain-only or step-only rule change can change the canonical
        # page outcome without touching Temporal workflow source. It must
        # select the live worker/restart path, not just a Cargo unit test.
        for path in (
            "app/rust/crates/seo_steps/src/editorial_wire.rs",
            "app/rust/crates/seo_steps/src/page_wire.rs",
            "app/rust/crates/seo_domain/src/editorial.rs",
            "app/rust/crates/seo_domain/src/page_readiness.rs",
            "app/rust/crates/seo_domain/src/content_contract.rs",
            "app/rust/crates/seo_domain/src/draft_quality.rs",
            "app/rust/crates/seo_domain/src/link_recommendation.rs",
            "app/rust/crates/seo_application/src/drafting.rs",
            "app/rust/crates/seo_steps/src/draft_qa_step.rs",
            "app/rust/crates/seo_steps/src/content_contract_validate_step.rs",
            "app/rust/crates/infrastructure/src/adapters/editorial_llm_adapter/generated_overlay.rs",
        ):
            with self.subTest(path=path):
                report = self.impact(path)
                self.assertIn("temporal_restart", report["selected_suites"])
                self.assertNotIn("publishing_a17", report["selected_suites"])
                self.assertIn("architecture-and-rust", report["selected_ci_jobs"])
                if path in {
                    "app/rust/crates/seo_steps/src/editorial_wire.rs",
                    "app/rust/crates/seo_steps/src/page_wire.rs",
                    "app/rust/crates/seo_domain/src/editorial.rs",
                    "app/rust/crates/seo_domain/src/page_readiness.rs",
                    "app/rust/crates/seo_domain/src/content_contract.rs",
                    "app/rust/crates/seo_domain/src/draft_quality.rs",
                    "app/rust/crates/seo_application/src/drafting.rs",
                    "app/rust/crates/seo_steps/src/draft_qa_step.rs",
                    "app/rust/crates/seo_steps/src/content_contract_validate_step.rs",
                    "app/rust/crates/infrastructure/src/adapters/editorial_llm_adapter/generated_overlay.rs",
                }:
                    self.assertIn("draft_qa_scenario", report["selected_suites"])

        # Domain policy changes select BOTH the genuine full-infrastructure
        # Temporal scenario and independent PostgreSQL fault-injection owner.
        self.assertEqual(SUITE_OWNERS["draft_qa_scenario"]["command"][:7], (
            "cargo", "test", "-p", "integration_temporal_e2e", "--features", "e2e",
            "--lib",
        ))
        self.assertEqual(SUITE_OWNERS["draft_qa_pg_persistence"]["command"][3], "integration_pg_app_e2e")
        repo = Path(__file__).resolve().parents[1]
        scenario_test = repo / "app/rust/crates/integration_temporal_e2e/src/tests/scenario_parity_tests.rs"
        fault_test = repo / "app/rust/crates/integration_pg_app_e2e/src/tests/qa_persistence_tests.rs"
        self.assertIn("fn draft_qa_synthetic_full_scenario_persists_page_draft_on_full_harness()", scenario_test.read_text())
        self.assertIn("fn draft_qa_persistence_rolls_back_late_failure_and_rejects_missing_draft()", fault_test.read_text())
        self.assertIn("draft_qa_pg_persistence", self.impact("app/rust/crates/integration_pg_app_e2e/src/tests/qa_persistence_tests.rs")["selected_suites"])
        self.assertIn("cms_revision_", SUITE_OWNERS["cms_review_revision"]["command"])
        cms_test = repo / "app/rust/crates/integration_pg_app_e2e/src/tests/cms_publish_pg_tests.rs"
        self.assertIn("fn cms_revision_publish_keeps_verified_links_structured_without_duplicate_body_sections()", cms_test.read_text())
        self.assertIn("cms_revision_", cms_test.read_text())

    def test_main_prime_no_compilation_for_runtime_fixture_only(self) -> None:
        report = self.impact(TRUTH_FIXTURE_PREFIX + "happy_path.html")
        self.assertEqual(report["analysis"], "none")
        self.assertIn("truth_certification", report["selected_suites"])
        # A fixture-only PR runs the selected live suite; the accepted-main
        # cache job is intentionally not scheduled for runtime-only bytes.
        self.assertFalse(main_cache_prime_required(report["changed_paths"]))

    def test_worker_readme_only_is_not_delivery_image_or_cloudflare_build(self) -> None:
        readme = "infra/cloudflare/seo-static/README.md"
        report = self.impact(readme)
        self.assertEqual(report["analysis"], "none")
        self.assertEqual(report["selected_images"], [])
        self.assertNotIn("cloudflare-static-build", report["selected_ci_jobs"])
        self.assertFalse(worker_release_decision(report, [readme], manual=False)["worker_required"])
        self.assertIn("non-delivery", report["classified_inputs"][readme])

        real_asset = "infra/cloudflare/seo-static/package.json"
        mixed = self.impact(readme, real_asset)
        self.assertIn("temporal-worker", mixed["selected_images"])
        self.assertIn("cloudflare-static-build", mixed["selected_ci_jobs"])
        self.assertTrue(worker_release_decision(mixed, [readme, real_asset], manual=False)["worker_required"])

    def test_explicit_worker_rebuild_overrides_maintenance_skip(self) -> None:
        paths = [".github/workflows/ci.yml"]
        decision = worker_release_decision(self.impact(*paths), paths, manual=True)
        self.assertTrue(decision["worker_required"])
        self.assertEqual(decision["reason"], "explicit_accepted_main_rebuild")

    def test_full_catalog_release_requires_one_same_source_worker_package(self) -> None:
        paths = [".github/workflows/ci.yml"]
        report = self.impact(*paths)
        decision = worker_release_decision(report, paths, manual=False, complete_release=True)
        self.assertTrue(decision["worker_required"])
        self.assertTrue(decision["cache_export_required"])
        self.assertEqual(decision["reason"], "accepted_complete_catalog_release")
        with self.assertRaises(ValueError):
            worker_release_decision(report, paths, manual=True, complete_release=True)

    def test_image_selector_rejects_unsafe_status_or_empty_main_diff(self) -> None:
        report = self.impact(".github/workflows/ci.yml")
        for changed, malformed in (
            ([], report),
            ([".github/workflows/ci.yml"], {**report, "image_status": {"temporal-worker": "skipped"}}),
            ([".github/workflows/ci.yml"], {**report, "selected_images": []}),
            (["docs/ci-fast-path.md"], report),
        ):
            with self.subTest(changed=changed, malformed=malformed):
                with self.assertRaises(ValueError):
                    worker_release_decision(malformed, changed, manual=False)

    @staticmethod
    def lock(*packages: tuple[str, str, tuple[str, ...]]) -> str:
        """Minimal real-format lockfiles, including local workspace packages."""
        result = ["version = 4"]
        for name, version, dependencies in packages:
            result.extend(("", "[[package]]", f"name = {json.dumps(name)}", f"version = {json.dumps(version)}"))
            if version != "0.1.0":
                result.append('source = "registry+https://github.com/rust-lang/crates.io-index"')
            result.append(f"dependencies = {json.dumps(list(dependencies))}")
        return "\n".join(result) + "\n"

    def test_lock_only_temporal_dependency_is_consumer_aware(self) -> None:
        old = self.lock(("temporal_worker", "0.1.0", ("temporalio-client 1.0.0",)),
                        ("temporalio-client", "1.0.0", ()))
        new = self.lock(("temporal_worker", "0.1.0", ("temporalio-client 1.1.0",)),
                        ("temporalio-client", "1.1.0", ()))
        impact = self.impact("app/rust/Cargo.lock", lock_snapshots=(old, new))
        self.assertEqual(impact["scope"], "scoped")
        self.assertEqual(impact["affected_crates"], ["temporal_worker"])
        self.assertEqual(impact["selected_suites"], ["temporal_restart"])
        self.assertEqual(impact["selected_images"], ["temporal-worker"])
        self.assertNotIn("stack-storage-graph", impact["selected_ci_jobs"])
        self.assertIn("Cargo.lock", str(impact["reasons"]["temporal_worker"]))

    def test_lock_shared_external_dependency_includes_all_consumers(self) -> None:
        old = self.lock(("temporal_worker", "0.1.0", ("shared 1.0.0",)),
                        ("outbox_worker", "0.1.0", ("shared 1.0.0",)),
                        ("shared", "1.0.0", ()))
        new = self.lock(("temporal_worker", "0.1.0", ("shared 1.1.0",)),
                        ("outbox_worker", "0.1.0", ("shared 1.1.0",)),
                        ("shared", "1.1.0", ()))
        impact = self.impact("app/rust/Cargo.lock", lock_snapshots=(old, new))
        self.assertEqual(set(impact["affected_crates"]), {"temporal_worker", "outbox_worker"})
        self.assertEqual(impact["selected_images"], ["temporal-worker"])
        self.assertEqual(set(impact["selected_suites"]), {"temporal_restart", "outbox_a14"})

    def test_removed_lock_dependency_uses_old_graph(self) -> None:
        old = self.lock(("temporal_worker", "0.1.0", ("removed 1.0.0",)),
                        ("removed", "1.0.0", ()))
        new = self.lock(("temporal_worker", "0.1.0", ()))
        self.assertEqual(affected_crates_for_lock_change(old, new, set(self.reverse))[0], {"temporal_worker"})
        impact = self.impact("app/rust/Cargo.lock", lock_snapshots=(old, new))
        self.assertEqual(impact["selected_suites"], ["temporal_restart"])

    def test_manifest_and_lock_change_do_not_force_full(self) -> None:
        old = self.lock(("temporal_worker", "0.1.0", ("sdk 1.0.0",)), ("sdk", "1.0.0", ()))
        new = self.lock(("temporal_worker", "0.1.0", ("sdk 1.1.0",)), ("sdk", "1.1.0", ()))
        impact = self.impact("app/rust/Cargo.lock", "app/rust/services/temporal/Cargo.toml",
                             lock_snapshots=(old, new))
        self.assertEqual(impact["scope"], "scoped")
        self.assertEqual(impact["affected_crates"], ["temporal_worker"])

    def test_known_protobuf_contract_tracks_workspace_and_live_consumers(self) -> None:
        result = self.impact("app/contracts/proto/temporal_payloads.proto")
        self.assertEqual(result["scope"], "scoped")
        self.assertEqual(set(result["affected_crates"]), {"contracts", "primitives", "temporal_worker"})
        self.assertEqual(result["selected_suites"], ["temporal_restart"])
        self.assertIn("product-truth", result["selected_ci_jobs"])

    def test_known_proto_with_generated_inventory_stays_scoped(self) -> None:
        result = self.impact(
            "app/contracts/proto/temporal_payloads.proto", "automation/PROTO_CONTRACTS.md",
        )
        self.assertEqual(result["scope"], "scoped")
        self.assertEqual(set(result["affected_crates"]), {"contracts", "primitives", "temporal_worker"})
        self.assertEqual(result["selected_suites"], ["temporal_restart"])
        self.assertIn("generated manifest", result["classified_inputs"]["automation/PROTO_CONTRACTS.md"])

    def test_orphan_or_unknown_generated_contract_inventory_fails_closed(self) -> None:
        for paths in (
            ("automation/PROTO_CONTRACTS.md",),
            ("automation/PROTO_CONTRACTS.md", "app/contracts/proto/unknown.proto"),
            ("automation/PROTO_CONTRACTS.md", "app/contracts/proto/temporal_payloads.proto",
             "automation/gen_proto_contracts.py"),
        ):
            with self.subTest(paths=paths):
                self.assertEqual(self.impact(*paths)["scope"], "full")

    def test_unknown_schema_contract_and_toolchain_fail_closed(self) -> None:
        for path in ("app/contracts/proto/unknown.proto", "app/db/new_schema.sql", "app/rust/rust-toolchain.toml"):
            with self.subTest(path=path):
                self.assertEqual(self.impact(path)["scope"], "full")

    def test_invalid_missing_or_ambiguous_lock_graph_fails_closed(self) -> None:
        valid = self.lock(("temporal_worker", "0.1.0", ("sdk 1.0.0",)), ("sdk", "1.0.0", ()))
        invalid = ("[[package]]\nname = ", self.lock(("temporal_worker", "0.1.0", ("missing",))),
                   self.lock(("sdk", "1.0.0", ()), ("sdk", "1.0.0", ())))
        for before in invalid:
            with self.subTest(before=before[:35]):
                impact = self.impact("app/rust/Cargo.lock", lock_snapshots=(before, valid))
                self.assertEqual(impact["scope"], "full")
                self.assertTrue(impact["full_scope_reasons"])

    def test_no_resolved_lock_change_is_not_mistaken_for_no_impact(self) -> None:
        locked = self.lock(("temporal_worker", "0.1.0", ()))
        impact = self.impact("app/rust/Cargo.lock", lock_snapshots=(locked, locked))
        self.assertEqual(impact["scope"], "full")

    def test_real_workspace_lock_graph_is_complete(self) -> None:
        lock = (Path(__file__).resolve().parents[1] / "app/rust/Cargo.lock").read_text(encoding="utf-8")
        version, packages, reverse = parsed_lock_graph(lock)
        self.assertEqual(version, 4)
        self.assertGreater(len(packages), len(self.owners))
        self.assertTrue(any(dependents for dependents in reverse.values()))

    def test_locked_checksum_change_selects_same_consumers(self) -> None:
        old = self.lock(("temporal_worker", "0.1.0", ("sdk 1.0.0",)), ("sdk", "1.0.0", ()))
        new = old.replace('dependencies = []', 'checksum = "changed"\ndependencies = []')
        result = self.impact("app/rust/Cargo.lock", lock_snapshots=(old, new))
        self.assertEqual(result["affected_crates"], ["temporal_worker"])

    def test_cargo_metadata_failure_forces_full_and_preserves_all_crates(self) -> None:
        owners, reverse = declared_workspace_owners()
        self.assertGreaterEqual(len(owners), 20)
        result = analyze(
            ["app/rust/Cargo.lock"], owners, reverse, base="BASE", head="HEAD",
            forced_full_reasons=("full: cargo metadata failure",),
        )
        self.assertEqual(result["scope"], "full")
        self.assertEqual(set(result["affected_crates"]), set(reverse))
        self.assertEqual(set(result["selected_ci_jobs"]), NONTRUTH_FULL_CI_OWNERS)

    def test_isolated_gsc_selects_native_e2e_without_other_service_changes(self) -> None:
        result = self.impact("app/rust/services/gsc_sync/src/main.rs")
        self.assertEqual(result["affected_crates"], ["gsc_sync"])
        self.assertTrue(result["mandatory_full_ci_gate"])
        self.assertEqual(result["selected_suites"], ["pg_effect_v3"])
        self.assertEqual(result["selected_images"], [])

    def test_acquisition_source_issuer_change_selects_exact_native_temporal_e2e(self) -> None:
        report = self.impact("app/rust/services/acquisition_source_issuer/src/main.rs")
        self.assertIn("acquisition_native_v2", report["selected_suites"])
        self.assertIn(
            ("acquisition_native_v2", "acquisition_native_v2_", 2),
            E2E_SHARD_RUNS["temporal_acquisition"],
        )

    def test_temporal_source_selects_real_restart_e2e_and_worker_image(self) -> None:
        result = self.impact("app/rust/services/temporal/src/main.rs")
        self.assertEqual(result["affected_crates"], ["temporal_worker"])
        self.assertEqual(result["selected_suites"], ["temporal_restart"])
        self.assertEqual(result["selected_images"], ["temporal-worker"])
        selected = SUITE_OWNERS[result["selected_suites"][0]]
        self.assertEqual(selected["prepare"][:3], ("cargo", "build", "--locked"))
        self.assertEqual(set(selected["runtime_binaries"]), {
            "INTEGRATION_TEMPORAL_WORKER_BIN", "INTEGRATION_OUTBOX_WORKER_BIN",
        })
        self.assertNotIn("--target-dir", selected["prepare"])

    def test_dataforseo_owner_changes_cannot_skip_real_pg_denial(self) -> None:
        for path in (
            "app/rust/services/temporal_dataforseo/src/main.rs",
            "app/rust/crates/dataforseo_contracts/src/lib.rs",
            "app/rust/crates/integration_pg_app_e2e/src/tests/dataforseo_owner_pg_tests.rs",
        ):
            with self.subTest(path=path):
                report = self.impact(path)
                self.assertIn("dataforseo_owner_pg_v1", report["selected_suites"])
                self.assertIn("architecture-and-rust", report["selected_ci_jobs"])
                command = SUITE_OWNERS["dataforseo_owner_pg_v1"]["command"]
                self.assertEqual(command[3], "integration_pg_app_e2e")
                self.assertEqual(command[7], "dataforseo_owner_pg_")
                self.assertNotIn("INTEGRATION_TEMPORAL_WORKER_BIN",
                                 SUITE_OWNERS["dataforseo_owner_pg_v1"].get("runtime_binaries", {}))

    def test_dataforseo_new_migration_cannot_skip_real_pg_shard(self) -> None:
        report = self.impact("app/db/migrations/20261127_0001_dataforseo_owner_v1_admission.sql")
        self.assertEqual(report["scope"], "full")
        self.assertIn("dataforseo_owner_pg_v1", report["selected_suites"])
        self.assertIn(
            ("dataforseo_owner_pg_v1", "dataforseo_owner_pg_", 1),
            E2E_SHARD_RUNS["pg_app_truth"],
        )

    def test_paid_dataforseo_v2_owner_is_required_in_existing_pg_app_truth_shard(self) -> None:
        suite = "dataforseo_paid_owner_pg_v2"
        owner = SUITE_OWNERS[suite]
        self.assertEqual(
            owner["command"],
            ("cargo", "test", "-p", "integration_pg_app_e2e", "--features", "e2e",
             "--lib", "dataforseo_paid_owner_v2_", "--locked", "--", "--nocapture"),
        )
        self.assertIn(suite, FULL_VERIFY_E2E_SUITES)
        self.assertIn(
            (suite, "dataforseo_paid_owner_v2_", 1), E2E_SHARD_RUNS["pg_app_truth"],
        )
        for path in (
            "app/db/migrations/20261128_0001_dataforseo_paid_owner_v2.sql",
            "app/db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql",
            "app/rust/crates/integration_pg_app_e2e/src/tests/dataforseo_paid_owner_v2_tests.rs",
            "app/rust/services/temporal_dataforseo/src/paid_provider.rs",
        ):
            with self.subTest(path=path):
                report = self.impact(path)
                self.assertIn(suite, report["selected_suites"])
                self.assertIn("architecture-and-rust", report["selected_ci_jobs"])
                self.assertIn("verify", report["selected_ci_jobs"])

    def test_publishing_change_selects_real_a17_integration(self) -> None:
        result = self.impact("app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter/finalize_publish.rs")
        self.assertEqual(result["selected_suites"], ["publishing_a17"])

    def test_domain_publication_license_and_materialization_keep_a17_owner(self) -> None:
        # Old Temporal orchestration steps are being moved under one domain
        # owner. Rename diffs include both paths; each side must be covered.
        for path in (
            "app/rust/crates/seo_steps/src/licensing_gate_step.rs",
            "app/rust/crates/seo_steps/src/publish_materialize_step.rs",
            "app/rust/crates/seo_steps/src/finalize_publish_step.rs",
            "app/rust/crates/seo_domain/src/publishing/license.rs",
            "app/rust/crates/seo_domain/src/publishing/materialization.rs",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertEqual(result["analysis"], "scoped")
                self.assertIn("publishing_a17", result["selected_suites"])
                self.assertIn("architecture-and-rust", result["selected_ci_jobs"])

    def test_render_preview_policy_and_wire_changes_select_publishing_a17(self) -> None:
        for path in (
            "app/rust/crates/seo_domain/src/render_preview.rs",
            "app/rust/crates/seo_steps/src/render_preview_validate_step.rs",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertEqual(result["scope"], "scoped")
                self.assertEqual(result["selected_suites"], ["publishing_a17"])
                self.assertIn("architecture-and-rust", result["selected_ci_jobs"])

    def test_cms_review_domain_port_and_sql_select_real_revision_e2e(self) -> None:
        for path in (
            "app/rust/crates/seo_domain/src/cms_revision.rs",
            "app/rust/crates/seo_domain/src/review_decision.rs",
            "app/rust/crates/seo_application/src/cms_review.rs",
            "app/rust/services/cli_tools/src/cli/cms_decision.rs",
            "app/rust/crates/seo_application/src/review_publish.rs",
            "app/rust/crates/seo_steps/src/cms_review_wire.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter/types_review_helpers.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_seo_cms_adapter/human_review_decision.rs",
            "app/rust/services/temporal/src/workflows/seo_site_build_canonical_cutover.rs",
            "app/rust/services/temporal/src/workflows/seo_site_build_canonical_cutover/page_publish.rs",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertEqual(result["analysis"], "scoped")
                self.assertIn("cms_review_revision", result["selected_suites"])
                if path.startswith("app/rust/services/temporal/"):
                    self.assertIn("temporal_restart", result["selected_suites"])
        suite = SUITE_OWNERS["cms_review_revision"]
        self.assertIn(
            "cms_revision_",
            suite["command"],
        )

    def test_outbox_change_selects_real_a14_integration(self) -> None:
        result = self.impact("app/rust/crates/infrastructure/src/adapters/sqlx_outbox_adapter.rs")
        self.assertEqual(result["selected_suites"], ["outbox_a14"])

    def test_verified_rule_projection_effects_select_real_outbox_and_knowledge_integrations(self) -> None:
        path = "app/rust/crates/infrastructure/src/adapters/verified_rule_projection_adapter.rs"
        result = self.impact(path)
        self.assertEqual(result["analysis"], "scoped")
        self.assertEqual(result["selected_suites"], ["knowledge_a13", "outbox_a14"])

    def test_truth_write_transaction_selects_actual_postgres_outbox_suite(self) -> None:
        for path in (
            "app/rust/services/temporal/src/activities/operations/truth_write_and_fixture_tests.rs",
            "app/rust/crates/infrastructure/src/adapters/raw_crawl_adapter/source_registry.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_hitl_adapter.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_step_ledger_adapter.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_seo_adapter/projection_runtime_store.rs",
            "app/rust/crates/integration_outbox_e2e/src/tests/outbox_delivery_tests.rs",
            "app/rust/crates/integration_outbox_e2e/src/tests/pg_migration_upgrade_tests.rs",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertIn("outbox_a14", result["selected_suites"])
                self.assertIn("outbox_a14_", dict(suite_commands_for_report(result))["outbox_a14"])

    def test_truth_adjudication_change_selects_real_postgres_integrity_suite(self) -> None:
        for path in (
            "app/rust/crates/truth_domain/src/contradictions.rs",
            "app/rust/crates/truth_domain/src/review_decisions.rs",
            "app/rust/services/temporal/src/activities/operations/truth_extraction_ops/contradiction_adjudication.rs",
            "app/rust/crates/integration_harness/src/tests/truth_runtime_tests.rs",
            "app/rust/crates/integration_harness/src/tests/synthetic_runtime_helpers.rs",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertIn("truth_adjudication_integrity", result["selected_suites"])
                self.assertIn(
                    "truth_adjudication_",
                    dict(suite_commands_for_report(result))["truth_adjudication_integrity"],
                )
                if path.startswith("app/rust/services/temporal/"):
                    self.assertIn("temporal_restart", result["selected_suites"])

    def test_public_static_render_change_selects_real_cms_and_pg_suite(self) -> None:
        for path in (
            "app/rust/crates/infrastructure/src/adapters/sqlx_static_site_adapter.rs",
            "app/rust/crates/infrastructure/src/adapters/static_site_builder_adapter.rs",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertIn("cms_review_revision", result["selected_suites"])
                self.assertIn("cms_revision_", dict(suite_commands_for_report(result))["cms_review_revision"])

    def test_knowledge_read_change_selects_postgres_a13(self) -> None:
        result = self.impact("app/rust/crates/seo_application/src/knowledge.rs")
        self.assertEqual(result["selected_suites"], ["knowledge_a13"])

    def test_real_neighbor_adapter_change_selects_existing_qdrant_a13(self) -> None:
        result = self.impact("app/rust/crates/runtime_composition/src/adapters/semantic_neighbor_search_adapter.rs")
        self.assertEqual(result["analysis"], "scoped")
        self.assertEqual(result["selected_suites"], ["knowledge_a13"])

    def test_editorial_source_context_port_changes_select_real_qdrant_a13(self) -> None:
        for path in (
            "app/rust/crates/seo_application/src/drafting.rs",
            "app/rust/crates/runtime_composition/src/adapters/seo_ports_sqlx_adapter/source_context_projection_ports.rs",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertEqual(result["analysis"], "scoped")
                self.assertIn("knowledge_a13", result["selected_suites"])

    def test_unknown_global_change_fails_closed_to_a17(self) -> None:
        result = self.impact("app/db/schema.sql")
        self.assertEqual(result["analysis"], "full")
        self.assertIn("publishing_a17", result["selected_suites"])
        self.assertIn("outbox_a14", result["selected_suites"])
        self.assertIn("knowledge_a13", result["selected_suites"])

    def test_isolated_analytics(self) -> None:
        self.assertEqual(self.impact("app/rust/services/analytics_svc/src/main.rs")["affected_services"], ["analytics_svc"])

    def test_graph_change_includes_reverse_consumers(self) -> None:
        got = self.impact("app/rust/crates/graph_neo4j/src/lib.rs")
        self.assertEqual(
            set(got["affected_crates"]),
            {"graph_neo4j", "runtime_composition", "analytics_svc", "temporal_worker",
             "outbox_worker", "integration_harness"},
        )
        self.assertEqual(got["selected_suites"], ["graph_query"])
        self.assertEqual(
            dict(suite_commands_for_report(got))["graph_query"],
            ["cargo", "test", "-p", "integration_graph_e2e", "--features", "e2e",
             "--lib", "graph_capability_", "--locked", "--", "--nocapture"],
        )

    def test_new_graph_link_e2e_source_selects_existing_graph_owner(self) -> None:
        for path in (
            "app/rust/crates/integration_harness/src/tests/provider_runtime_surface_tests.rs",
            "app/rust/crates/integration_harness/src/containers.rs",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertIn("graph_query", result["selected_suites"])
                self.assertEqual(dict(suite_commands_for_report(result))["graph_query"][7], "graph_capability_")

    def test_http_change_includes_gsc_only(self) -> None:
        self.assertEqual(set(self.impact("app/rust/crates/http_client/src/lib.rs")["affected_crates"]), {"http_client", "gsc_sync"})

    def test_vector_change_does_not_rebuild_unrelated_analytics_or_gsc(self) -> None:
        result = self.impact("app/rust/crates/vector_qdrant/src/lib.rs")
        self.assertEqual(
            set(result["affected_crates"]),
            {"vector_qdrant", "runtime_composition", "temporal_worker", "outbox_worker",
             "integration_harness"},
        )
        self.assertEqual(result["selected_suites"], ["temporal_qdrant_v8", "vector_admitted_projection", "vector_projection"])

    def test_common_contracts_are_transitive(self) -> None:
        self.assertEqual(set(self.impact("app/rust/crates/contracts/src/lib.rs")["affected_crates"]), {"contracts", "primitives", "temporal_worker"})

    def test_global_inputs_fail_closed(self) -> None:
        paths = (
            "contracts/proto/temporal_payloads.proto",
            "app/db/schema.sql",
            ".github/workflows/ci.yml",
            "automation/check_seo_crate_graph.py",
            "docker-compose.yml",
            "analytics_lab/proto/analytics.proto",
        )
        for path in paths:
            with self.subTest(path=path):
                outcome = self.impact(path)
                self.assertEqual(outcome["analysis"], "full")
                self.assertEqual(len(outcome["affected_crates"]), len(self.reverse))

    def test_full_workspace_tests_can_use_existing_verify_owner_without_coverage_gap(self) -> None:
        # The two existing jobs may execute separate Cargo phases in parallel
        # only if every FULL plan requires both of them. Scoped Rust edits keep
        # their package-level feedback; non-Rust edits need no Cargo run.
        for path in (
            "app/rust/Cargo.toml",
            "app/db/schema.sql",
            ".github/workflows/ci.yml",
            "automation/ci_impact.py",
            "unmapped/new_input.txt",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertEqual(result["scope"], "full")
                self.assertEqual(result["ci_job_status"]["architecture-and-rust"], "required")
                self.assertEqual(result["ci_job_status"]["verify"], "required")
                self.assertEqual(commands_for_report(result, check_only=False), [
                    ["cargo", "test", "--workspace", "--locked"],
                ])

        scoped = self.impact("app/rust/crates/http_client/src/lib.rs")
        self.assertEqual(scoped["scope"], "scoped")
        self.assertIn("architecture-and-rust", scoped["selected_ci_jobs"])
        self.assertIn("verify", scoped["selected_ci_jobs"])
        self.assertNotIn("--workspace", str(commands_for_report(scoped, check_only=False)))

        for path in ("docs/ARCHITECTURE_BOUNDARIES.md", "automation/report_sccache_failures.py"):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertEqual(result["scope"], "none")
                self.assertEqual(commands_for_report(result, check_only=False), [])
                self.assertNotIn("architecture-and-rust", result["selected_ci_jobs"])

    def test_exact_ci_only_inputs_run_verify_without_rust_compilation(self) -> None:
        for path in (
            "automation/check_ci_workflow_contract.py",
            "automation/check_expert_core_activation_contract.py",
            "automation/report_sccache_failures.py",
            "automation/check_json_boundary_policy.py",
            "automation/check_json_boundary_policy_tests.py",
            "automation/check_operation_wire_boundary.py",
            "automation/test_operation_wire_boundary.py",
            "automation/measure_owner_rebuild.py",
            "automation/check_owner_rebuild.py",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertEqual(result["scope"], "none")
                self.assertEqual(result["affected_crates"], [])
                self.assertEqual(result["selected_suites"], [])
                self.assertEqual(result["selected_images"], [])
                self.assertEqual(result["selected_ci_jobs"], ["verify"])
                self.assertIn("known CI-only", result["classified_inputs"][path])

    def test_physical_study_only_pair_skips_worker_release_but_never_runtime_checks(self) -> None:
        study_files = [
            "automation/measure_owner_rebuild.py",
            "automation/check_owner_rebuild.py",
        ]
        study = self.impact(*study_files)
        self.assertEqual(study["scope"], "none")
        self.assertEqual(study["selected_ci_jobs"], ["verify"])
        self.assertFalse(worker_release_decision(study, study_files, manual=False)["worker_required"])

        runtime_path = "app/rust/services/temporal/src/workflows/seo_site_build_canonical_cutover.rs"
        runtime = self.impact(*study_files, runtime_path)
        self.assertEqual(runtime["scope"], "scoped")
        self.assertIn("temporal_restart", runtime["selected_suites"])
        self.assertIn("architecture-and-rust", runtime["selected_ci_jobs"])
        self.assertIn("verify", runtime["selected_ci_jobs"])
        self.assertTrue(worker_release_decision(
            runtime, [*study_files, runtime_path], manual=False,
        )["worker_required"])

        unknown_path = "automation/unreviewed_physical_override.py"
        unknown = self.impact(*study_files, unknown_path)
        self.assertEqual(unknown["scope"], "full")
        self.assertEqual(set(unknown["selected_ci_jobs"]), NONTRUTH_FULL_CI_OWNERS)
        self.assertTrue(worker_release_decision(
            unknown, [*study_files, unknown_path], manual=False,
        )["worker_required"])

    def test_unknown_ci_and_impact_control_files_still_fail_closed(self) -> None:
        for path in (
            ".github/workflows/ci.yml",
            ".github/workflows/ci-deep.yml",
            ".github/workflows/rust-cache-prime.yml",
            ".github/workflows/worker-image.yml",
            ".github/workflows/future-build.yml",
            "automation/ci_impact.py",
            "automation/check_ci_impact.py",
            "automation/check_worker_dependency_skeleton.py",
            "automation/run_scoped_cargo_feedback.py",
            "automation/future_ci_driver.py",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertEqual(result["scope"], "full")
                self.assertEqual(set(result["selected_ci_jobs"]), NONTRUTH_FULL_CI_OWNERS)

    def test_ci_only_file_does_not_hide_a_real_runtime_change(self) -> None:
        result = self.impact(
            "automation/check_ci_workflow_contract.py",
            "app/rust/services/temporal/src/workflows/seo_site_build_canonical_cutover.rs",
        )
        self.assertEqual(result["scope"], "scoped")
        self.assertIn("temporal_restart", result["selected_suites"])
        self.assertIn("architecture-and-rust", result["selected_ci_jobs"])
        self.assertIn("verify", result["selected_ci_jobs"])
        self.assertNotIn("stack-storage-graph", result["selected_ci_jobs"])

    def test_reviewed_json_boundary_checkers_do_not_hide_live_owner_or_unknown_inputs(self) -> None:
        checker_paths = (
            "automation/check_json_boundary_policy.py",
            "automation/check_json_boundary_policy_tests.py",
        )
        checked = self.impact(*checker_paths)
        self.assertEqual(checked["scope"], "none")
        self.assertEqual(checked["selected_ci_jobs"], ["verify"])
        # A real Temporal owner still selects its physical restart/History
        # suites. The checker merely adds fast source-policy acceptance.
        live = self.impact(*checker_paths, "app/rust/services/temporal/src/main.rs")
        self.assertEqual(live["scope"], "scoped")
        self.assertIn("temporal_restart", live["selected_suites"])
        self.assertIn("windows-operator-smoke", live["selected_ci_jobs"])
        self.assertIn("verify", live["selected_ci_jobs"])
        self.assertIn("architecture-and-rust", live["selected_ci_jobs"])
        # Arbitrary CI automation remains full, and cannot piggyback on an
        # exact safe checker allowlist to conceal a changed workflow gate.
        for unknown in ("automation/new_json_policy_driver.py", ".github/workflows/ci.yml"):
            with self.subTest(unknown=unknown):
                result = self.impact(*checker_paths, unknown)
                self.assertEqual(result["scope"], "full")
                self.assertEqual(set(result["selected_ci_jobs"]), NONTRUTH_FULL_CI_OWNERS)

    def test_wire_and_topology_audits_preserve_exact_ci_owners(self) -> None:
        wire = (
            "automation/check_operation_wire_boundary.py",
            "automation/test_operation_wire_boundary.py",
        )
        topology = "infra/temporal/check_v3_evaluation_topology.py"
        checked = self.impact(*wire)
        self.assertEqual(checked["scope"], "none")
        self.assertEqual(checked["selected_ci_jobs"], ["verify"])
        self.assertEqual(checked["selected_images"], [])
        topo = self.impact(*wire, topology)
        self.assertEqual(topo["scope"], "none")
        self.assertEqual(topo["affected_crates"], [])
        self.assertEqual(topo["selected_images"], [])
        self.assertEqual(set(topo["selected_ci_jobs"]), {"verify", "stack-temporal-postgres18"})
        live = self.impact(*wire, topology, "app/rust/services/temporal/src/main.rs")
        self.assertEqual(live["scope"], "scoped")
        self.assertIn("temporal_restart", live["selected_suites"])
        self.assertTrue({"verify", "architecture-and-rust", "stack-temporal-postgres18"}
                        .issubset(live["selected_ci_jobs"]))
        for unknown in ("automation/future_wire_checker.py", "infra/temporal/new_runtime_script.py",
                        "automation/ci_impact.py"):
            with self.subTest(unknown=unknown):
                full = self.impact(*wire, topology, unknown)
                self.assertEqual(full["scope"], "full")
                self.assertEqual(set(full["selected_ci_jobs"]), NONTRUTH_FULL_CI_OWNERS)

    def test_unknown_file_is_full_scope(self) -> None:
        self.assertEqual(self.impact("unmapped/thing.txt")["analysis"], "full")

    def test_explanatory_markdown_needs_no_rust_suite_or_image(self) -> None:
        outcome = self.impact("docs/ARCHITECTURE_BOUNDARIES.md")
        self.assertEqual(outcome["scope"], "none")
        self.assertEqual(outcome["selected_suites"], [])
        self.assertEqual(outcome["selected_images"], [])
        self.assertEqual(outcome["selected_ci_jobs"], [])
        self.assertEqual(set(outcome["ci_job_status"].values()), {"not_applicable"})
        self.assertIn("documentation", outcome["classified_inputs"]["docs/ARCHITECTURE_BOUNDARIES.md"])

    def test_reviewed_automation_markdown_needs_only_fast_verify(self) -> None:
        # PR #83 changed only this operator document but previously triggered
        # a full workspace Rust/PG/Temporal run (~230s Rust + 71s verify).
        # Preserve the policy check without treating Markdown as executable.
        for path in (
            "automation/00_ENTRYPOINT.md",
            "automation/FSM_TYPED_PHASE_IMPERATIVE_PLAN.md",
            "automation/INTEGRITY_RUNBOOK.md",
            "automation/LAYER_MAP.md",
            "automation/NEW_OPERATION_PLAYBOOK.md",
            "automation/OPS_CANONICALS.md",
            "automation/PROJECT_NAVIGATION_MAP.md",
            "automation/README.md",
            "infra/site_architect/README.md",
        ):
            with self.subTest(path=path):
                result = self.impact(path)
                self.assertEqual(result["scope"], "none")
                self.assertEqual(result["affected_crates"], [])
                self.assertEqual(result["selected_suites"], [])
                self.assertEqual(result["selected_images"], [])
                self.assertEqual(result["selected_ci_jobs"], ["verify"])
                self.assertIn("source-policy Markdown", result["classified_inputs"][path])
                self.assertFalse(main_cache_prime_required([path]))
                self.assertFalse(worker_release_decision(result, [path], manual=False)["worker_required"])

    def test_automation_markdown_cannot_hide_executable_input(self) -> None:
        path = "automation/NEW_OPERATION_PLAYBOOK.md"
        # New unknown Markdown and policy generator inventory stay fail-closed.
        for unknown in ("automation/NEW_UNOWNED_POLICY.md", "automation/PROTO_CONTRACTS.md"):
            self.assertEqual(self.impact(unknown)["scope"], "full")
        # Mixed content selects the real runtime consumer, not just verify.
        result = self.impact(path, "app/rust/services/temporal/src/main.rs")
        self.assertEqual(result["scope"], "scoped")
        self.assertIn("architecture-and-rust", result["selected_ci_jobs"])
        self.assertIn("verify", result["selected_ci_jobs"])
        self.assertIn("temporal_restart", result["selected_suites"])
        self.assertTrue(worker_release_decision(result, result["changed_paths"], manual=False)["worker_required"])

    def test_draft_qa_sql_atomicity_change_selects_actual_postgres_rollback_suite(self) -> None:
        path = "app/rust/crates/infrastructure/src/adapters/sqlx_seo_adapter/draft_publish_rebuild_persistence.rs"
        outcome = self.impact(path)
        self.assertEqual(outcome["scope"], "scoped")
        self.assertIn("draft_qa_scenario", outcome["selected_suites"])
        self.assertIn("draft_qa_pg_persistence", outcome["selected_suites"])
        self.assertIn("architecture-and-rust", outcome["selected_ci_jobs"])
        self.assertIn("draft_qa_persistence_rolls_back_late_failure_and_rejects_missing_draft",
                      dict(suite_commands_for_report(outcome))["draft_qa_pg_persistence"])

    def test_planning_and_projection_atomicity_select_actual_postgres_suite(self) -> None:
        for path in (
            "app/rust/crates/seo_steps/src/global_site_reconcile_step.rs",
            "app/rust/crates/seo_domain/src/link_recommendation.rs",
            "app/rust/crates/pg_runtime_ports/src/planning_ports.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_seo_adapter/planning_persistence.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_seo_adapter/navigation_persistence.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_seo_adapter/shared_helpers.rs",
            "app/rust/crates/infrastructure/src/adapters/sqlx_seo_adapter/projection_status.rs",
            "app/rust/crates/integration_harness/src/tests/provider_runtime_surface_tests.rs",
        ):
            with self.subTest(path=path):
                outcome = self.impact(path)
                self.assertIn("planning_atomicity", outcome["selected_suites"])
                self.assertIn("architecture-and-rust", outcome["selected_ci_jobs"])
                self.assertIn("planning_atomic_", dict(suite_commands_for_report(outcome))["planning_atomicity"])

        # One canonical Qdrant key builder is also exercised by Draft QA's
        # existing PostgreSQL retry and idempotency assertions.
        self.assertIn(
            "draft_qa_scenario",
            self.impact("app/rust/crates/infrastructure/src/adapters/sqlx_seo_adapter/shared_helpers.rs")["selected_suites"],
        )

    def test_historical_truth_report_is_not_a_live_rust_fixture(self) -> None:
        outcome = self.impact("docs/runs/r3_contradiction_handling.json")
        self.assertEqual(outcome["scope"], "none")
        self.assertEqual(outcome["selected_suites"], [])
        self.assertEqual(outcome["selected_ci_jobs"], ["product-truth", "verify"])
        self.assertIn("historical", outcome["classified_inputs"]["docs/runs/r3_contradiction_handling.json"])

    def test_policy_markdown_still_runs_source_acceptance_without_rust_or_docker(self) -> None:
        outcome = self.impact("docs/OPS_RUNTIME_RUNBOOK.md")
        self.assertEqual(outcome["scope"], "none")
        self.assertEqual(outcome["selected_ci_jobs"], ["product-truth", "verify"])
        self.assertEqual(outcome["selected_images"], [])
        self.assertIn("source-policy", outcome["classified_inputs"]["docs/OPS_RUNTIME_RUNBOOK.md"])

    def test_analytics_lab_python_uses_python_owner_not_rust(self) -> None:
        outcome = self.impact("infra/analytics_lab/src/runner.py")
        self.assertEqual(outcome["scope"], "none")
        self.assertEqual(outcome["selected_ci_jobs"], ["verify"])

    def test_container_delivery_input_without_narrow_owner_fails_closed(self) -> None:
        for path in ("app/rust/services/temporal/Dockerfile", "infra/analytics_lab/Dockerfile"):
            with self.subTest(path=path):
                outcome = self.impact(path)
                self.assertEqual(set(outcome["selected_ci_jobs"]), set(FULL_CI_PR_OWNERS))

    def test_live_truth_fixture_selects_its_real_e2e_without_other_images(self) -> None:
        path = "app/rust/crates/integration_harness/fixtures/visa_truth_certification/happy_path_publish_allowed_source.html"
        outcome = self.impact(path)
        self.assertEqual(outcome["scope"], "none")
        self.assertEqual(outcome["direct_crates"], [])
        self.assertEqual(outcome["affected_crates"], [])
        self.assertEqual(outcome["selected_suites"], ["temporal_restart", "truth_certification"])
        # No Cargo crate changed, but both real native E2E suites must still
        # run in the gated matrix. `scope=none` is not permission to skip.
        self.assertIn("rust-scoped-native-e2e", outcome["selected_ci_jobs"])
        self.assertIn("rust-scoped-runtime-compiler", outcome["selected_ci_jobs"])
        self.assertIn("rust-scoped-harness-compiler", outcome["selected_ci_jobs"])
        self.assertNotIn("rust-scoped-cargo-tests", outcome["selected_ci_jobs"])
        self.assertEqual(scoped_native_e2e_suites_for_report(outcome),
                         ["temporal_restart", "truth_certification"])
        self.assertEqual(commands_for_report(outcome, check_only=False), [])
        self.assertEqual(outcome["suite_fixture_ids"], {"truth_certification": ["happy_path_publish_allowed"]})
        self.assertEqual(SUITE_OWNERS["temporal_restart"]["prepare"],
                         SUITE_OWNERS["truth_certification"]["prepare"])
        self.assertEqual(SUITE_OWNERS["temporal_restart"]["runtime_binaries"],
                         SUITE_OWNERS["truth_certification"]["runtime_binaries"])
        self.assertEqual(suite_environment_for_report(outcome, "truth_certification"), {
            "TRUTH_CERT_FIXTURE_IDS": "happy_path_publish_allowed",
        })
        self.assertEqual(outcome["selected_images"], [])
        self.assertIn("architecture-and-rust", outcome["selected_ci_jobs"])
        self.assertIn("product-truth", outcome["selected_ci_jobs"])
        self.assertNotIn("stack-temporal-postgres18", outcome["selected_ci_jobs"])
        self.assertNotIn("stack-storage-graph", outcome["selected_ci_jobs"])
        selected_commands = dict(suite_commands_for_report(outcome))
        self.assertIn("temporal_restart", selected_commands)
        self.assertIn("canonical_temporal_", selected_commands["temporal_restart"])
        command = selected_commands["truth_certification"]
        self.assertIn("truth_certification_suite_matches_fixture_expectations", command)

    def test_real_temporal_editorial_gate_e2e_selects_both_runtime_and_cms(self) -> None:
        outcome = self.impact("app/rust/crates/integration_temporal_e2e/src/tests/manual_llm_temporal_tests.rs")
        self.assertIn("temporal_restart", outcome["selected_suites"])
        self.assertNotIn("cms_review_revision", outcome["selected_suites"])
        command = dict(suite_commands_for_report(outcome))["temporal_restart"]
        self.assertIn("canonical_temporal_", command)

    def test_unrelated_live_html_selects_only_truth_e2e_without_manual_restart(self) -> None:
        outcome = self.impact(TRUTH_FIXTURE_PREFIX + "agency_override_denied.html")
        self.assertEqual(outcome["selected_suites"], ["truth_certification"])
        self.assertIn("rust-scoped-native-e2e", outcome["selected_ci_jobs"])
        self.assertIn("rust-scoped-runtime-compiler", outcome["selected_ci_jobs"])
        self.assertIn("rust-scoped-harness-compiler", outcome["selected_ci_jobs"])
        self.assertEqual(scoped_native_e2e_suites_for_report(outcome), ["truth_certification"])
        self.assertEqual(outcome["suite_fixture_ids"], {"truth_certification": ["agency_override_denied"]})
        self.assertEqual(commands_for_report(outcome, check_only=False), [])

    def test_truth_manifest_change_or_unowned_html_runs_full_suite(self) -> None:
        for path in (
            TRUTH_FIXTURE_PREFIX + "happy_path_publish_allowed.json",
            TRUTH_FIXTURE_PREFIX + "unowned_fixture.html",
        ):
            with self.subTest(path=path):
                outcome = self.impact(path)
                self.assertEqual(outcome["selected_suites"], ["temporal_restart", "truth_certification"])
                self.assertEqual(outcome["suite_fixture_ids"], {})
                self.assertIn("full:", outcome["suite_fixture_reasons"]["truth_certification"][0])
                self.assertEqual(suite_environment_for_report(outcome, "truth_certification"), {})

    def test_shared_html_input_selects_every_manifest_consumer(self) -> None:
        with TemporaryDirectory() as tmp:
            folder = Path(tmp) / TRUTH_FIXTURE_PREFIX
            folder.mkdir(parents=True)
            (folder / "shared.html").write_text("<html></html>", encoding="utf-8")
            for fixture_id in ("consumer_a", "consumer_b"):
                (folder / (fixture_id + ".json")).write_text(json.dumps({
                    "fixture_id": fixture_id,
                    "source_inputs": {"pages": [{"html_file": "shared.html"}]},
                }), encoding="utf-8")
            ids, reasons = truth_fixture_ids_for_paths(
                [TRUTH_FIXTURE_PREFIX + "shared.html"], root=Path(tmp),
            )
            self.assertEqual(ids, ["consumer_a", "consumer_b"])
            self.assertIn("consumer_b", reasons[0])

    def test_incomplete_manifest_never_selects_one_fixture_silently(self) -> None:
        with TemporaryDirectory() as tmp:
            folder = Path(tmp) / TRUTH_FIXTURE_PREFIX
            folder.mkdir(parents=True)
            (folder / "source.html").write_text("<html></html>", encoding="utf-8")
            (folder / "bad.json").write_text("{malformed", encoding="utf-8")
            ids, reasons = truth_fixture_ids_for_paths(
                [TRUTH_FIXTURE_PREFIX + "source.html"], root=Path(tmp),
            )
            self.assertIsNone(ids)
            self.assertIn("full:", reasons[0])

    def test_malformed_or_unowned_filter_plan_is_rejected(self) -> None:
        outcome = self.impact(TRUTH_FIXTURE_PREFIX + "happy_path_publish_allowed_source.html")
        for ids in ([], ["bad,other"], ["happy_path_publish_allowed"] * 2, [123]):
            with self.subTest(ids=ids):
                invalid = dict(outcome, suite_fixture_ids={"truth_certification": ids})
                with self.assertRaises(ValueError):
                    suite_commands_for_report(invalid)
        invalid = dict(outcome, suite_fixture_ids={"unknown": ["happy_path_publish_allowed"]})
        with self.assertRaises(ValueError):
            suite_commands_for_report(invalid)

    def test_external_fixture_filter_cannot_override_exact_source_plan(self) -> None:
        for variable in ("TRUTH_CERT_LIMIT", "TRUTH_CERT_FIXTURE_IDS"):
            with self.subTest(variable=variable):
                with self.assertRaises(ValueError):
                    require_clean_truth_filter_environment(
                        "truth_certification", environment={variable: "1"},
                    )
        require_clean_truth_filter_environment("truth_certification", environment={})
        require_clean_truth_filter_environment("knowledge_a13", environment={"TRUTH_CERT_LIMIT": "1"})

    def test_delivery_script_selects_temporal_worker_image_without_rust(self) -> None:
        path = "automation/deploy_seo_static_cloudflare.py"
        outcome = self.impact(path)
        self.assertEqual(outcome["scope"], "none")
        self.assertEqual(outcome["selected_suites"], [])
        self.assertEqual(outcome["selected_images"], ["temporal-worker"])
        self.assertNotIn("architecture-and-rust", outcome["selected_ci_jobs"])
        self.assertIn("cloudflare-static-build", outcome["selected_ci_jobs"])
        self.assertIn("product-truth", outcome["selected_ci_jobs"])
        self.assertIn("verify", outcome["selected_ci_jobs"])
        self.assertIn(path, outcome["image_reasons"]["temporal-worker"][0])

    def test_unreleased_service_edit_does_not_claim_an_artifact(self) -> None:
        outcome = self.impact("app/rust/services/analytics_svc/src/main.rs")
        self.assertEqual(outcome["selected_images"], [])
        self.assertEqual(outcome["image_status"]["temporal-worker"], "not_applicable")

    def test_outbox_service_change_runs_real_suite_without_phantom_image(self) -> None:
        outcome = self.impact("app/rust/services/outbox_worker/src/worker.rs")
        self.assertEqual(outcome["selected_suites"], ["outbox_a14"])
        self.assertEqual(outcome["selected_images"], [])

    def test_unreleased_dockerfiles_remain_fail_closed_executable_inputs(self) -> None:
        # Dropping imaginary release-image outputs must never quietly classify
        # a real delivery Dockerfile as documentation or a safe no-op.
        for path in (
            "app/rust/services/outbox_worker/Dockerfile",
            "app/rust/services/analytics_svc/Dockerfile",
            "infra/analytics_lab/Dockerfile",
        ):
            with self.subTest(path=path):
                outcome = self.impact(path)
                self.assertEqual(outcome["selected_images"], [])
                self.assertEqual(set(outcome["selected_ci_jobs"]), set(FULL_CI_PR_OWNERS))

    def test_cloudflare_static_is_worker_image_input_without_cargo(self) -> None:
        asset = "infra/cloudflare/seo-static/package.json"
        outcome = self.impact(asset)
        self.assertEqual(outcome["scope"], "none")
        self.assertEqual(outcome["selected_images"], ["temporal-worker"])
        self.assertNotIn("architecture-and-rust", outcome["selected_ci_jobs"])
        self.assertIn("cloudflare-static-build", outcome["selected_ci_jobs"])
        self.assertTrue(worker_release_decision(outcome, [asset], manual=False)["worker_required"])
        self.assertFalse(main_cache_prime_required([asset]))

    def test_planner_or_ci_driver_change_selects_every_registered_suite_and_real_image(self) -> None:
        outcome = self.impact("automation/ci_impact.py")
        self.assertEqual(outcome["scope"], "full")
        self.assertEqual(
            set(outcome["selected_suites"]),
            {name for name, owner in SUITE_OWNERS.items() if owner["on_unknown_global_input"]},
        )
        self.assertEqual(outcome["selected_images"], ["temporal-worker"])
        self.assertEqual(set(outcome["selected_ci_jobs"]), NONTRUTH_FULL_CI_OWNERS)
        self.assertTrue(outcome["full_scope_reasons"])

    def test_unknown_or_missing_suite_in_report_is_rejected(self) -> None:
        outcome = self.impact("app/rust/services/gsc_sync/src/main.rs")
        outcome.pop("selected_suites")
        with self.assertRaises(ValueError):
            suite_commands_for_report(outcome)
        outcome["selected_suites"] = ["invented"]
        with self.assertRaises(ValueError):
            suite_commands_for_report(outcome)

    def test_multiple_changes_include_all_consumers(self) -> None:
        self.assertEqual(
            set(self.impact("app/rust/services/gsc_sync/src/main.rs", "app/rust/crates/graph_neo4j/src/lib.rs")["affected_crates"]),
            {"gsc_sync", "graph_neo4j", "runtime_composition", "analytics_svc",
             "temporal_worker", "outbox_worker", "integration_harness"},
        )

    def test_optional_dev_and_build_path_dependencies_in_graph(self) -> None:
        packages = [
            {"id": "a", "name": "contracts", "manifest_path": "/synthetic/repo/app/rust/crates/contracts/Cargo.toml", "dependencies": []},
            {"id": "b", "name": "gsc_sync", "manifest_path": "/synthetic/repo/app/rust/services/gsc_sync/Cargo.toml", "dependencies": [
                {"name": "contracts", "kind": "dev", "optional": True, "path": "/synthetic/repo/app/rust/crates/contracts"}
            ]},
        ]
        owners, reverse = workspace_graph({"workspace_members": ["a", "b"], "packages": packages}, root=self.root)
        self.assertEqual(owners["app/rust/services/gsc_sync"], "gsc_sync")
        self.assertEqual(reverse["contracts"], {"gsc_sync"})

    def test_git_rename_includes_old_and_new_paths(self) -> None:
        with patch("subprocess.check_output", return_value=b"R100\0app/rust/crates/graph_neo4j/src/old.rs\0app/rust/crates/graph_neo4j/src/new.rs\0"):
            self.assertEqual(
                changed_paths("BASE", "HEAD", root=self.root),
                ["app/rust/crates/graph_neo4j/src/new.rs", "app/rust/crates/graph_neo4j/src/old.rs"],
            )

    def test_rename_aware_main_worker_selection_matches_exact_source_impact(self) -> None:
        old = "app/rust/services/temporal/src/old.rs"
        new = "app/rust/services/temporal/src/new.rs"
        with patch("subprocess.check_output", return_value=f"R100\0{old}\0{new}\0".encode()):
            changed = changed_paths("HEAD^1", "MERGE_SHA", root=self.root)
        self.assertEqual(changed, [new, old])
        report = self.impact(*changed)
        decision = worker_release_decision(report, changed, manual=False)
        self.assertTrue(decision["worker_required"])
        with self.assertRaisesRegex(ValueError, "invalid exact-source impact"):
            worker_release_decision(report, [new], manual=False)

    def test_git_deletion_is_retained(self) -> None:
        with patch("subprocess.check_output", return_value=b"D\0app/rust/services/gsc_sync/src/main.rs\0"):
            self.assertEqual(changed_paths("BASE", "HEAD", root=self.root), ["app/rust/services/gsc_sync/src/main.rs"])

    def test_invalid_git_data_fails_closed(self) -> None:
        with patch("subprocess.check_output", return_value=b"R100\0old.rs\0"):
            with self.assertRaises(ValueError):
                changed_paths("BASE", "HEAD", root=self.root)


if __name__ == "__main__":
    unittest.main()
