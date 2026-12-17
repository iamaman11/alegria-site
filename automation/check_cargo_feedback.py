#!/usr/bin/env python3
"""No-Cargo regression tests for streamed, fail-closed Rust build evidence."""

from __future__ import annotations

import io
import json
import os
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

from cargo_feedback import run_cargo, workspace_artifact
from ci_impact import (
    CI_PR_OWNERS, SCHEMA_VERSION, SUITE_OWNERS, WORKER_E2E_PREPARE, OUTBOX_E2E_PREPARE,
    suite_commands_by_ci_job, suite_commands_for_report,
)
from run_scoped_cargo_feedback import (
    E2E_COMPILE, PG_E2E_COMPILE, OUTBOX_E2E_COMPILE,
    NEW_E2E_ARTIFACT_OWNERS, NEW_E2E_COMPILES,
    cargo_commands_for_ci, exact_verify_e2e_filter,
    main as run_scoped_cargo_feedback, precompiled_verify_executable,
    run_exact_precompiled_e2e_shard, run_precompiled_e2e_suites,
    run_precompiled_e2e_suite, scoped_suite_expected_test_count, scoped_suite_for_ci,
    selected_preparations, suite_runtime_environment,
    stage_selected_runtime_binaries, gate_a_fixture_observations,
    public_web_acceptance_observations, GATE_A_POSITIVE_PURE, GATE_A_NEGATIVE_PURE,
)


ROOT = Path(__file__).resolve().parents[1]
WORKSPACE = ROOT / "app/rust"


def artifact(name: str, *, fresh: bool, workspace: bool = True) -> str:
    source = (WORKSPACE if workspace else Path("/external/registry")) / name / "src/lib.rs"
    return json.dumps({
        "reason": "compiler-artifact", "fresh": fresh,
        "target": {"name": name, "src_path": str(source)},
    }) + "\n"


class FakeProcess:
    def __init__(self, lines: list[str], exit_code: int = 0) -> None:
        self.stdout = iter(lines)
        self.exit_code = exit_code

    def wait(self) -> int:
        return self.exit_code


class CargoFeedbackTests(unittest.TestCase):
    def test_streamed_json_counts_only_actual_workspace_artifacts(self) -> None:
        lines = [
            artifact("http_client", fresh=False),
            artifact("gsc_sync", fresh=True),
            artifact("serde", fresh=False, workspace=False),
            json.dumps({"reason": "compiler-message", "message": {"rendered": "warning: useful\n"}}) + "\n",
            json.dumps({"reason": "build-finished", "success": True}) + "\n",
            "test scope::behavior ... ok\n",
        ]
        output = io.StringIO()
        command = ["cargo", "test", "--locked", "--package", "http_client"]
        with patch("cargo_feedback.subprocess.Popen", return_value=FakeProcess(lines)) as popen:
            result = run_cargo(command, cwd=WORKSPACE, output=output)
        self.assertEqual(popen.call_args.args[0][2], "--message-format=json-render-diagnostics")
        self.assertEqual(result["command"], command)
        self.assertEqual(result["exit_code"], 0)
        self.assertEqual(result["rebuilt_workspace_targets"], ["http_client"])
        self.assertEqual(result["fresh_workspace_targets"], ["gsc_sync"])
        self.assertEqual(result["artifact_evidence"], "observed")
        self.assertIsNotNone(result["compiler_seconds"])
        self.assertIn("warning: useful", output.getvalue())
        self.assertIn("test scope::behavior ... ok", output.getvalue())
        self.assertIn("CARGO_FEEDBACK_JSON=", output.getvalue())

    def test_no_artifacts_is_unknown_not_a_claim_of_zero_rebuilds(self) -> None:
        with patch("cargo_feedback.subprocess.Popen", return_value=FakeProcess(["running 0 tests\n"])):
            result = run_cargo(["cargo", "check", "--locked"], cwd=WORKSPACE, output=io.StringIO())
        self.assertEqual(result["artifact_evidence"], "unavailable")
        self.assertEqual(result["rebuilt_workspace_targets"], [])
        self.assertIsNone(result["compiler_seconds"])

    def test_cargo_feedback_counts_real_test_runner_summaries_even_with_color(self) -> None:
        test_lines = [
            "running 2 tests\n",
            "\x1b[32mtest result: ok. 2 passed; 0 failed; 0 ignored\x1b[0m\n",
        ]
        with patch("cargo_feedback.subprocess.Popen", return_value=FakeProcess(test_lines)):
            result = run_cargo(
                ["cargo", "test", "--locked", "-p", "integration_harness"],
                cwd=WORKSPACE, output=io.StringIO(),
            )
        self.assertEqual(result["test_passed_counts"], [2])

    def test_failure_is_logged_but_never_turns_into_success(self) -> None:
        output = io.StringIO()
        with patch("cargo_feedback.subprocess.Popen", return_value=FakeProcess([
            artifact("vector_qdrant", fresh=False),
            json.dumps({"reason": "build-finished", "success": False}) + "\n",
        ], exit_code=17)):
            with self.assertRaises(subprocess.CalledProcessError) as error:
                run_cargo(["cargo", "check", "--locked"], cwd=WORKSPACE, output=output)
        self.assertEqual(error.exception.returncode, 17)
        self.assertIn('"exit_code": 17', output.getvalue())

    def test_forbidden_command_cannot_be_modified_or_executed(self) -> None:
        with patch("cargo_feedback.subprocess.Popen") as popen:
            with self.assertRaises(ValueError):
                run_cargo(["cargo", "build", "--release"], cwd=WORKSPACE)
        popen.assert_not_called()

    def test_locked_debug_worker_build_and_explicit_runtime_env_are_measured(self) -> None:
        command = ["cargo", "build", "--locked", "-p", "temporal_worker", "--bin", "temporal_worker"]
        with patch("cargo_feedback.subprocess.Popen", return_value=FakeProcess([
            artifact("temporal_worker", fresh=False),
            json.dumps({"reason": "build-finished", "success": True}) + "\n",
        ])) as popen:
            got = run_cargo(command, cwd=WORKSPACE, output=io.StringIO(),
                            env={"INTEGRATION_TEMPORAL_WORKER_BIN": "/fake/prebuilt/temporal_worker"})
        self.assertEqual(got["command"], command)
        self.assertIn("temporal_worker", got["rebuilt_workspace_targets"])
        self.assertEqual(popen.call_args.kwargs["env"]["INTEGRATION_TEMPORAL_WORKER_BIN"],
                         "/fake/prebuilt/temporal_worker")

        with patch("cargo_feedback.subprocess.Popen") as forbidden:
            with self.assertRaises(ValueError):
                run_cargo(["cargo", "build", "-p", "temporal_worker"], cwd=WORKSPACE)
        forbidden.assert_not_called()

    def test_locked_release_worker_build_keeps_exact_command_and_diagnostics(self) -> None:
        command = ["cargo", "build", "--locked", "--release", "-p", "temporal_worker",
                   "--bin", "temporal_worker"]
        with patch("cargo_feedback.subprocess.Popen", return_value=FakeProcess([
            artifact("temporal_worker", fresh=False),
            json.dumps({"reason": "build-finished", "success": True}) + "\n",
        ])) as popen:
            got = run_cargo(command, cwd=WORKSPACE, output=io.StringIO())
        self.assertEqual(got["command"], command)
        self.assertIn("temporal_worker", got["rebuilt_workspace_targets"])
        self.assertEqual(popen.call_args.args[0],
                         [*command[:2], "--message-format=json-render-diagnostics", *command[2:]])

    def test_malformed_artifact_does_not_count_as_compiled(self) -> None:
        self.assertIsNone(workspace_artifact({"reason": "compiler-artifact", "target": {}}, WORKSPACE))
        self.assertIsNone(workspace_artifact({"reason": "compiler-artifact", "target": None}, WORKSPACE))

    def test_no_run_cargo_artifact_records_the_exact_library_test_binary(self) -> None:
        executable = str(WORKSPACE / "target/debug/deps/integration_harness-exact-hash")
        record = json.dumps({
            "reason": "compiler-artifact", "fresh": False,
            "target": {
                "name": "integration_harness", "kind": ["lib"],
                "src_path": str(WORKSPACE / "crates/integration_harness/src/lib.rs"),
            },
            "executable": executable,
        }) + "\n"
        with patch("cargo_feedback.subprocess.Popen", return_value=FakeProcess([
            record, json.dumps({"reason": "build-finished", "success": True}) + "\n",
        ])):
            result = run_cargo(E2E_COMPILE, cwd=WORKSPACE, output=io.StringIO())
        self.assertEqual(result["test_executables"], [
            {"target": "integration_harness", "path": executable},
        ])


EXE = ".exe" if os.name == "nt" else ""


class ScopedCargoFeedbackTests(unittest.TestCase):
    """Exercise the production planner/runner ordering without installing Cargo."""

    def test_scoped_legacy_qdrant_parent_stays_separate_from_generic_dag(self) -> None:
        with tempfile.TemporaryDirectory() as root:
            workspace = Path(root)
            debug = workspace / "target/debug"
            debug.mkdir(parents=True)
            generic = debug / ("temporal_orchestrator" + EXE)
            generic.write_bytes(b"legacy-enabled exact Cargo output")
            generic.chmod(0o755)
            with patch("run_scoped_cargo_feedback.WORKSPACE", workspace), \
                 patch.dict(os.environ, {}, clear=True):
                stage_selected_runtime_binaries("temporal_qdrant_v8")
                staged = debug / ("temporal_orchestrator_legacy_qdrant_v1" + EXE)
                self.assertEqual(staged.read_bytes(), generic.read_bytes())
                # An ordinary default-only build may overwrite Cargo's
                # canonical binary name, never the frozen legacy child file.
                generic.write_bytes(b"provider-free generic output")
                self.assertEqual(staged.read_bytes(), b"legacy-enabled exact Cargo output")
                stage_selected_runtime_binaries("temporal_mixed_v6_contract")
                self.assertEqual(staged.read_bytes(), b"legacy-enabled exact Cargo output")

    def report(self, suites: list[str]) -> dict:
        return {
            "source_sha": "exact-test-source-sha",
            "schema_version": SCHEMA_VERSION,
            "mandatory_full_ci_gate": True,
            "selected_suites": suites,
            "suite_fixture_ids": {},
            "analysis": "full",
            "direct_crates": [],
            "affected_crates": [],
            "selected_ci_jobs": ["architecture-and-rust", "verify"],
        }

    def run_plan(
        self, suites: list[str], *, delegated: bool = False,
        suite_job: str = "architecture-and-rust", scope: str = "full",
    ) -> tuple[list[tuple[list[str], dict]], str, dict]:
        report = self.report(suites)
        report["analysis"] = scope
        executions: list[tuple[list[str], dict]] = []

        def record(command: list[str], **kwargs: object) -> dict:
            executions.append((command, kwargs))
            return {"command": command, "exit_code": 0}

        def precompiled(_report: dict, assigned: list[tuple[str, list[str]]], *,
                        suite_job: str) -> list[dict]:
            executions.append((["precompiled-e2e-execution"], {
                "suite_job": suite_job, "selected": [name for name, _ in assigned],
            }))
            return [{"compiled_once": True, "selected": [name for name, _ in assigned]}]

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            report_path = root / "impact.json"
            report_path.write_text(json.dumps(report), encoding="utf-8")
            target = root / "app/rust/target"
            # A real build produces executable files at these exact paths.
            # Make the stubs executable so production verification stays live.
            for owner in SUITE_OWNERS.values():
                for binary in owner.get("runtime_binaries", {}).values():
                    path = target / "debug" / (binary + EXE)
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(b"test prebuilt binary")
                    path.chmod(0o755)

            with (
                patch("run_scoped_cargo_feedback.ROOT", root),
                patch("run_scoped_cargo_feedback.WORKSPACE", root / "app/rust"),
                patch("run_scoped_cargo_feedback.subprocess.check_output",
                      return_value="exact-test-source-sha\n"),
                patch("run_scoped_cargo_feedback.commands_for_report",
                      return_value=[["cargo", "test", "--workspace", "--locked"]]),
                patch("run_scoped_cargo_feedback.run_cargo", side_effect=record),
                patch("run_scoped_cargo_feedback.run_precompiled_e2e_suites", side_effect=precompiled),
                patch.object(sys, "argv", [
                    "runner", "--report", str(report_path),
                    *(["--delegate-workspace-unit-tests-to-verify"] if delegated else []),
                    *(["--suite-job", suite_job] if suite_job != "architecture-and-rust" else []),
                ]),
                patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}, clear=True),
                patch("sys.stdout", new_callable=io.StringIO) as output,
            ):
                self.assertEqual(run_scoped_cargo_feedback(), 0)
                lines = output.getvalue()
            measurements = json.loads(
                (root / (
                    "automation/reports/scoped_cargo_feedback.json"
                    if suite_job == "architecture-and-rust"
                    else "automation/reports/scoped_cargo_feedback_verify.json"
                )).read_text(encoding="utf-8")
            )
        return executions, lines, measurements

    def run_scoped_stage(
        self, selected_suites: list[str], *arguments: str,
        analysis: str = "scoped", scope: str = "scoped",
        observed_tests: list[int] | None = None,
    ) -> tuple[list[list[str]], list[str], str, dict]:
        report = self.report(selected_suites)
        report.update({"analysis": analysis, "scope": scope})
        commands: list[list[str]] = []
        staged: list[str] = []

        def record(command: list[str], **_kwargs: object) -> dict:
            commands.append(command)
            return {
                "command": command, "exit_code": 0,
                "test_passed_counts": (
                    [1] if observed_tests is None else observed_tests
                ) if "--lib" in command else [],
            }

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            report_path = root / "impact.json"
            report_path.write_text(json.dumps(report), encoding="utf-8")
            with (
                patch("run_scoped_cargo_feedback.ROOT", root),
                patch("run_scoped_cargo_feedback.WORKSPACE", root / "app/rust"),
                patch("run_scoped_cargo_feedback.subprocess.check_output",
                      return_value="exact-test-source-sha\n"),
                patch("run_scoped_cargo_feedback.commands_for_report",
                      return_value=[
                          ["cargo", "check", "--locked", "--package", "cms_domain"],
                          ["cargo", "test", "--locked", "--package", "cms_domain"],
                      ]),
                patch("run_scoped_cargo_feedback.run_cargo", side_effect=record),
                patch("run_scoped_cargo_feedback.stage_selected_runtime_binaries",
                      side_effect=staged.append),
                patch("run_scoped_cargo_feedback.suite_runtime_environment", return_value={}),
                patch.object(sys, "argv", ["runner", "--report", str(report_path), *arguments]),
                patch("sys.stdout", new_callable=io.StringIO) as output,
            ):
                self.assertEqual(run_scoped_cargo_feedback(), 0)
                text = output.getvalue()
            selected_name = arguments[-1] if "--scoped-suite" in arguments else None
            output_name = (
                f"scoped_cargo_feedback_suite_{selected_name}.json"
                if selected_name else (
                    "scoped_cargo_feedback_tests.json"
                    if "--scoped-test-only" in arguments else "scoped_cargo_feedback.json"
                )
            )
            evidence = json.loads(
                (root / "automation/reports" / output_name).read_text(encoding="utf-8")
            )
            return commands, staged, text, evidence

    def test_scoped_cargo_only_keeps_all_direct_crate_tests_and_delegates_only_e2e(self) -> None:
        commands, staged, output, evidence = self.run_scoped_stage(
            ["pure_dag_v3", "seo_steps_native_v2"], "--scoped-cargo-only",
        )
        self.assertEqual(commands, [
            ["cargo", "check", "--locked", "--package", "cms_domain"],
            ["cargo", "test", "--locked", "--package", "cms_domain"],
        ])
        self.assertEqual(staged, [])
        self.assertNotIn("CI_SUITE_PREPARE=", output)
        self.assertNotIn("CI_SUITE=", output)
        self.assertEqual(evidence["execution_mode"], "scoped_cargo_only")
        self.assertEqual(evidence["executed_suites"], [])
        self.assertEqual(evidence["selected_suites"], ["pure_dag_v3", "seo_steps_native_v2"])

    def test_scoped_checks_and_tests_run_in_separate_selected_parallel_jobs(self) -> None:
        suite = ["pure_dag_v3"]
        checks, _, _, check_evidence = self.run_scoped_stage(suite, "--scoped-check-only")
        tests, _, _, test_evidence = self.run_scoped_stage(suite, "--scoped-test-only")
        self.assertEqual(checks, [["cargo", "check", "--locked", "--package", "cms_domain"]])
        self.assertEqual(tests, [["cargo", "test", "--locked", "--package", "cms_domain"]])
        self.assertEqual(check_evidence["execution_mode"], "scoped_check_only")
        self.assertEqual(check_evidence["suite_job"], "architecture-and-rust")
        self.assertEqual(test_evidence["execution_mode"], "scoped_test_only")
        self.assertEqual(test_evidence["suite_job"], "rust-scoped-cargo-tests")
        self.assertEqual(check_evidence["selected_suites"], test_evidence["selected_suites"])
        self.assertEqual(check_evidence["executed_suites"], [])
        self.assertEqual(test_evidence["executed_suites"], [])

    def test_scoped_matrix_suite_executes_one_exact_owner_preparation_and_test(self) -> None:
        name = "pure_dag_v3"
        commands, staged, output, evidence = self.run_scoped_stage(
            [name, "seo_steps_native_v2"], "--scoped-suite", name,
        )
        self.assertEqual(commands, [
            list(SUITE_OWNERS[name]["prepare"]), list(SUITE_OWNERS[name]["command"]),
        ])
        self.assertEqual(staged, [name])
        self.assertIn(f"CI_SUITE_PREPARE={name}", output)
        self.assertIn(f"CI_SUITE={name}", output)
        self.assertEqual(evidence["execution_mode"], "scoped_one_native_suite")
        self.assertEqual(evidence["executed_suites"], [name])
        self.assertEqual(len(evidence["measurements"]), 2)
        self.assertEqual(evidence["suite_job"], "rust-scoped-native-e2e")
        self.assertEqual(scoped_suite_expected_test_count(name, list(SUITE_OWNERS[name]["command"])), 1)

    def test_scoped_native_suite_rejects_zero_or_wrong_test_count(self) -> None:
        for observed in ([], [0], [2], [1, 1]):
            with self.subTest(observed=observed):
                with self.assertRaisesRegex(RuntimeError, "test count differs"):
                    self.run_scoped_stage(
                        ["pure_dag_v3"], "--scoped-suite", "pure_dag_v3",
                        observed_tests=observed,
                    )

    def run_precompiled_scoped_stage(
        self, *, selected: list[str] | None = None, name: str = "pure_dag_v3",
        executable_kind: str = "file", scope: str = "scoped",
        extra_args: list[str] | None = None,
    ) -> tuple[dict, list[tuple[str, str, int]], str]:
        """No-Cargo simulation of the separately verified artifact consumer."""
        report = self.report(selected if selected is not None else [name])
        report.update({"analysis": scope, "scope": scope})
        report["head_sha"] = report["source_sha"]
        report["suite_reasons"] = {suite: ["synthetic source selection"]
                                   for suite in report["selected_suites"]}
        report["selected_ci_jobs"] = ["architecture-and-rust", "rust-scoped-native-e2e"]
        if scope == "scoped":
            report["selected_ci_jobs"].append("rust-scoped-cargo-tests")
        report["ci_job_status"] = {
            owner: "required" if owner in report["selected_ci_jobs"] else "not_applicable"
            for owner in CI_PR_OWNERS
        }
        executions: list[tuple[str, str, int]] = []

        def execute(
            suite: str, command: list[str], executable: Path,
            environment: dict[str, str], _lock: threading.Lock,
            *, expected_tests: int,
        ) -> dict:
            self.assertEqual(command, list(SUITE_OWNERS[suite]["command"]))
            self.assertEqual(environment, {})
            self.assertEqual(executable.name, "integration_temporal_e2e-ci-exact")
            executions.append((suite, executable.name, expected_tests))
            return {"suite": suite, "matched_tests": expected_tests, "exit_code": 0}

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            report_path = root / "impact.json"
            report_path.write_text(json.dumps(report), encoding="utf-8")
            executable = root / "app/rust/target/debug/deps/integration_temporal_e2e-ci-exact"
            if executable_kind in ("file", "symlink"):
                executable.parent.mkdir(parents=True)
                if executable_kind == "symlink":
                    target = root / "untrusted-executable"
                    target.write_bytes(b"fake E2E executable")
                    target.chmod(0o755)
                    executable.symlink_to(target)
                else:
                    executable.write_bytes(b"fake E2E executable")
                    executable.chmod(0o755)
            with (
                patch("run_scoped_cargo_feedback.ROOT", root),
                patch("run_scoped_cargo_feedback.WORKSPACE", root / "app/rust"),
                patch("run_scoped_cargo_feedback.subprocess.check_output",
                      return_value="exact-test-source-sha\n"),
                patch("run_scoped_cargo_feedback.suite_runtime_environment", return_value={}),
                patch("run_scoped_cargo_feedback.run_precompiled_e2e_suite",
                      side_effect=execute),
                patch("run_scoped_cargo_feedback.run_cargo",
                      side_effect=AssertionError("precompiled consumer must not execute Cargo")),
                patch.object(sys, "argv", [
                    "runner", "--report", str(report_path),
                    "--scoped-precompiled-suite", name, *(extra_args or []),
                ]),
                patch("sys.stdout", new_callable=io.StringIO) as output,
            ):
                self.assertEqual(run_scoped_cargo_feedback(), 0)
                feedback = output.getvalue()
            evidence = json.loads((root / "automation/reports" /
                                   f"scoped_cargo_feedback_suite_{name}.json").read_text(encoding="utf-8"))
            return evidence, executions, feedback

    def test_scoped_precompiled_suite_executes_exact_verified_test_without_cargo(self) -> None:
        evidence, executions, feedback = self.run_precompiled_scoped_stage(
            selected=["pure_dag_v3", "seo_steps_native_v2"],
        )
        self.assertEqual(executions, [
            ("pure_dag_v3", "integration_temporal_e2e-ci-exact", 1),
        ])
        self.assertEqual(evidence["execution_mode"], "scoped_one_precompiled_native_suite")
        self.assertEqual(evidence["executed_suites"], ["pure_dag_v3"])
        self.assertEqual(evidence["selected_suites"], ["pure_dag_v3", "seo_steps_native_v2"])
        self.assertEqual(evidence["measurements"][0]["matched_tests"], 1)
        self.assertIn("CI_SCOPED_E2E_PREBUILT=PASS suite=pure_dag_v3", feedback)
        self.assertNotIn("CI_SUITE_PREPARE=", feedback)

    def test_scoped_precompiled_suite_keeps_fixture_only_scope_none(self) -> None:
        evidence, executions, _ = self.run_precompiled_scoped_stage(scope="none")
        self.assertEqual(evidence["impact"], "none")
        self.assertEqual(len(executions), 1)

    def test_scoped_precompiled_suite_refuses_missing_or_symlinked_harness(self) -> None:
        for artifact_kind in ("missing", "symlink"):
            with self.subTest(artifact_kind=artifact_kind):
                with self.assertRaisesRegex(ValueError, "verified installed"):
                    self.run_precompiled_scoped_stage(executable_kind=artifact_kind)

    def test_scoped_precompiled_suite_refuses_unselected_or_conflicting_modes(self) -> None:
        with self.assertRaisesRegex(ValueError, "not selected"):
            self.run_precompiled_scoped_stage(selected=["seo_steps_native_v2"])
        with self.assertRaisesRegex(ValueError, "must be exclusive"):
            self.run_precompiled_scoped_stage(extra_args=["--scoped-suite", "pure_dag_v3"])

    def test_scoped_matrix_selection_refuses_unselected_or_malformed_source(self) -> None:
        report = self.report(["pure_dag_v3"])
        report.update({"scope": "scoped", "analysis": "scoped"})
        self.assertEqual(scoped_suite_for_ci(report, "pure_dag_v3")[0], "pure_dag_v3")
        with self.assertRaisesRegex(ValueError, "not selected"):
            scoped_suite_for_ci(report, "seo_steps_native_v2")
        with self.assertRaisesRegex(ValueError, "unknown"):
            scoped_suite_for_ci(report, "not_applicable")
        with self.assertRaisesRegex(ValueError, "exact-source non-full"):
            scoped_suite_for_ci({**report, "scope": "full"}, "pure_dag_v3")
        with self.assertRaisesRegex(ValueError, "CI owner is absent"):
            scoped_suite_for_ci({**report, "selected_ci_jobs": []}, "pure_dag_v3")

    def test_selected_truth_fixture_suite_remains_required_when_cargo_scope_is_none(self) -> None:
        commands, staged, _, evidence = self.run_scoped_stage(
            ["pure_dag_v3"], "--scoped-suite", "pure_dag_v3",
            analysis="none", scope="none",
        )
        self.assertEqual(commands, [
            list(SUITE_OWNERS["pure_dag_v3"]["prepare"]),
            list(SUITE_OWNERS["pure_dag_v3"]["command"]),
        ])
        self.assertEqual(staged, ["pure_dag_v3"])
        self.assertEqual(evidence["impact"], "none")
        with self.assertRaisesRegex(ValueError, "exact-source scoped"):
            self.run_scoped_stage(["pure_dag_v3"], "--scoped-cargo-only", analysis="none", scope="none")

    def test_scoped_flags_refuse_full_or_mismatched_scope_before_any_cargo(self) -> None:
        with self.assertRaisesRegex(ValueError, "exact-source scoped"):
            self.run_scoped_stage(["pure_dag_v3"], "--scoped-cargo-only", analysis="full")
        with self.assertRaisesRegex(ValueError, "exact-source scoped"):
            self.run_scoped_stage(["pure_dag_v3"], "--scoped-suite", "pure_dag_v3", scope="full")

    def test_runtime_prebuild_runs_once_before_any_e2e_without_changing_tests(self) -> None:
        suites = ["cms_review_revision", "truth_certification", "knowledge_a13", "temporal_restart"]
        commands = suite_commands_by_ci_job(self.report(suites))["architecture-and-rust"]
        executions, output, measurements = self.run_plan(suites)
        expected = [
            ["cargo", "test", "--workspace", "--locked"],
            list(WORKER_E2E_PREPARE),
            ["precompiled-e2e-execution"],
        ]
        self.assertEqual([command for command, _ in executions], expected)
        self.assertEqual(len(measurements["measurements"]), len(expected))
        self.assertEqual(output.count("CI_SUITE_PREPARE=truth_certification COMMAND="), 1)
        self.assertIn("CI_SUITE_PREPARE_REUSED=temporal_restart", output)
        self.assertEqual(executions[-1][1], {
            "suite_job": "architecture-and-rust",
            "selected": [name for name, _ in commands],
        })
        self.assertTrue(all(kwargs.get("env") is None for _, kwargs in executions[:2]))

    def test_e2e_without_runtime_owner_does_not_build_workers(self) -> None:
        suites = ["cms_review_revision", "knowledge_a13", "publishing_a17"]
        executions, output, _ = self.run_plan(suites)
        self.assertEqual([command for command, _ in executions], [
            ["cargo", "test", "--workspace", "--locked"],
            *(command for _, command in suite_commands_by_ci_job(self.report(suites))["architecture-and-rust"]),
        ])
        self.assertNotIn("CI_SUITE_PREPARE=", output)
        self.assertNotIn("CI_SUITE_PREPARE_REUSED=", output)

    def test_pure_dag_v3_prepares_only_the_new_worker_in_exact_source_target(self) -> None:
        from ci_impact import PURE_V3_E2E_PREPARE

        suites = ["pure_dag_v3"]
        executions, output, _ = self.run_plan(suites, scope="scoped")
        self.assertEqual([command for command, _ in executions], [
            ["cargo", "test", "--workspace", "--locked"],
            list(PURE_V3_E2E_PREPARE),
            list(SUITE_OWNERS["pure_dag_v3"]["command"]),
        ])
        self.assertIn("CI_SUITE_PREPARE=pure_dag_v3 COMMAND=", output)
        self.assertIn("CI_SUITE_PREBUILT=pure_dag_v3", output)
        self.assertNotIn("INTEGRATION_TEMPORAL_WORKER_BIN", output)
        self.assertNotIn("INTEGRATION_OUTBOX_WORKER_BIN", output)

    def test_pg_v4_parent_child_operator_cli_requires_both_v3_owner_binaries_no_monolith(self) -> None:
        suites = ["pg_effect_v3"]
        executions, output, measurements = self.run_plan(suites, scope="scoped")
        self.assertEqual([command for command, _ in executions], [
            ["cargo", "test", "--workspace", "--locked"],
            list(SUITE_OWNERS["pg_effect_v3"]["prepare"]),
            list(SUITE_OWNERS["pg_effect_v3"]["command"]),
        ])
        self.assertEqual(len(measurements["measurements"]), 3)
        self.assertIn("pg_v3_", output)
        self.assertIn("CI_SUITE_PREPARE=pg_effect_v3 COMMAND=", output)
        self.assertIn("CI_SUITE_PREBUILT=pg_effect_v3 INTEGRATION_PG_EFFECT_WORKER_BIN=", output)
        self.assertIn("CI_SUITE_PREBUILT=pg_effect_v3 INTEGRATION_EFFECT_DAG_WORKER_BIN=", output)
        self.assertIn("CI_SUITE_PREBUILT=pg_effect_v3 INTEGRATION_ACQUISITION_PURE_OWNER_BIN=", output)
        self.assertIn("CI_SUITE_PREBUILT=pg_effect_v3 INTEGRATION_EDITORIAL_PROVIDER_OWNER_BIN=", output)
        self.assertIn("CI_SUITE_PREBUILT=pg_effect_v3 INTEGRATION_KNOWLEDGE_VECTOR_OWNER_BIN=", output)
        self.assertIn("CI_SUITE_PREBUILT=pg_effect_v3 INTEGRATION_GRAPH_OWNER_BIN=", output)
        self.assertIn("CI_SUITE_PREBUILT=pg_effect_v3 INTEGRATION_PUBLISHING_OWNER_BIN=", output)
        self.assertIn("CI_SUITE_PREBUILT=pg_effect_v3 INTEGRATION_GOOGLE_OWNER_BIN=", output)
        self.assertNotIn("INTEGRATION_TEMPORAL_WORKER_BIN", output)
        self.assertNotIn("INTEGRATION_OUTBOX_WORKER_BIN", output)

    def test_live_v4_pg_shard_fails_closed_when_parent_binary_was_not_installed(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / "target"
            runtime = target / "debug"
            runtime.mkdir(parents=True)
            pg = runtime / ("temporal_pg_effects" + EXE)
            pg.write_bytes(b"exact PG child runtime")
            pg.chmod(0o755)
            with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}):
                with self.assertRaisesRegex(FileNotFoundError, "temporal_orchestrator"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                pure = runtime / ("temporal_orchestrator_legacy_qdrant_v1" + EXE)
                pure.write_bytes(b"exact parent runtime")
                pure.chmod(0o755)
                with self.assertRaisesRegex(FileNotFoundError, "temporal_acquisition_pure"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                acquisition = runtime / ("temporal_acquisition_pure" + EXE)
                acquisition.write_bytes(b"exact Acquisition runtime")
                acquisition.chmod(0o755)
                with self.assertRaisesRegex(FileNotFoundError, "temporal_editorial_provider"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                editorial = runtime / ("temporal_editorial_provider" + EXE)
                editorial.write_bytes(b"exact editorial provider owner")
                editorial.chmod(0o755)
                with self.assertRaisesRegex(FileNotFoundError, "temporal_knowledge_vector"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                vector = runtime / ("temporal_knowledge_vector" + EXE)
                vector.write_bytes(b"exact knowledge vector runtime")
                vector.chmod(0o755)
                with self.assertRaisesRegex(FileNotFoundError, "temporal_graph_owner"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                graph = runtime / ("temporal_graph_owner" + EXE)
                graph.write_bytes(b"exact graph owner runtime")
                graph.chmod(0o755)
                with self.assertRaisesRegex(FileNotFoundError, "temporal_web_fetch"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                web = runtime / ("temporal_web_fetch" + EXE)
                web.write_bytes(b"exact Web owner runtime")
                web.chmod(0o755)
                with self.assertRaisesRegex(FileNotFoundError, "temporal_worker"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                publishing = runtime / ("temporal_worker" + EXE)
                publishing.write_bytes(b"exact publishing owner runtime")
                publishing.chmod(0o755)
                with self.assertRaisesRegex(FileNotFoundError, "gsc_sync"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                google = runtime / ("gsc_sync" + EXE)
                google.write_bytes(b"exact Google owner runtime")
                google.chmod(0o755)
                with self.assertRaisesRegex(FileNotFoundError, "temporal_dataforseo"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                paid = runtime / ("temporal_dataforseo" + EXE)
                paid.write_bytes(b"exact DataForSEO owner runtime")
                paid.chmod(0o755)
                with self.assertRaisesRegex(FileNotFoundError, "temporal_seo_steps_pure"):
                    suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                seo = runtime / ("temporal_seo_steps_pure" + EXE)
                seo.write_bytes(b"exact SEO Steps owner runtime")
                seo.chmod(0o755)
                with patch("sys.stdout", new_callable=io.StringIO):
                    env = suite_runtime_environment(self.report(["pg_effect_v3"]), "pg_effect_v3")
                self.assertEqual(env["INTEGRATION_PG_EFFECT_WORKER_BIN"], str(pg))
                self.assertEqual(env["INTEGRATION_EFFECT_DAG_WORKER_BIN"], str(pure))
                self.assertEqual(env["INTEGRATION_ACQUISITION_PURE_OWNER_BIN"], str(acquisition))
                self.assertEqual(env["INTEGRATION_EDITORIAL_PROVIDER_OWNER_BIN"], str(editorial))
                self.assertEqual(env["INTEGRATION_KNOWLEDGE_VECTOR_OWNER_BIN"], str(vector))
                self.assertEqual(env["INTEGRATION_GRAPH_OWNER_BIN"], str(graph))
                self.assertEqual(env["INTEGRATION_WEB_OWNER_BIN"], str(web))
                self.assertEqual(env["INTEGRATION_PUBLISHING_OWNER_BIN"], str(publishing))
                self.assertEqual(env["INTEGRATION_GOOGLE_OWNER_BIN"], str(google))
                self.assertEqual(env["INTEGRATION_DATAFORSEO_EFFECT_WORKER_BIN"], str(paid))
                self.assertEqual(env["INTEGRATION_SEO_STEPS_PURE_OWNER_BIN"], str(seo))

    def test_full_workspace_tests_delegated_only_to_parallel_verify_owner(self) -> None:
        suites = ["cms_review_revision", "knowledge_a13", "temporal_restart"]
        executions, output, evidence = self.run_plan(suites, delegated=True)
        expected = [
            list(WORKER_E2E_PREPARE),
            *(command for _, command in suite_commands_by_ci_job(self.report(suites))["architecture-and-rust"]),
        ]
        self.assertEqual([command for command, _ in executions], expected)
        self.assertEqual(evidence["delegated_workspace_unit_tests_to"], "verify")
        self.assertIn(
            "CI_WORKSPACE_UNIT_TESTS=DELEGATED_TO_VERIFY source_sha=exact-test-source-sha", output,
        )
        self.assertEqual(len(evidence["measurements"]), len(expected))
        self.assertIn("CI_SUITE_PREBUILT=temporal_restart", output)

    def test_full_verify_runs_only_its_selected_real_e2e_after_workspace_units(self) -> None:
        suites = [
            "cms_review_revision", "draft_qa_scenario", "knowledge_a13",
            "outbox_a14", "planning_atomicity", "publishing_a17",
            "temporal_restart", "truth_adjudication_integrity",
        ]
        executions, output, evidence = self.run_plan(suites, suite_job="verify")
        assigned = suite_commands_by_ci_job(self.report(suites))["verify"]
        self.assertEqual([command for command, _ in executions], [
            list(OUTBOX_E2E_PREPARE), *(command for _, command in assigned),
        ])
        self.assertEqual({name for name, _ in assigned}, {
            "cms_review_revision", "draft_qa_scenario", "knowledge_a13", "outbox_a14",
            "planning_atomicity", "publishing_a17", "truth_adjudication_integrity",
        })
        self.assertIn("CI_SUITE_PREPARE=outbox_a14", output)
        self.assertIn("CI_SUITE_PREBUILT=outbox_a14 INTEGRATION_OUTBOX_WORKER_BIN=", output)
        self.assertNotIn("CI_WORKSPACE_UNIT_TESTS=", output)
        self.assertEqual(evidence["suite_job"], "verify")
        self.assertEqual(evidence["selected_suites"], [name for name, _ in assigned])
        self.assertEqual(len(evidence["measurements"]), len(assigned) + 1)

    def test_delegation_rejects_ungated_verify_and_noncanonical_full_command(self) -> None:
        report = self.report([])
        report["selected_ci_jobs"] = ["architecture-and-rust"]
        with self.assertRaisesRegex(ValueError, "requires both selected CI owners"):
            cargo_commands_for_ci(report, delegate_workspace_unit_tests_to_verify=True)

        report["selected_ci_jobs"] = ["architecture-and-rust", "verify"]
        with patch("run_scoped_cargo_feedback.commands_for_report", return_value=[
            ["cargo", "check", "--workspace", "--locked"],
        ]):
            with self.assertRaisesRegex(ValueError, "requires both selected CI owners"):
                cargo_commands_for_ci(report, delegate_workspace_unit_tests_to_verify=True)

    def test_scoped_cargo_commands_cannot_be_delegated(self) -> None:
        report = self.report([])
        report.update({
            "analysis": "scoped", "direct_crates": ["cms_domain"],
            "affected_crates": ["cms_domain"], "selected_ci_jobs": ["architecture-and-rust"],
        })
        commands, delegated = cargo_commands_for_ci(
            report, delegate_workspace_unit_tests_to_verify=True,
        )
        self.assertEqual(commands, [
            ["cargo", "test", "--locked", "--package", "cms_domain"],
        ])
        self.assertFalse(delegated)

    def test_truth_filter_rejected_before_any_cargo_runs(self) -> None:
        selected = suite_commands_for_report(self.report(["truth_certification"]))
        with patch.dict(os.environ, {"TRUTH_CERT_LIMIT": "1"}):
            with self.assertRaisesRegex(ValueError, "cannot shrink exact-source CI"):
                selected_preparations(selected)

    def test_parallel_verify_uses_only_exact_selected_suite_filters(self) -> None:
        assigned = suite_commands_by_ci_job(self.report([
            "cms_review_revision", "draft_qa_scenario", "knowledge_a13",
        ]))["verify"]
        self.assertEqual([exact_verify_e2e_filter(command) for _, command in assigned], [
            "cms_revision_", "draft_qa_synthetic_full_scenario_persists_page_draft_on_full_harness",
            "knowledge_a13_",
        ])
        with self.assertRaisesRegex(ValueError, "exact, locked"):
            exact_verify_e2e_filter([
                "cargo", "test", "-p", "integration_harness", "--lib", "cms_revision_",
            ])

    def test_parallel_verify_fails_closed_on_missing_or_outside_binary(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            target = root / "target"
            binary = target / "debug/deps/integration_harness-correct"
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"compiled test binary")
            binary.chmod(0o755)
            with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}):
                self.assertEqual(precompiled_verify_executable({
                    "test_executables": [{"target": "integration_harness", "path": str(binary)}],
                }), binary)
                # This is the exact alternative layout observed in GitHub CI:
                # Running unittests src/lib.rs (target/debug/build/integration_harness/<hash>/out/<bin>)
                cargo_build_binary = (target / "debug/build/integration_harness"
                                      / "b5e3e249052aa1c9/out/integration_harness-correct")
                cargo_build_binary.parent.mkdir(parents=True)
                cargo_build_binary.write_bytes(b"compiled test binary")
                cargo_build_binary.chmod(0o755)
                self.assertEqual(precompiled_verify_executable({
                    "test_executables": [{"target": "integration_harness", "path": str(cargo_build_binary)}],
                }), cargo_build_binary)
                with self.assertRaisesRegex(RuntimeError, "expected one"):
                    precompiled_verify_executable({"test_executables": []})
                with self.assertRaisesRegex(RuntimeError, "unusable"):
                    precompiled_verify_executable({"test_executables": [
                        {"target": "integration_harness", "path": "/tmp/foreign-test"},
                    ]})
                wrong_crate = (target / "debug/build/outbox_worker"
                               / "b5e3e249052aa1c9/out/integration_harness-correct")
                wrong_crate.parent.mkdir(parents=True)
                wrong_crate.write_bytes(b"not integration harness")
                wrong_crate.chmod(0o755)
                with self.assertRaisesRegex(RuntimeError, "unusable"):
                    precompiled_verify_executable({"test_executables": [
                        {"target": "integration_harness", "path": str(wrong_crate)},
                    ]})

    def test_pg_v3_owner_cargo_command_and_compiler_report_are_exactly_typed(self) -> None:
        self.assertEqual(PG_E2E_COMPILE, [
            "cargo", "test", "-p", "integration_pg_v3_e2e", "--features", "e2e",
            "--lib", "--locked", "--no-run",
        ])
        for name, selected_filter in (("pg_effect_v3", "pg_v3_"),
                                      ("pg_temporal_v3", "temporal_effect_v3_")):
            command = list(SUITE_OWNERS[name]["command"])
            self.assertEqual(command[3], "integration_pg_v3_e2e")
            self.assertEqual(exact_verify_e2e_filter(command), selected_filter)
        with self.assertRaisesRegex(ValueError, "exact, locked"):
            exact_verify_e2e_filter([
                "cargo", "test", "-p", "integration_pg_v3_e2e", "--lib",
                "pg_v3_", "--locked", "--", "--nocapture",
            ])
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / "target"
            binary = target / "debug/deps/integration_pg_v3_e2e-testhash"
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"PG V3 isolated test binary")
            binary.chmod(0o755)
            with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}):
                self.assertEqual(precompiled_verify_executable({"test_executables": [
                    {"target": "integration_pg_v3_e2e", "path": str(binary)},
                ]}, package="integration_pg_v3_e2e"), binary)
                with self.assertRaisesRegex(RuntimeError, "expected one"):
                    precompiled_verify_executable({"test_executables": [
                        {"target": "integration_pg_v3_e2e", "path": str(binary)},
                    ]}, package="integration_harness")
                with self.assertRaisesRegex(ValueError, "unsupported"):
                    precompiled_verify_executable({}, package="unreviewed_test_owner")

    def test_new_physical_owner_compilers_have_distinct_locked_test_targets(self) -> None:
        self.assertEqual(NEW_E2E_ARTIFACT_OWNERS, {
            "graph_harness": "integration_graph_e2e",
            "qdrant_harness": "integration_qdrant_e2e",
            "qdrant_temporal_harness": "integration_qdrant_temporal_e2e",
            "temporal_harness": "integration_temporal_e2e",
            "pg_app_harness": "integration_pg_app_e2e",
        })
        for package in NEW_E2E_ARTIFACT_OWNERS.values():
            with self.subTest(package=package):
                self.assertEqual(NEW_E2E_COMPILES[package], [
                    "cargo", "test", "-p", package, "--features", "e2e",
                    "--lib", "--locked", "--no-run",
                ])
                filter_command = [
                    "cargo", "test", "-p", package, "--features", "e2e",
                    "--lib", "true_real_owner_", "--locked", "--", "--nocapture",
                ]
                self.assertEqual(exact_verify_e2e_filter(filter_command), "true_real_owner_")
                for corrupt in (
                    filter_command[:7] + ["", *filter_command[8:]],
                    filter_command[:7] + ["--skip", *filter_command[8:]],
                    filter_command[:9] + ["--ignored", "--nocapture"],
                ):
                    with self.assertRaisesRegex(ValueError, "exact, locked"):
                        exact_verify_e2e_filter(corrupt)

    def test_outbox_a14_compiler_is_independent_and_keeps_nine_exact_tests(self) -> None:
        self.assertEqual(OUTBOX_E2E_COMPILE, [
            "cargo", "test", "-p", "integration_outbox_e2e", "--features", "e2e",
            "--lib", "--locked", "--no-run",
        ])
        command = list(SUITE_OWNERS["outbox_a14"]["command"])
        self.assertEqual(exact_verify_e2e_filter(command), "outbox_a14_")
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / "target"
            binary = target / "debug/deps/integration_outbox_e2e-testhash"
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"real independent A14 test binary")
            binary.chmod(0o755)
            with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}):
                self.assertEqual(precompiled_verify_executable({"test_executables": [
                    {"target": "integration_outbox_e2e", "path": str(binary)},
                ]}, package="integration_outbox_e2e"), binary)
                with self.assertRaisesRegex(RuntimeError, "expected one"):
                    precompiled_verify_executable({"test_executables": [
                        {"target": "integration_outbox_e2e", "path": str(binary)},
                    ]}, package="integration_harness")

    def test_outbox_shard_cannot_execute_broad_harness_or_accept_short_test_count(self) -> None:
        report = self.report(["outbox_a14"])
        report["analysis"] = "full"
        command = list(SUITE_OWNERS["outbox_a14"]["command"])
        selected = [("outbox_a14", command, "outbox_a14_", 9)]
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory) / "app/rust"
            broad = workspace / "target/debug/deps/integration_harness-ci-exact"
            outbox = workspace / "target/debug/deps/integration_outbox_e2e-ci-exact"
            outbox.parent.mkdir(parents=True)
            broad.write_bytes(b"wrong broad harness")
            outbox.write_bytes(b"real A14 harness")
            broad.chmod(0o755)
            outbox.chmod(0o755)
            with (
                patch("run_scoped_cargo_feedback.WORKSPACE", workspace),
                patch("run_scoped_cargo_feedback.e2e_shard_commands_for_report",
                      return_value={"outbox": selected}),
                patch("run_scoped_cargo_feedback.suite_runtime_environment", return_value={}),
                patch("run_scoped_cargo_feedback.run_precompiled_e2e_suite",
                      return_value={"matched_tests": 9}) as run,
            ):
                with self.assertRaisesRegex(ValueError, "only installed verified"):
                    run_exact_precompiled_e2e_shard(
                        report, "outbox", suite_job="verify",
                        prebuilt_executable=broad,
                        prebuilt_outbox_executable=broad,
                    )
                run.assert_not_called()
                result = run_exact_precompiled_e2e_shard(
                    report, "outbox", suite_job="verify",
                    prebuilt_executable=broad,
                    prebuilt_outbox_executable=outbox,
                )
                self.assertEqual(result[0]["matched_tests"], 9)
                self.assertEqual(run.call_args.kwargs["expected_tests"], 9)
                self.assertEqual(run.call_args.args[2], outbox)
                run.return_value = {"matched_tests": 8}
                with self.assertRaisesRegex(RuntimeError, "mismatched required coverage"):
                    run_exact_precompiled_e2e_shard(
                        report, "outbox", suite_job="verify",
                        prebuilt_executable=broad,
                        prebuilt_outbox_executable=outbox,
                    )

    def test_public_web_proofs_use_current_revision_and_keep_refusals_separate(self) -> None:
        public = "public_https_native_child_sql_receipt_both_replays"
        registration = "verified_archive_registration_sql_receipt_both_replays"
        operations = {
            "web.public_page.fetch@1": public,
            "web.public_pdf.fetch@1": public,
            "web.site.crawl@1": public,
            "web.site.crawl@2": public,
            "monitoring.availability.observe@2": public,
            "evidence.raw_source.register@1": registration,
        }
        lines = [
            f"CI_GATE_A_OPERATION={op} evidence={kind}"
            for op, proof in operations.items()
            for kind in (proof, "one_node_typed_result_child_readback", "validate_only_readback_and_replay")
        ]
        unrelated = "quality.browser.observe@1"
        refusal = f"CI_GATE_A_OPERATION={unrelated} evidence=unadmitted_no_effect_execution_replay"
        report = public_web_acceptance_observations(lines + [refusal])
        self.assertEqual(report["public_operations"], sorted(operations))
        self.assertIn(unrelated, {row["operation"] for row in report["operations"]})
        self.assertTrue(all(not row["live_acceptance"] for row in report["operations"]))
        with self.assertRaisesRegex(ValueError, "missing or unexpected"):
            public_web_acceptance_observations(lines + [refusal, f"CI_GATE_A_OPERATION={unrelated} evidence={public}"])
        with self.assertRaisesRegex(ValueError, "missing or unexpected"):
            public_web_acceptance_observations([
                line for line in lines if not line.startswith("CI_GATE_A_OPERATION=web.public_pdf.fetch@1 ")
            ])
        with self.assertRaisesRegex(ValueError, "missing or unexpected"):
            public_web_acceptance_observations(lines[1:])
        with self.assertRaisesRegex(ValueError, "incomplete"):
            public_web_acceptance_observations(lines[:1] + lines[2:])
        with self.assertRaisesRegex(ValueError, "unknown operation"):
            public_web_acceptance_observations([
                line.replace("monitoring.availability.observe@2", "monitoring.availability.observe@1")
                for line in lines
            ])

    def test_gate_a_pure_fixture_records_require_paired_canonical_operations(self) -> None:
        operations = [
            "acquisition.classify_source_page@1",
            "acquisition.evaluate_dom_blocks@1",
            "acquisition.html.section@1",
            "acquisition.pdf.parse@1",
            "evidence.source_versions.compare@1",
            "acquisition.text.section@1",
        ]
        lines = [
            f"CI_GATE_A_OPERATION={op} evidence={kind}\n"
            for op in operations for kind in (GATE_A_POSITIVE_PURE, GATE_A_NEGATIVE_PURE)
        ]
        evidence = gate_a_fixture_observations("acquisition_native_v2", lines, successful=True)
        self.assertEqual(evidence["status"], "passed_fixture_suite")
        self.assertEqual({row["operation"] for row in evidence["operations"]}, set(operations))
        self.assertTrue(all(row["in_canonical_matrix"] and not row["live_acceptance"]
                            for row in evidence["operations"]))
        with self.assertRaisesRegex(ValueError, "pure evidence incomplete"):
            gate_a_fixture_observations("acquisition_native_v2", lines[:-1], successful=True)
        # A paired but wrong canonical operation must not replace a missing
        # operation from this owner.
        wrong = [line.replace("acquisition.text.section@1", "knowledge.coverage.assess@1")
                 for line in lines]
        with self.assertRaisesRegex(ValueError, "pure evidence incomplete"):
            gate_a_fixture_observations("acquisition_native_v2", wrong, successful=True)
        failed = gate_a_fixture_observations("acquisition_native_v2", lines[:-1], successful=False)
        self.assertEqual(failed["status"], "failed_suite_diagnostic_only")
        with self.assertRaisesRegex(ValueError, "unknown operation"):
            gate_a_fixture_observations("acquisition_native_v2", [
                "CI_GATE_A_OPERATION=unknown.operation@1 evidence=" + GATE_A_POSITIVE_PURE,
            ], successful=True)
        with self.assertRaisesRegex(ValueError, "unknown evidence kind"):
            gate_a_fixture_observations("pg_effect_v3", [
                "CI_GATE_A_OPERATION=web.site.crawl@1 evidence=live_accepted",
            ], successful=True)

    def test_gate_a_semantic_requires_peer_clustering_observations(self) -> None:
        operations = (
            "semantic.entity_spans@1", "semantic.layer_route@1",
            "semantic.editorial_topics@1", "semantic.operational_entities@1",
            "semantic.canonicalize_mentions@1", "semantic.seo_signals@1",
            "semantic.commercial_signals@1", "knowledge.canonical_enrich@1",
            "knowledge.vector_similarity.analyze@1", "knowledge.peers.cluster@1",
        )
        lines = [
            f"CI_GATE_A_OPERATION={op} evidence={kind}\n"
            for op in operations for kind in (GATE_A_POSITIVE_PURE, GATE_A_NEGATIVE_PURE)
        ]
        observed = gate_a_fixture_observations("semantic_pure_native_v2", lines, successful=True)
        self.assertEqual(observed["status"], "passed_fixture_suite")
        self.assertEqual({row["operation"] for row in observed["operations"]}, set(operations))
        for kind in (GATE_A_POSITIVE_PURE, GATE_A_NEGATIVE_PURE):
            missing = [line for line in lines if line != (
                "CI_GATE_A_OPERATION=knowledge.peers.cluster@1 evidence=" + kind + "\n"
            )]
            with self.assertRaisesRegex(ValueError, "pure evidence incomplete"):
                gate_a_fixture_observations("semantic_pure_native_v2", missing, successful=True)
        wrong = [line.replace("knowledge.peers.cluster@1", "knowledge.source_vectors.analyze@2")
                 for line in lines]
        with self.assertRaisesRegex(ValueError, "pure evidence incomplete"):
            gate_a_fixture_observations("semantic_pure_native_v2", wrong, successful=True)

    def test_gate_a_seo_design_quality_monitoring_requires_exact_matrix_observations(self) -> None:
        operations = [
            "cms.review.decision.check@1",
            "design.site_spec.validate@2",
            "editorial.content_contract.validate@1",
            "editorial.draft.assemble@1",
            "editorial.draft.normalize@1",
            "editorial.draft_quality.validate@1",
            "editorial.page_admissibility.check@1",
            "editorial.pii.redact@1",
            "monitoring.series.compare@1",
            "monitoring.series.compare_pages@1",
            "planning.ia.build@1",
            "planning.links.recommend@1",
            "planning.site_plan.author@1",
            "planning.site_reconcile@1",
            "publishing.preview.validate@1",
            "publishing.rebuild_impact.detect@1",
            "quality.browser.audit@1",
            "quality.technical.audit@2",
            "seo_steps.build_seo_opportunities@1",
            "seo_steps.extract_procedural_rules@1",
            "seo_steps.normalize_serp_queries@1",
            "seo_steps.prepare_opportunity_input@1",
        ]
        lines = [
            f"CI_GATE_A_OPERATION={op} evidence={kind}\n"
            for op in operations for kind in (GATE_A_POSITIVE_PURE, GATE_A_NEGATIVE_PURE)
        ]
        projections = {
            "monitoring.projection.http_probe@2",
            "monitoring.projection.page_speed@1",
            "monitoring.projection.crux@1",
            "monitoring.projection.search_console@1",
            "monitoring.projection.analytics@1",
        }
        lines.extend(
            f"CI_GATE_A_OPERATION={op} evidence={kind}\n"
            for op in sorted(projections) for kind in (
                GATE_A_NEGATIVE_PURE, "typed_owner_diagnostic_readback",
                "validate_only_readback_and_replay",
            )
        )
        observed = gate_a_fixture_observations("seo_steps_native_v2", lines, successful=True)
        self.assertEqual(observed["status"], "passed_fixture_suite")
        self.assertEqual({row["operation"] for row in observed["operations"]},
                         set(operations) | projections)
        self.assertEqual(sum(row["in_canonical_matrix"] for row in observed["operations"]),
                         len(operations) + len(projections) - 1)
        for row in observed["operations"]:
            if row["operation"] in projections:
                self.assertNotIn(GATE_A_POSITIVE_PURE, row["evidence"])
        for kind in (GATE_A_NEGATIVE_PURE, "typed_owner_diagnostic_readback",
                     "validate_only_readback_and_replay"):
            incomplete = [line for line in lines if line != (
                "CI_GATE_A_OPERATION=monitoring.projection.http_probe@2 evidence=" + kind + "\n"
            )]
            with self.assertRaisesRegex(ValueError, "pure evidence incomplete"):
                gate_a_fixture_observations("seo_steps_native_v2", incomplete, successful=True)
        with self.assertRaisesRegex(ValueError, "pure evidence incomplete"):
            gate_a_fixture_observations("seo_steps_native_v2", lines + [
                "CI_GATE_A_OPERATION=monitoring.projection.http_probe@2 evidence=" + GATE_A_POSITIVE_PURE,
            ], successful=True)
        for operation in (
            "design.site_spec.validate@2", "quality.browser.audit@1",
            "quality.technical.audit@2", "monitoring.series.compare@1",
            "planning.site_plan.author@1", "monitoring.series.compare_pages@1",
        ):
            incomplete = [line for line in lines if operation not in line]
            with self.assertRaisesRegex(ValueError, "pure evidence incomplete"):
                gate_a_fixture_observations("seo_steps_native_v2", incomplete, successful=True)

        wrong = [line.replace("monitoring.series.compare_pages@1", "cms.review.request@1")
                 for line in lines]
        with self.assertRaisesRegex(ValueError, "pure evidence incomplete"):
            gate_a_fixture_observations("seo_steps_native_v2", wrong, successful=True)

    def test_gate_a_precompiled_fixture_does_not_promote_sql_or_stub_to_live_acceptance(self) -> None:
        command = list(SUITE_OWNERS["dataforseo_paid_owner_pg_v2"]["command"])
        marker = ("CI_GATE_A_OPERATION=seo.serp_snapshot.persist@2 "
                  "evidence=sql_fixture_snapshot_receipt_idempotency_no_temporal\n")
        with patch("run_scoped_cargo_feedback.subprocess.Popen", return_value=FakeProcess([
            marker, marker, "test result: ok. 1 passed; 0 failed; finished\n",
        ])):
            result = run_precompiled_e2e_suite(
                "dataforseo_paid_owner_pg_v2", command, Path("/tmp/pg-app-exact"),
                {}, threading.Lock(), expected_tests=1,
            )
        self.assertEqual(result["gate_a_fixture_observations"], {
            "status": "passed_fixture_suite",
            "operations": [{
                "operation": "seo.serp_snapshot.persist@2",
                "in_canonical_matrix": True,
                "evidence": ["sql_fixture_snapshot_receipt_idempotency_no_temporal"],
                "live_acceptance": False,
            }],
        })
        internal = gate_a_fixture_observations("pg_effect_v3", [
            "CI_GATE_A_OPERATION=seo_steps.prepare_opportunity_input@1 evidence="
            + GATE_A_POSITIVE_PURE,
        ], successful=True)
        self.assertFalse(internal["operations"][0]["in_canonical_matrix"])

    def test_precompiled_filter_is_process_isolated_and_cannot_pass_zero_tests(self) -> None:
        command = list(SUITE_OWNERS["cms_review_revision"]["command"])
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "integration_harness-exact"
            binary.write_bytes(b"compiled test binary")
            binary.chmod(0o755)
            captured: list[tuple[list[str], dict]] = []

            def run(command: list[str], **kwargs: object) -> FakeProcess:
                captured.append((command, kwargs))
                return FakeProcess(["running 4 tests\n", "test result: ok. 4 passed; 0 failed; finished\n"])

            with patch("run_scoped_cargo_feedback.subprocess.Popen", side_effect=run):
                result = run_precompiled_e2e_suite(
                    "cms_review_revision", command, binary,
                    {"TEST_ONLY_SUITE_ENV": "unique"}, threading.Lock(),
                )
            self.assertEqual(result["matched_tests"], 4)
            self.assertEqual(result["selected_cargo_command"], command)
            self.assertEqual(captured[0][0], [str(binary), "cms_revision_", "--nocapture"])
            self.assertEqual(captured[0][1]["env"]["TEST_ONLY_SUITE_ENV"], "unique")
            self.assertIn(str(binary.parent), captured[0][1]["env"]["LD_LIBRARY_PATH"])

            with patch("run_scoped_cargo_feedback.subprocess.Popen", return_value=FakeProcess([
                "running 0 tests\n", "test result: ok. 0 passed; 0 failed; finished\n",
            ])):
                with self.assertRaisesRegex(RuntimeError, "matched_tests=0"):
                    run_precompiled_e2e_suite(
                        "cms_review_revision", command, binary, {}, threading.Lock(),
                    )
            with patch("run_scoped_cargo_feedback.subprocess.Popen", return_value=FakeProcess([
                "running 4 tests\n", "test result: FAILED. 3 passed; 1 failed\n",
            ], exit_code=101)):
                with self.assertRaisesRegex(RuntimeError, "exit=101"):
                    run_precompiled_e2e_suite(
                        "cms_review_revision", command, binary, {}, threading.Lock(),
                    )

            # Full shards require the *exact* expected tests, not merely one
            # matching test. This catches an inadvertently narrowed prefix or
            # a newly registered test that a handwritten shard omitted.
            with patch("run_scoped_cargo_feedback.subprocess.Popen", return_value=FakeProcess([
                "running 4 tests\n", "test result: ok. 4 passed; 0 failed; finished\n",
            ])):
                with self.assertRaisesRegex(RuntimeError, "expected_tests=5"):
                    run_precompiled_e2e_suite(
                        "cms_review_revision", command, binary, {}, threading.Lock(),
                        test_filter="cms_revision_", expected_tests=5,
                    )
            with patch("run_scoped_cargo_feedback.subprocess.Popen") as forbidden:
                with self.assertRaisesRegex(ValueError, "must narrow"):
                    run_precompiled_e2e_suite(
                        "cms_review_revision", command, binary, {}, threading.Lock(),
                        test_filter="canonical_temporal_", expected_tests=1,
                    )
            forbidden.assert_not_called()

    def test_full_shard_executes_only_registry_owned_exact_filters_and_counts(self) -> None:
        report = self.report(["temporal_restart"])
        temporal = list(SUITE_OWNERS["temporal_restart"]["command"])
        selected = [
            ("temporal_restart", temporal,
             "canonical_temporal_manual_editorial_resumes_after_worker_restart", 1),
            ("temporal_restart", temporal,
             "canonical_temporal_activity_history_wire_shape", 1),
        ]
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory) / "app/rust"
            binary = workspace / "target/debug/deps/integration_temporal_e2e-ci-exact"
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"exact-source test bundle")
            binary.chmod(0o755)
            calls: list[tuple[str, str, int]] = []

            def run(name: str, command: list[str], *_args: object, **kwargs: object) -> dict:
                self.assertEqual(command, temporal)
                calls.append((name, kwargs["test_filter"], kwargs["expected_tests"]))
                return {"suite": name, "matched_tests": kwargs["expected_tests"]}

            with (
                patch("run_scoped_cargo_feedback.WORKSPACE", workspace),
                patch("run_scoped_cargo_feedback.e2e_shard_commands_for_report",
                      return_value={"temporal_manual": selected, "graph": []}),
                patch("run_scoped_cargo_feedback.suite_runtime_environment", return_value={}),
                patch("run_scoped_cargo_feedback.run_precompiled_e2e_suite", side_effect=run),
                patch("sys.stdout", new_callable=io.StringIO) as output,
            ):
                result = run_exact_precompiled_e2e_shard(
                    report, "temporal_manual", suite_job="architecture-and-rust",
                    prebuilt_executable=binary,
                    extra_prebuilt_executables={"integration_temporal_e2e": binary},
                )
                self.assertEqual(sum(row["matched_tests"] for row in result), 2)
                self.assertIn("CI_E2E_SHARD=PASS shard=temporal_manual filters=2 tests=2",
                              output.getvalue())
                with self.assertRaisesRegex(ValueError, "no selected real test"):
                    run_exact_precompiled_e2e_shard(
                        report, "graph", suite_job="architecture-and-rust",
                        prebuilt_executable=binary,
                    )
                with self.assertRaisesRegex(ValueError, "unrecognized immutable"):
                    run_exact_precompiled_e2e_shard(
                        report, "unknown", suite_job="architecture-and-rust",
                        prebuilt_executable=binary,
                    )
            self.assertEqual(calls, [(row[0], row[2], row[3]) for row in selected])

    def test_full_shard_rejects_duplicate_filters_and_wrong_owner_before_execution(self) -> None:
        report = self.report(["temporal_restart", "cms_review_revision"])
        temporal = list(SUITE_OWNERS["temporal_restart"]["command"])
        one = ("temporal_restart", temporal,
               "canonical_temporal_manual_editorial_resumes_after_worker_restart", 1)
        for chosen, expected_error in [
            ([one, one], "duplicate real test filter"),
            ([("cms_review_revision", list(SUITE_OWNERS["cms_review_revision"]["command"]),
               "cms_revision_", 4)], "non-owner or rewritten Cargo command"),
        ]:
            with (
                patch("run_scoped_cargo_feedback.e2e_shard_commands_for_report",
                      return_value={"temporal_manual": chosen}),
                patch("run_scoped_cargo_feedback.run_precompiled_e2e_suite") as run,
            ):
                with self.assertRaisesRegex(ValueError, expected_error):
                    run_exact_precompiled_e2e_shard(
                        report, "temporal_manual", suite_job="architecture-and-rust",
                        prebuilt_executable=Path("/tmp/never-reached"),
                    )
                run.assert_not_called()

    def test_independent_pg_admission_requires_only_the_real_pg_operator(self) -> None:
        from run_scoped_cargo_feedback import suite_runtime_environment
        from tempfile import TemporaryDirectory
        report = self.report(["pg_effect_v3"])
        with TemporaryDirectory() as directory:
            target = Path(directory)
            binary = target / "debug" / ("temporal_pg_effects" + EXE)
            binary.parent.mkdir()
            binary.write_bytes(b"exact-source executable")
            binary.chmod(0o755)
            with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}):
                env = suite_runtime_environment(report, "pg_effect_v3", shard="pg_effect_admission")
                self.assertEqual(env["INTEGRATION_PG_EFFECT_WORKER_BIN"], str(binary))
                self.assertNotIn("INTEGRATION_EFFECT_DAG_WORKER_BIN", env)
                with self.assertRaises(FileNotFoundError):
                    suite_runtime_environment(report, "pg_effect_v3")
                with self.assertRaisesRegex(ValueError, "exact full shard"):
                    suite_runtime_environment({**report, "analysis": "scoped"}, "pg_effect_v3",
                                              shard="pg_effect_admission")

    def test_pg_group_uses_one_exact_libtest_process_and_rejects_inventory_drift(self) -> None:
        from ci_impact import PG_EFFECT_SHARDS, PG_EFFECT_TEST_NAMES
        names = PG_EFFECT_SHARDS["pg_effect_admission"]
        command = list(SUITE_OWNERS["pg_effect_v3"]["command"])
        inventory = "\n".join(f"tests::{test}: test" for test in sorted(PG_EFFECT_TEST_NAMES))
        binary = Path("/tmp/pg-ci-exact")
        with (
            patch("run_scoped_cargo_feedback.subprocess.check_output", return_value=inventory),
            patch("run_scoped_cargo_feedback.subprocess.Popen", return_value=FakeProcess([
                f"test result: ok. {len(names)} passed; 0 failed; finished\n",
            ])) as process,
        ):
            result = run_precompiled_e2e_suite(
                "pg_effect_v3", command, binary, {}, threading.Lock(),
                exact_test_filters=names, expected_tests=len(names),
            )
        self.assertEqual(result["matched_tests"], len(names))
        self.assertEqual(process.call_args.args[0], [
            str(binary), "--exact", "--nocapture", *(f"tests::{test}" for test in names),
        ])
        with (
            patch("run_scoped_cargo_feedback.subprocess.check_output", return_value=""),
            patch("run_scoped_cargo_feedback.subprocess.Popen") as forbidden,
        ):
            with self.assertRaisesRegex(RuntimeError, "inventory drift"):
                run_precompiled_e2e_suite(
                    "pg_effect_v3", command, binary, {}, threading.Lock(),
                    exact_test_filters=names, expected_tests=len(names),
                )
            forbidden.assert_not_called()
        with self.assertRaisesRegex(ValueError, "complete registry-owned"):
            run_precompiled_e2e_suite(
                "pg_effect_v3", command, binary, {}, threading.Lock(),
                exact_test_filters=names[:-1], expected_tests=len(names) - 1,
            )

    def test_pg_v3_full_shards_execute_exact_owner_binary_without_monolith_fallback(self) -> None:
        report = self.report(["pg_effect_v3", "pure_dag_v3", "pg_temporal_v3"])
        pg_command = list(SUITE_OWNERS["pg_effect_v3"]["command"])
        pure_command = list(SUITE_OWNERS["pure_dag_v3"]["command"])
        temporal_command = list(SUITE_OWNERS["pg_temporal_v3"]["command"])
        from ci_impact import PG_EFFECT_SHARDS
        names = PG_EFFECT_SHARDS["pg_effect_admission"]
        shards = {
            "pg_effect_admission": [("pg_effect_v3", pg_command, name, 1) for name in names],
            "pg_temporal": [("pg_temporal_v3", temporal_command, "temporal_effect_v3_", 1)],
            "temporal_pure": [("pure_dag_v3", pure_command, "pure_v3_", 1)],
        }
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory) / "app/rust"
            debug = workspace / "target/debug/deps"
            debug.mkdir(parents=True)
            harness = debug / "integration_harness-ci-exact"
            temporal = debug / "integration_temporal_e2e-ci-exact"
            pg = debug / "integration_pg_v3_e2e-ci-exact"
            # Critically the PG-only job installs no monolithic test binary.
            # Both PG paths must pass before such an artifact even exists.
            pg.write_bytes(b"exact-source verified artifact")
            pg.chmod(0o755)
            actual: list[tuple[str, Path, str | tuple[str, ...], int]] = []

            def execute(name: str, _command: list[str], executable: Path,
                        *_args: object, **kwargs: object) -> dict:
                actual.append((name, executable, kwargs.get("exact_test_filters", kwargs.get("test_filter")),
                               kwargs["expected_tests"]))
                return {"suite": name, "matched_tests": kwargs["expected_tests"]}

            with (
                patch("run_scoped_cargo_feedback.WORKSPACE", workspace),
                patch("run_scoped_cargo_feedback.e2e_shard_commands_for_report", return_value=shards),
                patch("run_scoped_cargo_feedback.suite_runtime_environment", return_value={}),
                patch("run_scoped_cargo_feedback.run_precompiled_e2e_suite", side_effect=execute),
                patch("sys.stdout", new_callable=io.StringIO),
            ):
                with self.assertRaisesRegex(ValueError, "verified integration_pg_v3_e2e"):
                    run_exact_precompiled_e2e_shard(
                        report, "pg_effect_admission", suite_job="verify", prebuilt_executable=harness,
                    )
                self.assertFalse(actual)
                verify = run_exact_precompiled_e2e_shard(
                    report, "pg_effect_admission", suite_job="verify", prebuilt_executable=harness,
                    prebuilt_pg_executable=pg,
                )
                self.assertEqual(sum(row["matched_tests"] for row in verify), len(names))
                architecture = run_exact_precompiled_e2e_shard(
                    report, "pg_temporal", suite_job="architecture-and-rust",
                    prebuilt_executable=harness, prebuilt_pg_executable=pg,
                )
                self.assertEqual(sum(row["matched_tests"] for row in architecture), 1)
                self.assertFalse(harness.exists(), "PG owner must not consume broad harness")
                temporal.write_bytes(b"exact-source verified artifact")
                temporal.chmod(0o755)
                pure = run_exact_precompiled_e2e_shard(
                    report, "temporal_pure", suite_job="verify", prebuilt_executable=harness,
                    prebuilt_pg_executable=pg,
                    extra_prebuilt_executables={"integration_temporal_e2e": temporal},
                )
                self.assertEqual(sum(row["matched_tests"] for row in pure), 1)
                with self.assertRaisesRegex(ValueError, "verified integration_pg_v3_e2e"):
                    run_exact_precompiled_e2e_shard(
                        report, "pg_temporal", suite_job="architecture-and-rust",
                        prebuilt_executable=harness, prebuilt_pg_executable=harness,
                    )
                with self.assertRaisesRegex(ValueError, "mixed E2E owner binaries"):
                    run_precompiled_e2e_suites(
                        report, suite_commands_by_ci_job(report)["verify"], suite_job="verify",
                    )
            self.assertEqual(actual, [
                ("pg_effect_v3", pg, names, len(names)),
                ("pg_temporal_v3", pg, "temporal_effect_v3_", 1),
                ("pure_dag_v3", temporal, "pure_v3_", 1),
            ])

    def test_legacy_bulk_verify_rejects_mixed_physical_package_compilation(self) -> None:
        selected = ["cms_review_revision", "draft_qa_scenario", "knowledge_a13"]
        suites = suite_commands_by_ci_job(self.report(selected))["verify"]
        with patch("run_scoped_cargo_feedback.run_cargo") as compiler:
            with self.assertRaisesRegex(ValueError, "mixed E2E owner binaries"):
                run_precompiled_e2e_suites(
                    self.report(selected), suites, suite_job="verify",
                )
        compiler.assert_not_called()

    def test_legacy_bulk_architecture_rejects_mixed_physical_packages(self) -> None:
        selected = ["graph_query", "vector_projection", "temporal_restart"]
        suites = suite_commands_by_ci_job(self.report(selected))["architecture-and-rust"]
        with patch("run_scoped_cargo_feedback.run_cargo") as compiler:
            with self.assertRaisesRegex(ValueError, "mixed E2E owner binaries"):
                run_precompiled_e2e_suites(
                    self.report(selected), suites, suite_job="architecture-and-rust",
                )
        compiler.assert_not_called()

    def test_legacy_bulk_cannot_bypass_test_source_owner_validation(self) -> None:
        selected = ["graph_query", "temporal_restart"]
        suites = suite_commands_by_ci_job(self.report(selected))["architecture-and-rust"]
        with patch("run_scoped_cargo_feedback.run_cargo") as compiler:
            with self.assertRaisesRegex(ValueError, "mixed E2E owner binaries"):
                run_precompiled_e2e_suites(
                    self.report(selected), suites[:1] + [(
                        "vector_projection", list(SUITE_OWNERS["vector_projection"]["command"]),
                    )], suite_job="architecture-and-rust",
                )
        compiler.assert_not_called()

    def test_legacy_bulk_verify_cannot_turn_failed_or_duplicate_process_green(self) -> None:
        for selected, suites in (
            (["cms_review_revision", "draft_qa_scenario"], None),
            (["cms_review_revision"], [
                ("cms_review_revision", list(SUITE_OWNERS["cms_review_revision"]["command"])),
            ] * 2),
        ):
            with self.subTest(selected=selected):
                report = self.report(selected)
                if suites is None:
                    suites = suite_commands_by_ci_job(report)["verify"]
                with patch("run_scoped_cargo_feedback.run_cargo") as compiler:
                    with self.assertRaisesRegex(ValueError, "mixed E2E owner binaries"):
                        run_precompiled_e2e_suites(
                            report, suites, suite_job="verify",
                        )
                compiler.assert_not_called()


if __name__ == "__main__":
    unittest.main()
