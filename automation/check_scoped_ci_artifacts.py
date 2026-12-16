#!/usr/bin/env python3
"""Offline fail-closed fixtures for scoped SHA-verified compiler producers."""

from __future__ import annotations

import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from ci_impact import CI_PR_OWNERS, SCHEMA_VERSION, SUITE_OWNERS
from rust_ci_artifacts import KINDS
from scoped_ci_artifacts import (
    HARNESS_KIND_BY_PACKAGE, RUNTIME_KIND_BY_BINARY,
    RUNTIME_KIND_ORDER, main, planned_artifacts_for_report, produce,
    pure_packages_for_kinds, role_manifest, scoped_harness_compile_command,
    install_selected, verify_role_bundle, assert_safe_combined_features,
    provider_free_combined_command, RUNTIME_COMMANDS,
    combined_effect_command, combined_historical_command, EFFECT_KIND_PACKAGES,
    build_native_policy_client, FULL_ONLY_KINDS, FULL_RELEASE_COMMANDS,
)


SOURCE_SHA = "a" * 40


def report_for(*suites: str, scope: str = "scoped") -> dict:
    selected = sorted(suites)
    jobs = [
        "architecture-and-rust", "rust-scoped-native-e2e",
        "rust-scoped-runtime-compiler", "rust-scoped-harness-compiler",
        "rust-security", "verify",
    ]
    if scope == "scoped":
        jobs.append("rust-scoped-cargo-tests")
    return {
        "schema_version": SCHEMA_VERSION,
        "source_sha": SOURCE_SHA,
        "head_sha": SOURCE_SHA,
        "scope": scope,
        "analysis": scope,
        "selected_suites": selected,
        "selected_ci_jobs": jobs,
        "ci_job_status": {
            owner: "required" if owner in jobs else "not_applicable"
            for owner in CI_PR_OWNERS
        },
        "mandatory_full_ci_gate": True,
        "suite_reasons": {name: ["synthetic-change"] for name in selected},
        "suite_fixture_ids": {},
    }


class ScopedArtifactPlanTests(unittest.TestCase):
    def test_every_immutable_suite_has_real_harness_and_all_runtime_binaries(self) -> None:
        self.assertEqual(len(HARNESS_KIND_BY_PACKAGE), 8)
        self.assertEqual(set(RUNTIME_KIND_BY_BINARY), {
            name for kind in RUNTIME_KIND_ORDER for name in KINDS[kind]
        })
        for suite in SUITE_OWNERS:
            with self.subTest(suite=suite):
                plan = planned_artifacts_for_report(report_for(suite))
                self.assertEqual(plan["suites"], [suite])
                self.assertEqual(len(plan["harness"]), 2 if suite == "pg_effect_v3" else 1)
                binaries = SUITE_OWNERS[suite].get("runtime_binaries", {}).values()
                for binary in binaries:
                    self.assertIn(RUNTIME_KIND_BY_BINARY[binary], plan["runtime"])

    def test_browser_adapter_artifact_is_pg_test_only_in_both_ci_modes(self) -> None:
        self.assertEqual(KINDS["browser_adapter_test"], ("infrastructure_test",))
        self.assertNotIn("browser_adapter_test", RUNTIME_KIND_ORDER)
        self.assertNotIn("browser_adapter_test", HARNESS_KIND_BY_PACKAGE.values())
        plan = planned_artifacts_for_report(report_for("pg_effect_v3"))
        self.assertEqual(plan["harness"], ["pg_harness", "browser_adapter_test"])
        self.assertNotIn("browser_adapter_test", plan["runtime"])
        self.assertNotIn("browser_adapter_test",
                         planned_artifacts_for_report(report_for("seo_steps_native_v2"))["harness"])
        self.assertEqual(scoped_harness_compile_command("infrastructure"),
                         ["cargo", "test", "--locked", "-p", "infrastructure", "--lib", "--no-run"])

    def test_pg_effect_scoped_artifact_includes_publishing_owner(self) -> None:
        plan = planned_artifacts_for_report(report_for("pg_effect_v3"))
        self.assertIn("legacy", plan["runtime"])
        self.assertIn("google_owner", plan["runtime"])
        self.assertEqual(KINDS["google_owner"], ("gsc_sync",))
        self.assertIn("pg_harness", plan["harness"])
        self.assertIn("temporal_worker", KINDS["legacy"])
        self.assertEqual(
            SUITE_OWNERS["pg_effect_v3"]["runtime_binaries"]["INTEGRATION_PUBLISHING_OWNER_BIN"],
            "temporal_worker",
        )

    def test_graph_owner_has_independent_exact_source_artifact(self) -> None:
        plan = planned_artifacts_for_report(report_for("pg_effect_v3"))
        self.assertIn("graph_owner", plan["runtime"])
        self.assertEqual(KINDS["graph_owner"], ("temporal_graph_owner",))
        self.assertEqual(RUNTIME_KIND_BY_BINARY["temporal_graph_owner"], "graph_owner")
        self.assertEqual(EFFECT_KIND_PACKAGES["graph_owner"], "temporal_graph_owner")
        self.assertEqual(
            SUITE_OWNERS["pg_effect_v3"]["runtime_binaries"]["INTEGRATION_GRAPH_OWNER_BIN"],
            "temporal_graph_owner",
        )
        self.assertEqual(RUNTIME_COMMANDS["graph_owner"], (
            "cargo", "build", "--locked", "--release", "-p", "temporal_graph_owner",
            "--bin", "temporal_graph_owner",
        ))
        self.assertNotIn("graph_owner", planned_artifacts_for_report(
            report_for("semantic_pure_native_v2")
        )["runtime"])

    def test_six_owner_canary_builds_one_harness_and_dedupes_pure_owners(self) -> None:
        plan = planned_artifacts_for_report(report_for(
            "acquisition_native_v2", "one_step_grant_native_v1", "semantic_pure_native_v2",
            "seo_steps_native_v2", "truth_native_v2", "mixed_pure_composition_native_v1",
        ))
        self.assertEqual(plan["harness"], ["qdrant_temporal_harness"])
        self.assertEqual(plan["runtime"], [
            "v3", "acquisition_pure", "acquisition_source_issuer", "seo_steps_pure", "truth_pure",
            "semantic_pure", "one_step_request_issuer",
        ])
        self.assertEqual(pure_packages_for_kinds(plan["runtime"]), [
            "temporal_acquisition_pure", "acquisition_source_issuer",
            "temporal_seo_steps_pure", "temporal_truth_pure",
            "temporal_semantic_pure", "one_step_request_issuer",
        ])

    def test_acquisition_source_issuer_is_selected_independently_of_pure_owner(self) -> None:
        semantic = planned_artifacts_for_report(report_for("semantic_pure_native_v2"))
        self.assertIn("acquisition_pure", semantic["runtime"])
        self.assertNotIn("acquisition_source_issuer", semantic["runtime"])
        self.assertNotIn("acquisition_source_issuer",
                         pure_packages_for_kinds(semantic["runtime"]))
        acquisition = planned_artifacts_for_report(report_for("acquisition_native_v2"))
        self.assertIn("acquisition_pure", acquisition["runtime"])
        self.assertIn("acquisition_source_issuer", acquisition["runtime"])
        self.assertEqual(RUNTIME_KIND_BY_BINARY["acquisition_source_issuer"],
                         "acquisition_source_issuer")
        self.assertEqual(KINDS["acquisition_pure"], ("temporal_acquisition_pure",))
        self.assertEqual(KINDS["acquisition_source_issuer"], ("acquisition_source_issuer",))
        self.assertIn("acquisition_source_issuer",
                      pure_packages_for_kinds(acquisition["runtime"]))

    def test_historical_temporal_alias_stays_distinct_from_generic_parent(self) -> None:
        plan = planned_artifacts_for_report(report_for(
            "temporal_qdrant_v8", "temporal_mixed_v6_contract",
        ))
        self.assertEqual(plan["runtime"], [
            "v3", "qdrant_effects", "legacy_qdrant_parent",
        ])
        self.assertIn("temporal_orchestrator", KINDS["v3"])
        self.assertIn("temporal_orchestrator_legacy_qdrant_v1", KINDS["legacy_qdrant_parent"])

    def test_fixture_only_none_scope_preserves_truth_native_e2e(self) -> None:
        plan = planned_artifacts_for_report(report_for("truth_certification", scope="none"))
        self.assertEqual(plan["runtime"], ["legacy"])
        self.assertEqual(plan["harness"], ["harness"])

    def test_database_only_scoped_suite_has_real_harness_and_no_runtime(self) -> None:
        plan = planned_artifacts_for_report(report_for("cms_review_revision"))
        self.assertEqual(plan["runtime"], [])
        self.assertEqual(plan["harness"], ["pg_app_harness"])

    def test_harness_command_matches_locked_real_lib_compilation(self) -> None:
        self.assertEqual(
            scoped_harness_compile_command("integration_qdrant_temporal_e2e"),
            ["cargo", "test", "-p", "integration_qdrant_temporal_e2e", "--features", "e2e",
             "--lib", "--locked", "--no-run"],
        )
        with self.assertRaises(ValueError):
            scoped_harness_compile_command("untrusted_harness")

    def test_missing_suite_or_stale_plan_fails_before_compiling(self) -> None:
        report = report_for("acquisition_native_v2")
        cases = [
            {**report, "selected_suites": []},
            {**report, "selected_suites": ["acquisition_native_v2", "missing_owner"]},
            {**report, "selected_ci_jobs": [job for job in report["selected_ci_jobs"]
                                               if job != "rust-scoped-native-e2e"]},
            {**report, "head_sha": "b" * 40},
            {**report, "scope": "full", "analysis": "full"},
        ]
        for invalid in cases:
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                planned_artifacts_for_report(invalid)

    def test_new_unmapped_runtime_or_test_package_fails_closed(self) -> None:
        with patch.dict(SUITE_OWNERS["cms_review_revision"], {
            "runtime_binaries": {"RUNTIME_BIN": "future_binary"},
        }):
            with self.assertRaisesRegex(ValueError, "no exact-source Rust runtime"):
                planned_artifacts_for_report(report_for("cms_review_revision"))
        original = SUITE_OWNERS["cms_review_revision"]["command"]
        with patch.dict(SUITE_OWNERS["cms_review_revision"], {
            "command": (*original[:3], "unknown_e2e_package", *original[4:]),
        }):
            with self.assertRaisesRegex(ValueError, "no verified E2E harness"):
                planned_artifacts_for_report(report_for("cms_review_revision"))

    def test_catalog_cli_is_full_preflight_only_and_unknown_kinds_fail_closed(self) -> None:
        self.assertEqual(FULL_ONLY_KINDS, {"catalog_cli", "release_starter", "release_access_approver"})
        self.assertEqual(KINDS["catalog_cli"], ("cli_tools",))
        self.assertNotIn("cli_tools", RUNTIME_KIND_BY_BINARY)
        plan = planned_artifacts_for_report(report_for("pg_effect_v3"))
        self.assertFalse(FULL_ONLY_KINDS & set(plan["runtime"] + plan["harness"]))
        self.assertNotIn("temporal_starter", RUNTIME_KIND_BY_BINARY)
        self.assertNotIn("one_step_access_approver", RUNTIME_KIND_BY_BINARY)
        with patch.dict(SUITE_OWNERS["cms_review_revision"], {
            "runtime_binaries": {"RUNTIME_BIN": "cli_tools"},
        }):
            with self.assertRaisesRegex(ValueError, "no exact-source Rust runtime"):
                planned_artifacts_for_report(report_for("cms_review_revision"))
        with patch.dict(KINDS, {"future_kind": ("future_binary",)}):
            with self.assertRaisesRegex(ValueError, "explicit build recipe"):
                planned_artifacts_for_report(report_for("pg_effect_v3"))

    def test_feature_alias_cannot_be_turned_into_default_temporal_binary(self) -> None:
        with patch.dict(SUITE_OWNERS["temporal_qdrant_v8"], {
            "stage_binaries": {"temporal_orchestrator": "temporal_orchestrator"},
        }):
            with self.assertRaisesRegex(ValueError, "feature-distinct"):
                planned_artifacts_for_report(report_for("temporal_qdrant_v8"))

    def test_source_owned_manifest_rejects_wrong_role(self) -> None:
        with self.assertRaises(ValueError):
            role_manifest("arbitrary", report_for("cms_review_revision"))

    def test_combined_command_is_provider_free_and_includes_each_selected_pure_binary(self) -> None:
        packages = [
            "temporal_acquisition_pure", "acquisition_source_issuer",
            "temporal_seo_steps_pure", "temporal_truth_pure",
            "temporal_semantic_pure", "one_step_request_issuer",
        ]
        command = provider_free_combined_command(packages)
        self.assertEqual(command[:5], ["cargo", "build", "--locked", "--release", "--no-default-features"])
        self.assertEqual(command[-1], "--bins")
        self.assertNotIn("--features", command)
        self.assertEqual([command[i + 1] for i, token in enumerate(command) if token == "-p"], [
            "temporal_orchestrator", "temporal_pg_effects", *packages,
        ])

    def test_provider_batch_is_exact_and_cannot_enable_legacy_parent_features(self) -> None:
        kinds = list(EFFECT_KIND_PACKAGES)
        command = combined_effect_command(kinds)
        packages = list(EFFECT_KIND_PACKAGES.values())
        self.assertEqual([command[i+1] for i, x in enumerate(command) if x == "-p"], packages)
        self.assertEqual([command[i+1] for i, x in enumerate(command) if x == "--bin"], packages)
        self.assertNotIn("--features", command)
        with self.assertRaisesRegex(ValueError, "distinct reviewed"):
            combined_effect_command(["qdrant_effects", "legacy_qdrant_parent"])
        with self.assertRaisesRegex(ValueError, "distinct reviewed"):
            combined_effect_command(["qdrant_effects", "qdrant_effects"])
        with patch("scoped_ci_artifacts.tomllib.loads", return_value={
            "package": {"name": "temporal_qdrant_effects"}, "features": {"default": ["new"]},
        }):
            with self.assertRaisesRegex(ValueError, "unreviewed Cargo features"):
                combined_effect_command(["qdrant_effects", "dataforseo_effects"])

    def test_featureful_package_or_default_temporal_cannot_enter_combined_graph(self) -> None:
        with self.assertRaisesRegex(ValueError, "unreviewed package"):
            provider_free_combined_command(["temporal_dataforseo"])
        with self.assertRaisesRegex(ValueError, "distinct"):
            provider_free_combined_command(["temporal_truth_pure", "temporal_truth_pure"])
        generic = {
            "package": {"name": "temporal_orchestrator"},
            "features": {"default": [], "legacy-qdrant-v1": [], "legacy-workflows": []},
        }
        with patch("scoped_ci_artifacts.tomllib.loads", side_effect=[
            {**generic, "features": {**generic["features"], "default": ["legacy-workflows"]}},
        ]):
            with self.assertRaisesRegex(ValueError, "generic Temporal"):
                assert_safe_combined_features(["temporal_truth_pure"])
        with patch("scoped_ci_artifacts.tomllib.loads", side_effect=[
            generic,
            {"package": {"name": "temporal_pg_effects"}},
            {"package": {"name": "temporal_truth_pure"}, "features": {"default": ["legacy-workflows"]}},
        ]):
            with self.assertRaisesRegex(ValueError, "unreviewed Cargo features"):
                assert_safe_combined_features(["temporal_truth_pure"])


class ScopedArtifactProducerTests(unittest.TestCase):
    def test_full_release_compiler_and_dependency_prime_share_exact_recipes(self) -> None:
        self.assertEqual(FULL_RELEASE_COMMANDS["v3"], RUNTIME_COMMANDS["v3"])
        self.assertEqual(FULL_RELEASE_COMMANDS["qdrant-effects"], RUNTIME_COMMANDS["qdrant_effects"])
        for owner, command in FULL_RELEASE_COMMANDS.items():
            with self.subTest(owner=owner):
                self.assertEqual(command[:4], ("cargo", "build", "--locked", "--release"))
                self.assertEqual("--features" in command, owner in {"legacy", "native-policy"})
        self.assertIn("temporal_starter", FULL_RELEASE_COMMANDS["legacy"])
        self.assertNotIn("acquisition_source_issuer", FULL_RELEASE_COMMANDS["pure"])
        self.assertIn("acquisition_source_issuer", FULL_RELEASE_COMMANDS["effect"])
        with (patch.dict("scoped_ci_artifacts.os.environ", {"GITHUB_SHA": SOURCE_SHA}),
              patch("scoped_ci_artifacts.assert_source_sha") as checked,
              patch("scoped_ci_artifacts.run_cargo") as compiled):
            self.assertEqual(main(["--full-release-build", "pure"]), 0)
        checked.assert_called_once_with(SOURCE_SHA)
        self.assertEqual(compiled.call_args.args[0], list(FULL_RELEASE_COMMANDS["pure"]))
        with self.assertRaisesRegex(ValueError, "only its canonical"):
            main(["--full-release-build", "pure", "--role", "runtime"])


    def test_policy_build_preserves_default_and_never_uses_stale_alias(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory)
            default = target / "temporal_orchestrator"
            policy = target / "temporal_orchestrator_native_policy"
            default.write_bytes(b"default")
            default.chmod(0o755)
            policy.write_bytes(b"stale")

            def compile_policy(command, **_):
                self.assertEqual(command[-2:], ["--features", "native-policy"])
                self.assertFalse(policy.exists())
                default.write_bytes(b"policy")

            with patch("scoped_ci_artifacts.run_cargo", side_effect=compile_policy):
                build_native_policy_client(target)
            self.assertEqual(default.read_bytes(), b"default")
            self.assertEqual(policy.read_bytes(), b"policy")
            self.assertTrue(policy.stat().st_mode & 0o100)

            def failed_compile(*_, **__):
                default.write_bytes(b"incomplete")
                raise RuntimeError("compile failed")

            with patch("scoped_ci_artifacts.run_cargo", side_effect=failed_compile):
                with self.assertRaisesRegex(RuntimeError, "compile failed"):
                    build_native_policy_client(target)
            self.assertEqual(default.read_bytes(), b"default")
            self.assertFalse(policy.exists())


    def test_pure_owners_are_compiled_together_and_v3_before_all_legacy(self) -> None:
        source = report_for("acquisition_native_v2", "semantic_pure_native_v2",
                            "temporal_qdrant_v8")
        command_log = []
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "scoped-runtime"
            with (patch("scoped_ci_artifacts.assert_source_sha"),
                  patch("scoped_ci_artifacts.run_cargo",
                        side_effect=lambda command, **_: command_log.append(command)),
                  patch("scoped_ci_artifacts.build_native_policy_client") as policy,
                  patch("scoped_ci_artifacts.package_ci_artifact") as pack):
                manifest = produce("runtime", source, output)
            policy.assert_called_once_with()
            self.assertEqual(json.loads((output / "plan.json").read_text()), manifest)
            self.assertEqual([call.args[0] for call in pack.call_args_list], [
                "v3", "acquisition_pure", "acquisition_source_issuer", "semantic_pure", "qdrant_effects",
                "legacy_qdrant_parent",
            ])
            self.assertEqual(len(command_log), 3)
            self.assertTrue(all("--release" in command for command in command_log))
            self.assertTrue(all(call.kwargs.get("build_profile") == "release"
                                for call in pack.call_args_list))
            self.assertIn("--no-default-features", command_log[0])
            self.assertEqual(command_log[0][-1], "--bins")
            self.assertNotIn("--features", command_log[0])
            self.assertIn("--features", command_log[-1])

    def test_full_scoped_runtime_selection_batches_providers_and_historical_owners(self) -> None:
        source = report_for("acquisition_native_v2", "dataforseo_native_v2",
                            "pg_effect_v3", "temporal_qdrant_v8")
        commands = []
        events = []
        with tempfile.TemporaryDirectory() as directory:
            with (patch("scoped_ci_artifacts.assert_source_sha"),
                  patch("scoped_ci_artifacts.run_cargo", side_effect=lambda command, **_: (
                      commands.append(command), events.append(("build", command))
                  )),
                  patch("scoped_ci_artifacts.build_native_policy_client",
                        side_effect=lambda: events.append(("build_policy", None))),
                  patch("scoped_ci_artifacts.package_ci_artifact", side_effect=lambda kind, *_, **__:
                        events.append(("pack", kind)))):
                manifest = produce("runtime", source, Path(directory) / "runtime")
        self.assertEqual(len(commands), 3)
        self.assertIn("--no-default-features", commands[0])
        self.assertEqual(commands[1], combined_effect_command(
            [kind for kind in manifest["kinds"] if kind in EFFECT_KIND_PACKAGES]
        ))
        self.assertEqual(commands[2], combined_historical_command())
        self.assertEqual(sorted(kind for event, kind in events if event == "pack"),
                         sorted(manifest["kinds"]))
        self.assertLess(events.index(("build_policy", None)), events.index(("pack", "v3")))
        self.assertLess(events.index(("pack", "v3")), events.index(("build", commands[2])))
        self.assertEqual(events[-2:], [("pack", "legacy"), ("pack", "legacy_qdrant_parent")])

    def test_single_mode_remains_canonical_when_only_v3_or_pure_selected(self) -> None:
        scenarios = [
            ({"INTEGRATION_EFFECT_DAG_WORKER_BIN": "temporal_orchestrator"}, "v3"),
            ({"INTEGRATION_SEO_STEPS_PURE_OWNER_BIN": "temporal_seo_steps_pure"}, "pure"),
        ]
        for binaries, mode in scenarios:
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as directory:
                commands = []
                with (patch.dict(SUITE_OWNERS["seo_steps_native_v2"], {
                          "runtime_binaries": binaries,
                      }),
                      patch("scoped_ci_artifacts.assert_source_sha"),
                      patch("scoped_ci_artifacts.run_cargo",
                            side_effect=lambda command, **_: commands.append(command)),
                      patch("scoped_ci_artifacts.build_native_policy_client") as policy,
                      patch("scoped_ci_artifacts.package_ci_artifact")):
                    produce("runtime", report_for("seo_steps_native_v2"), Path(directory) / "output")
                self.assertEqual(policy.call_count, int(mode == "v3"))
                self.assertEqual(len(commands), 1)
                if mode == "v3":
                    self.assertEqual(commands[0], list(RUNTIME_COMMANDS["v3"]))
                else:
                    self.assertNotIn("--no-default-features", commands[0])
                    self.assertEqual(commands[0][-1], "--bins")

    def test_no_runtime_kind_still_publishes_nonempty_verified_plan(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "scoped-runtime"
            with (patch("scoped_ci_artifacts.assert_source_sha"),
                  patch("scoped_ci_artifacts.run_cargo") as cargo,
                  patch("scoped_ci_artifacts.package_ci_artifact") as pack):
                manifest = produce("runtime", report_for("cms_review_revision"), output)
            self.assertEqual(manifest["kinds"], [])
            self.assertEqual([p.name for p in output.iterdir()], ["plan.json"])
            cargo.assert_not_called()
            pack.assert_not_called()

    def test_one_shared_harness_for_selected_temporal_owner_suites(self) -> None:
        source = report_for("acquisition_native_v2", "semantic_pure_native_v2")
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "scoped-harness"
            with (patch("scoped_ci_artifacts.assert_source_sha"),
                  patch("scoped_ci_artifacts.run_cargo", return_value={}) as cargo,
                  patch("run_scoped_cargo_feedback.precompiled_verify_executable",
                        return_value=Path("/fake/compiled-harness")),
                  patch("scoped_ci_artifacts.package_ci_artifact") as pack):
                produce("harness", source, output)
            cargo.assert_called_once()
            self.assertIn("--no-run", cargo.call_args.args[0])
            self.assertEqual(pack.call_args.args[0], "qdrant_temporal_harness")
            self.assertEqual(pack.call_args.kwargs["harness"], Path("/fake/compiled-harness"))

    def test_unselected_kinds_and_plan_tampering_fail_before_install(self) -> None:
        source = report_for("cms_review_revision")
        with tempfile.TemporaryDirectory() as directory:
            parent = Path(directory)
            runtime = parent / "runtime"
            harness = parent / "harness"
            runtime.mkdir()
            harness.mkdir()
            (runtime / "plan.json").write_text(json.dumps(role_manifest("runtime", source)))
            (harness / "plan.json").write_text(json.dumps(role_manifest("harness", source)))
            (harness / "pg_app_harness").mkdir()
            self.assertEqual(verify_role_bundle("runtime", source, runtime)["kinds"], [])
            with (patch("scoped_ci_artifacts.assert_source_sha"),
                  patch("scoped_ci_artifacts.install_ci_artifact") as install):
                install_selected(source, runtime, harness)
            install.assert_called_once()
            self.assertEqual(install.call_args.args[0], "pg_app_harness")
            self.assertEqual(install.call_args.kwargs["expected_profile"], "dev")
            (runtime / "unselected").mkdir()
            with self.assertRaisesRegex(ValueError, "unselected kinds"):
                verify_role_bundle("runtime", source, runtime)
            (runtime / "unselected").rmdir()
            (runtime / "plan.json").write_text(json.dumps({
                **role_manifest("runtime", source), "source_sha": "b" * 40,
            }))
            with self.assertRaisesRegex(ValueError, "differs"):
                verify_role_bundle("runtime", source, runtime)

    def test_refuse_existing_output_directory_or_invalid_cli_mode(self) -> None:
        source = report_for("cms_review_revision")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / "existing"
            output.mkdir()
            with patch("scoped_ci_artifacts.assert_source_sha"):
                with self.assertRaisesRegex(ValueError, "pre-existing"):
                    produce("runtime", source, output)
            report_path = root / "report.json"
            report_path.write_text(json.dumps(source))
            with self.assertRaises(ValueError):
                main(["--report", str(report_path), "--install", "--role", "runtime"])
            with self.assertRaises(ValueError):
                main(["--report", str(report_path), "--role", "runtime"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
