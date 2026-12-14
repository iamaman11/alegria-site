#!/usr/bin/env python3
"""Offline deterministic contract for evidence emitted at the existing PR gate."""

from __future__ import annotations

from datetime import datetime, timezone
import unittest

from report_ci_critical_path import (
    COMPILER_FINAL_STEPS, COMPILER_STEPS, E2E_PATHS, LIVE_E2E_STEPS,
    SCOPED_COMPILER_STEPS, SCOPED_E2E_LIVE_STEP, SCOPED_E2E_PREPARE_STEP,
    analyze, observed_compiler_span, timestamp, to_summary,
)


def job(name: str, start: str, end: str, conclusion: str = "success",
        step: str | None = None) -> dict:
    steps = ([{"name": step, "started_at": start, "completed_at": end,
               "conclusion": conclusion}] if step else [])
    additional = COMPILER_FINAL_STEPS.get(name)
    if additional and step == COMPILER_STEPS[name]:
        first, last = timestamp(start), timestamp(end)
        assert first is not None and last is not None
        middle = (first + (last - first) / 2).isoformat()
        steps[0]["completed_at"] = middle
        steps.append({"name": additional, "started_at": middle,
                      "completed_at": end, "conclusion": conclusion})
    return {
        "name": name, "started_at": start, "completed_at": end,
        "conclusion": conclusion,
        "run_id": 42, "run_attempt": 1, "head_sha": "a" * 40,
        "steps": steps,
    }


RUN = {
    "event": "pull_request", "id": 42, "head_sha": "a" * 40,
    "run_attempt": 1,
    "created_at": "2026-11-25T14:00:09Z",
}
NOW = datetime(2026, 11, 25, 14, 4, 40, tzinfo=timezone.utc)
JOBS = [
    job("impact", "2026-11-25T14:00:10Z", "2026-11-25T14:00:21Z"),
    job("rust-e2e-temporal-harness", "2026-11-25T14:00:23Z", "2026-11-25T14:02:20Z",
        step=COMPILER_STEPS["rust-e2e-temporal-harness"]),
    job("rust-e2e-legacy-binaries", "2026-11-25T14:00:25Z", "2026-11-25T14:03:15Z",
        step=COMPILER_STEPS["rust-e2e-legacy-binaries"]),
    job("rust-temporal-legacy-e2e (temporal_manual)",
        "2026-11-25T14:03:17Z", "2026-11-25T14:04:36Z",
        step=LIVE_E2E_STEPS["manual-temporal"]),
    job("CI", "2026-11-25T14:04:38Z", None, ""),
]


def scoped_job(suite: str, job_start: str, setup_start: str, setup_end: str,
               live_start: str, live_end: str, job_end: str) -> dict:
    value = job(f"rust-scoped-native-e2e ({suite})", job_start, job_end)
    value["steps"] = [
        {"name": SCOPED_E2E_PREPARE_STEP, "started_at": setup_start,
         "completed_at": setup_end, "conclusion": "success"},
        {"name": SCOPED_E2E_LIVE_STEP, "started_at": live_start,
         "completed_at": live_end, "conclusion": "success"},
    ]
    return value


SCOPED_JOBS = [
    JOBS[0],
    {**job("rust-scoped-runtime-compiler", "2026-11-25T14:00:22Z",
           "2026-11-25T14:01:40Z"), "steps": [
               {"name": SCOPED_COMPILER_STEPS["rust-scoped-runtime-compiler"],
                "started_at": "2026-11-25T14:00:35Z",
                "completed_at": "2026-11-25T14:01:35Z", "conclusion": "success"},
           ]},
    {**job("rust-scoped-harness-compiler", "2026-11-25T14:00:23Z",
           "2026-11-25T14:01:35Z"), "steps": [
               {"name": SCOPED_COMPILER_STEPS["rust-scoped-harness-compiler"],
                "started_at": "2026-11-25T14:00:33Z",
                "completed_at": "2026-11-25T14:01:30Z", "conclusion": "success"},
           ]},
    scoped_job("acquisition_native_v2", "2026-11-25T14:01:42Z",
               "2026-11-25T14:01:50Z", "2026-11-25T14:01:58Z",
               "2026-11-25T14:02:01Z", "2026-11-25T14:02:10Z",
               "2026-11-25T14:02:12Z"),
    scoped_job("semantic_pure_native_v2", "2026-11-25T14:01:45Z",
               "2026-11-25T14:01:50Z", "2026-11-25T14:02:00Z",
               "2026-11-25T14:02:01Z", "2026-11-25T14:03:04Z",
               "2026-11-25T14:03:08Z"),
    JOBS[-1],
]


class CriticalPathEvidence(unittest.TestCase):
    def test_v3_native_policy_compile_is_not_artifact_publication(self) -> None:
        owner = "rust-e2e-v3-binaries"
        producer = job(owner, "2026-11-25T14:00:25Z", "2026-11-25T14:03:15Z",
                       step=COMPILER_STEPS[owner])
        first, second = producer["steps"]
        first["completed_at"] = "2026-11-25T14:01:35Z"
        second["started_at"] = "2026-11-25T14:01:36Z"
        second["completed_at"] = "2026-11-25T14:02:55Z"
        started, finished = observed_compiler_span(producer, owner)
        self.assertEqual((finished - started).total_seconds(), 150.0)
        self.assertEqual((timestamp(producer["completed_at"]) - finished).total_seconds(), 20.0)
        with self.assertRaisesRegex(ValueError, "missing successful source-verified step"):
            observed_compiler_span(dict(producer, steps=[first]), owner)
        with self.assertRaisesRegex(ValueError, "missing successful source-verified step"):
            observed_compiler_span(dict(producer, steps=[first, dict(second, conclusion="failure")]), owner)
        with self.assertRaisesRegex(ValueError, "started before the first compile"):
            observed_compiler_span(
                dict(producer, steps=[first, dict(second, started_at="2026-11-25T14:01:34Z")]),
                owner,
            )

    def test_every_canonical_full_runner_shard_has_exact_timing_evidence(self) -> None:
        from ci_impact import E2E_RUNNER_PARTITIONS
        expected = {f"{runner} ({shard})"
                    for runner, shards in E2E_RUNNER_PARTITIONS.items()
                    for shard in shards}
        self.assertEqual(expected, {display for display, _ in E2E_PATHS.values()})
        self.assertEqual(set(E2E_PATHS), set(LIVE_E2E_STEPS))
        for route, (display, producers) in E2E_PATHS.items():
            with self.subTest(route=route):
                compilers = [
                    job(owner, "2026-11-25T14:00:25Z", "2026-11-25T14:02:30Z",
                        step=COMPILER_STEPS[owner]) for owner in producers
                ]
                runner = job(display, "2026-11-25T14:02:32Z",
                             "2026-11-25T14:04:36Z", step=LIVE_E2E_STEPS[route])
                report = analyze(RUN, [JOBS[0], *compilers, runner], NOW)
                self.assertEqual(len(report["measured_paths"]), 1)
                path = report["measured_paths"][0]
                self.assertEqual(path["route"], route)
                self.assertEqual({row["owner"] for row in path["compiler_steps"]},
                                 set(producers))
                self.assertEqual(path["real_e2e_step_seconds"], 124.0)
                self.assertFalse(report["event_to_green_180_confirmed"])
                skipped = analyze(RUN, [JOBS[0], *compilers,
                                        dict(runner, conclusion="skipped")], NOW)
                self.assertEqual(skipped["measured_paths"], [])
                with self.assertRaisesRegex(ValueError, "successful prerequisite"):
                    analyze(RUN, [JOBS[0], *compilers[1:], runner], NOW)

    def test_scoped_native_matrix_shards_are_independently_measured(self) -> None:
        report = analyze(
            RUN, SCOPED_JOBS, NOW,
            expected_scoped_suites=["acquisition_native_v2", "semantic_pure_native_v2"],
        )
        self.assertTrue(report["scoped_native_selection_verified"])
        self.assertEqual(len(report["scoped_native_paths"]), 2)
        self.assertEqual(len(report["scoped_compiler_paths"]), 2)
        self.assertEqual(report["scoped_compiler_paths"][0]["cargo_and_attestation_step_seconds"], 60.0)
        acquired, semantic = report["scoped_native_paths"]
        self.assertEqual(acquired["runner_prepare_step_seconds"], 8.0)
        self.assertEqual(acquired["real_e2e_step_seconds"], 9.0)
        self.assertEqual(acquired["compiler_ready_seconds"], 91.0)
        self.assertEqual(acquired["compiler_to_runner_gap_seconds"], 2.0)
        self.assertEqual(acquired["event_to_e2e_finish_seconds"], 123.0)
        self.assertEqual(semantic["event_to_e2e_finish_seconds"], 179.0)
        self.assertTrue(report["observed_over_180_seconds"])
        self.assertFalse(report["observed_over_300_seconds"])
        self.assertIn("independent matrix runners", to_summary(report))
        self.assertIn("Both independent compiler producers", to_summary(report))
        self.assertIn("Physical E2E", to_summary(report))
        self.assertFalse(report["event_to_green_180_confirmed"])

    def test_scoped_native_selection_cannot_be_partially_observed(self) -> None:
        with self.assertRaisesRegex(ValueError, "differ from exact-SHA selection"):
            analyze(RUN, SCOPED_JOBS[:-2] + SCOPED_JOBS[-1:], NOW,
                    expected_scoped_suites=["acquisition_native_v2", "semantic_pure_native_v2"])
        with self.assertRaisesRegex(ValueError, "differ from exact-SHA selection"):
            analyze(RUN, SCOPED_JOBS, NOW, expected_scoped_suites=["acquisition_native_v2"])
        with self.assertRaisesRegex(ValueError, "invalid exact-SHA scoped"):
            analyze(RUN, SCOPED_JOBS, NOW,
                    expected_scoped_suites=["acquisition_native_v2", "acquisition_native_v2"])

    def test_scoped_native_failed_or_inverted_steps_never_measure_success(self) -> None:
        failed = [dict(row, conclusion="failure") if row["name"].endswith("(acquisition_native_v2)")
                  else row for row in SCOPED_JOBS]
        with self.assertRaisesRegex(ValueError, "did not succeed"):
            analyze(RUN, failed, NOW,
                    expected_scoped_suites=["acquisition_native_v2", "semantic_pure_native_v2"])
        invalid = [
            dict(row, steps=[dict(step, started_at="2026-11-25T14:01:57Z")
                             if step["name"] == SCOPED_E2E_LIVE_STEP else step
                             for step in row["steps"]])
            if row["name"].endswith("(acquisition_native_v2)") else row
            for row in SCOPED_JOBS
        ]
        with self.assertRaisesRegex(ValueError, "before runner setup finished"):
            analyze(RUN, invalid, NOW,
                    expected_scoped_suites=["acquisition_native_v2", "semantic_pure_native_v2"])

    def test_scoped_both_compilers_are_required_and_successful(self) -> None:
        suites = ["acquisition_native_v2", "semantic_pure_native_v2"]
        for producer in SCOPED_COMPILER_STEPS:
            with self.subTest(missing=producer):
                missing = [row for row in SCOPED_JOBS if row["name"] != producer]
                with self.assertRaisesRegex(ValueError, "successful compiler prerequisite"):
                    analyze(RUN, missing, NOW, expected_scoped_suites=suites)
            with self.subTest(failed=producer):
                failed = [dict(row, conclusion="failure") if row["name"] == producer
                          else row for row in SCOPED_JOBS]
                with self.assertRaisesRegex(ValueError, "successful compiler prerequisite"):
                    analyze(RUN, failed, NOW, expected_scoped_suites=suites)
            with self.subTest(missing_step=producer):
                missing_step = [dict(row, steps=[]) if row["name"] == producer
                                else row for row in SCOPED_JOBS]
                with self.assertRaisesRegex(ValueError, "missing successful source-verified step"):
                    analyze(RUN, missing_step, NOW, expected_scoped_suites=suites)

    def test_scoped_compilers_cannot_start_before_impact_or_end_after_consumers(self) -> None:
        suites = ["acquisition_native_v2", "semantic_pure_native_v2"]
        inverted_impact = [
            dict(row, started_at="2026-11-25T14:00:20Z")
            if row["name"] == "rust-scoped-runtime-compiler" else row
            for row in SCOPED_JOBS
        ]
        with self.assertRaisesRegex(ValueError, "started before successful impact"):
            analyze(RUN, inverted_impact, NOW, expected_scoped_suites=suites)
        inverted_consumer = [
            dict(row, started_at="2026-11-25T14:01:39Z")
            if row["name"].endswith("(acquisition_native_v2)") else row
            for row in SCOPED_JOBS
        ]
        with self.assertRaisesRegex(ValueError, "started before both successful compilers"):
            analyze(RUN, inverted_consumer, NOW, expected_scoped_suites=suites)

    def test_unselected_scoped_matrix_sentinel_never_claims_a_suite(self) -> None:
        for display in (
            "rust-scoped-native-e2e (not_applicable)",
            "rust-scoped-native-e2e ()",
            "rust-scoped-native-e2e ($" + "{{ matrix.suite }})",
        ):
            with self.subTest(display=display):
                skipped = job(display, "2026-11-25T14:00:22Z",
                              "2026-11-25T14:00:22Z", "skipped")
                report = analyze(RUN, [JOBS[0], skipped, JOBS[-1]], NOW,
                                 expected_scoped_suites=["not_applicable"])
                self.assertTrue(report["scoped_native_selection_verified"])
                self.assertTrue(report["scoped_native_skipped_not_applicable"])
                self.assertFalse(report["scoped_native_paths"])
                self.assertFalse(report["scoped_compiler_paths"])
                self.assertIn("did not execute a physical suite", to_summary(report))
                with self.assertRaisesRegex(ValueError, "unexpectedly executed"):
                    analyze(RUN, [JOBS[0], dict(skipped, conclusion="success"), JOBS[-1]], NOW,
                            expected_scoped_suites=["not_applicable"])
                with self.assertRaisesRegex(ValueError, "unselected scoped compiler unexpectedly executed"):
                    analyze(RUN, [JOBS[0], SCOPED_JOBS[1], skipped, JOBS[-1]], NOW,
                            expected_scoped_suites=["not_applicable"])
        for display in (
            "rust-scoped-native-e2e (not_applicable)",
            "rust-scoped-native-e2e ()",
        ):
            with self.subTest(unexpected=display):
                with self.assertRaisesRegex(ValueError, "differ from exact-SHA selection"):
                    analyze(RUN, [JOBS[0], job(display, "2026-11-25T14:00:22Z",
                                              "2026-11-25T14:00:22Z", "skipped"), JOBS[-1]], NOW,
                            expected_scoped_suites=[])
        with self.assertRaisesRegex(ValueError, "cannot accompany"):
            analyze(RUN, SCOPED_JOBS, NOW,
                    expected_scoped_suites=["not_applicable", "acquisition_native_v2"])

    def test_real_after_compiler_chain_and_no_false_sla(self) -> None:
        result = analyze(RUN, JOBS, NOW)
        self.assertEqual(result["observed_event_to_current_step_seconds"], 271.0)
        self.assertEqual(result["event_to_impact_start_seconds"], 1.0)
        self.assertEqual(result["impact_job_seconds"], 11.0)
        self.assertFalse(result["event_to_green_180_confirmed"])
        self.assertEqual(len(result["measured_paths"]), 1)
        path = result["measured_paths"][0]
        self.assertEqual(path["last_compiler"], "rust-e2e-legacy-binaries")
        self.assertEqual(path["compiler_ready_seconds"], 186.0)
        self.assertEqual(path["runner_gap_seconds"], 2.0)
        self.assertEqual(path["e2e_job_seconds"], 79.0)
        self.assertEqual(path["event_to_e2e_finish_seconds"], 267.0)
        self.assertEqual(path["real_e2e_step_seconds"], 79.0)
        self.assertEqual(path["compiler_steps"][1]["cargo_step_seconds"], 170.0)
        self.assertIn("not** an accepted ≤180s", to_summary(result))
        self.assertIn("Precise runner stages", to_summary(result))

    def test_pg_shards_measure_actual_independent_compiler_dependencies(self) -> None:
        producers = (
            "verify", "rust-e2e-pure-owners", "rust-e2e-effect-owners", "rust-e2e-pg-harness",
            "rust-e2e-v3-binaries", "rust-e2e-legacy-binaries",
        )
        jobs = [JOBS[0]] + [
            job(owner, "2026-11-25T14:00:25Z", "2026-11-25T14:02:30Z",
                step=COMPILER_STEPS[owner]) for owner in producers
        ]
        from ci_impact import PG_EFFECT_SHARDS, E2E_PG_LOCAL_SHARDS
        for shard in ("pg_temporal", *PG_EFFECT_SHARDS):
            route = shard.replace("_", "-")
            local = shard in E2E_PG_LOCAL_SHARDS
            expected = ("rust-e2e-pg-harness", "rust-e2e-v3-binaries") if local else producers
            owner = "rust-pg-local-e2e" if local else "rust-pg-e2e"
            runner = job(f"{owner} ({shard})", "2026-11-25T14:02:32Z",
                         "2026-11-25T14:04:36Z", step=LIVE_E2E_STEPS[route])
            report = analyze(RUN, jobs + [runner, JOBS[-1]], NOW)
            path = report["measured_paths"][0]
            self.assertEqual(route, path["route"])
            self.assertEqual(set(expected), {row["owner"] for row in path["compiler_steps"]})
            self.assertEqual(124.0, path["real_e2e_step_seconds"])
            self.assertFalse(report["event_to_green_180_confirmed"])
            for producer in expected:
                with self.subTest(route=route, missing=producer):
                    with self.assertRaisesRegex(ValueError, "successful prerequisite"):
                        analyze(RUN, [row for row in jobs if row["name"] != producer]
                                + [runner, JOBS[-1]], NOW)

    def test_both_compilers_are_independently_required(self) -> None:
        missing = [row for row in JOBS if row["name"] != "rust-e2e-legacy-binaries"]
        with self.assertRaisesRegex(ValueError, "successful prerequisite"):
            analyze(RUN, missing, NOW)

    def test_skip_is_not_success(self) -> None:
        skipped = [dict(row, conclusion="skipped") if row["name"] == "rust-e2e-legacy-binaries" else row
                   for row in JOBS]
        with self.assertRaisesRegex(ValueError, "successful prerequisite"):
            analyze(RUN, skipped, NOW)

    def test_cannot_invert_runner_dependency(self) -> None:
        invalid = [dict(row, started_at="2026-11-25T14:03:13Z")
                   if row["name"] == "rust-temporal-legacy-e2e (temporal_manual)" else row
                   for row in JOBS]
        with self.assertRaisesRegex(ValueError, "started before"):
            analyze(RUN, invalid, NOW)

    def test_missing_timezone_or_future_created_at_rejected(self) -> None:
        with self.assertRaises(ValueError):
            timestamp("2026-11-25T14:00:09")
        with self.assertRaisesRegex(ValueError, "future"):
            analyze(dict(RUN, created_at="2026-11-25T14:50:09Z"), JOBS, NOW)

    def test_non_pr_not_pretended_as_evidence(self) -> None:
        with self.assertRaisesRegex(ValueError, "PR-only"):
            analyze(dict(RUN, event="push"), JOBS, NOW)

    def test_missing_or_failed_live_step_cannot_claim_real_e2e_timing(self) -> None:
        missing = [dict(row, steps=[]) if row["name"].startswith("rust-temporal-legacy-e2e")
                   else row for row in JOBS]
        with self.assertRaisesRegex(ValueError, "missing successful source-verified step"):
            analyze(RUN, missing, NOW)
        wrong = [dict(row, steps=[dict(step, conclusion="failure") for step in row["steps"]])
                 if row["name"] == "rust-e2e-legacy-binaries" else row for row in JOBS]
        with self.assertRaisesRegex(ValueError, "missing successful source-verified step"):
            analyze(RUN, wrong, NOW)

    def test_job_run_and_attempt_provenance_fail_closed(self) -> None:
        with self.assertRaisesRegex(ValueError, "different workflow run"):
            analyze(RUN, [dict(row, run_id=666) if row["name"] == "impact" else row
                          for row in JOBS], NOW)
        with self.assertRaisesRegex(ValueError, "different workflow run attempt"):
            analyze(RUN, [dict(row, run_attempt=2) if row["name"] == "impact" else row
                          for row in JOBS], NOW, checkout_sha="f" * 40, expected_attempt=1)
        with self.assertRaisesRegex(ValueError, "unrelated source checkout"):
            analyze(RUN, [dict(row, head_sha="b" * 40) if row["name"] == "impact" else row
                          for row in JOBS], NOW, checkout_sha="f" * 40, expected_attempt=1)
        self.assertEqual(
            analyze(RUN, JOBS, NOW, checkout_sha="f" * 40, expected_attempt=1)["checkout_sha"],
            "f" * 40,
        )

    def test_source_bound_step_window_must_stay_inside_actual_job(self) -> None:
        invalid = [dict(row, steps=[dict(step, started_at="2026-11-25T14:00:15Z")
                                    for step in row["steps"]])
                   if row["name"] == "rust-e2e-legacy-binaries" else row for row in JOBS]
        with self.assertRaisesRegex(ValueError, "out-of-job timestamp"):
            analyze(RUN, invalid, NOW)

    def test_all_three_physical_runners_keep_every_compiler_and_real_step(self) -> None:
        complete = [
            *JOBS,
            job("rust-e2e-pure-owners", "2026-11-25T14:00:24Z",
                "2026-11-25T14:02:38Z", step=COMPILER_STEPS["rust-e2e-pure-owners"]),
            job("rust-e2e-effect-owners", "2026-11-25T14:00:24Z",
                "2026-11-25T14:02:38Z", step=COMPILER_STEPS["rust-e2e-effect-owners"]),
            job("rust-e2e-qdrant-temporal-harness", "2026-11-25T14:00:22Z",
                "2026-11-25T14:02:30Z", step=COMPILER_STEPS["rust-e2e-qdrant-temporal-harness"]),
            job("rust-e2e-qdrant-effects-binaries", "2026-11-25T14:00:23Z",
                "2026-11-25T14:02:35Z", step=COMPILER_STEPS["rust-e2e-qdrant-effects-binaries"]),
            job("rust-e2e-v3-binaries", "2026-11-25T14:00:25Z",
                "2026-11-25T14:02:33Z", step=COMPILER_STEPS["rust-e2e-v3-binaries"]),
            job("rust-qdrant-temporal-legacy-e2e (temporal_qdrant)", "2026-11-25T14:03:20Z",
                "2026-11-25T14:04:20Z", step=LIVE_E2E_STEPS["native-qdrant"]),
            job("rust-e2e-outbox-harness", "2026-11-25T14:00:22Z",
                "2026-11-25T14:02:31Z", step=COMPILER_STEPS["rust-e2e-outbox-harness"]),
            job("rust-outbox-e2e (outbox)", "2026-11-25T14:03:20Z",
                "2026-11-25T14:04:15Z", step=LIVE_E2E_STEPS["outbox"]),
        ]
        report = analyze(RUN, complete, NOW, checkout_sha="f" * 40, expected_attempt=1)
        routes = {path["route"]: path for path in report["measured_paths"]}
        self.assertEqual(set(routes), {"manual-temporal", "native-qdrant", "outbox"})
        self.assertEqual(len(routes["native-qdrant"]["compiler_steps"]), 3)
        self.assertNotIn("architecture-and-rust",
                         {row["owner"] for row in routes["native-qdrant"]["compiler_steps"]})
        self.assertEqual(routes["native-qdrant"]["last_compiler"],
                         "rust-e2e-legacy-binaries")
        self.assertEqual(routes["outbox"]["last_compiler"], "rust-e2e-legacy-binaries")
        self.assertFalse(report["event_to_green_180_confirmed"])

    def test_modern_temporal_shard_does_not_wait_for_legacy_compiler(self) -> None:
        modern_jobs = [JOBS[0]] + [
            job(owner, "2026-11-25T14:00:24Z", "2026-11-25T14:02:35Z",
                step=COMPILER_STEPS[owner])
            for owner in (
                "rust-e2e-pure-owners", "rust-e2e-effect-owners", "rust-e2e-qdrant-temporal-harness",
                "rust-e2e-qdrant-effects-binaries", "rust-e2e-v3-binaries",
            )
        ] + [job("rust-qdrant-temporal-e2e (temporal_mixed_v7)",
                 "2026-11-25T14:02:40Z", "2026-11-25T14:03:20Z",
                 step=LIVE_E2E_STEPS["native-mixed-v7"])]
        report = analyze(RUN, modern_jobs, NOW)
        route = next(path for path in report["measured_paths"]
                     if path["route"] == "native-mixed-v7")
        self.assertEqual(len(route["compiler_steps"]), 5)
        self.assertNotEqual(route["last_compiler"], "rust-e2e-legacy-binaries")


if __name__ == "__main__":
    unittest.main()
