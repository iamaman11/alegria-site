#!/usr/bin/env python3
"""Execute the exact-source Cargo plan from the shared local/CI impact model.

This is a runner, not a second impact planner. It consumes the single
`ci_impact.py` report and calls `dev_rust_feedback.commands_for_report`.
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
import re
import shutil
import subprocess
import threading
import time
from pathlib import Path
from typing import Mapping

from cargo_feedback import run_cargo
from check_site_architect_action_matrix import MATRIX
from ci_impact import (
    ROOT, SUITE_OWNERS, WORKSPACE, E2E_ARCH_SHARDS, E2E_VERIFY_SHARDS, E2E_SHARD_RUNS,
    PG_EFFECT_SHARDS, PG_EFFECT_TEST_NAMES,
    e2e_shard_commands_for_report,
    scoped_native_e2e_routes_for_report,
    suite_commands_by_ci_job, suite_environment_for_report,
)
from dev_rust_feedback import commands_for_report
from rust_ci_artifacts import package as package_ci_artifact


FULL_WORKSPACE_UNIT_TEST = ["cargo", "test", "--workspace", "--locked"]
VERIFY_E2E_COMMAND_PREFIX = (
    "cargo", "test", "-p", "integration_harness", "--features", "e2e", "--lib",
)
PG_E2E_PACKAGE = "integration_pg_v3_e2e"
PG_E2E_COMMAND_PREFIX = (
    "cargo", "test", "-p", PG_E2E_PACKAGE, "--features", "e2e", "--lib",
)
OUTBOX_E2E_PACKAGE = "integration_outbox_e2e"
OUTBOX_E2E_COMMAND_PREFIX = (
    "cargo", "test", "-p", OUTBOX_E2E_PACKAGE, "--features", "e2e", "--lib",
)
GRAPH_E2E_PACKAGE = "integration_graph_e2e"
QDRANT_E2E_PACKAGE = "integration_qdrant_e2e"
QDRANT_TEMPORAL_E2E_PACKAGE = "integration_qdrant_temporal_e2e"
TEMPORAL_E2E_PACKAGE = "integration_temporal_e2e"
PG_APP_E2E_PACKAGE = "integration_pg_app_e2e"
NEW_E2E_PACKAGE_PREFIXES = tuple(
    ("cargo", "test", "-p", package, "--features", "e2e", "--lib")
    for package in (GRAPH_E2E_PACKAGE, QDRANT_E2E_PACKAGE, QDRANT_TEMPORAL_E2E_PACKAGE,
                    TEMPORAL_E2E_PACKAGE, PG_APP_E2E_PACKAGE)
)
E2E_COMMAND_PREFIXES = (
    VERIFY_E2E_COMMAND_PREFIX, PG_E2E_COMMAND_PREFIX, OUTBOX_E2E_COMMAND_PREFIX,
) + NEW_E2E_PACKAGE_PREFIXES
VERIFY_E2E_COMMAND_SUFFIX = ("--locked", "--", "--nocapture")
E2E_COMPILE = [
    *VERIFY_E2E_COMMAND_PREFIX, "--locked", "--no-run",
]
PG_E2E_COMPILE = [*PG_E2E_COMMAND_PREFIX, "--locked", "--no-run"]
OUTBOX_E2E_COMPILE = [*OUTBOX_E2E_COMMAND_PREFIX, "--locked", "--no-run"]
NEW_E2E_COMPILES = {
    package: [*prefix, "--locked", "--no-run"]
    for package, prefix in zip(
        (GRAPH_E2E_PACKAGE, QDRANT_E2E_PACKAGE, QDRANT_TEMPORAL_E2E_PACKAGE,
         TEMPORAL_E2E_PACKAGE, PG_APP_E2E_PACKAGE),
        NEW_E2E_PACKAGE_PREFIXES,
    )
}
NEW_E2E_ARTIFACT_OWNERS = {
    "graph_harness": GRAPH_E2E_PACKAGE,
    "qdrant_harness": QDRANT_E2E_PACKAGE,
    "qdrant_temporal_harness": QDRANT_TEMPORAL_E2E_PACKAGE,
    "temporal_harness": TEMPORAL_E2E_PACKAGE,
    "pg_app_harness": PG_APP_E2E_PACKAGE,
}
EXACT_EXECUTABLE_NAMES = {
    "integration_harness": "integration_harness-ci-exact",
    "infrastructure": "infrastructure-ci-exact",
    PG_E2E_PACKAGE: "integration_pg_v3_e2e-ci-exact",
    OUTBOX_E2E_PACKAGE: "integration_outbox_e2e-ci-exact",
    GRAPH_E2E_PACKAGE: "integration_graph_e2e-ci-exact",
    QDRANT_E2E_PACKAGE: "integration_qdrant_e2e-ci-exact",
    QDRANT_TEMPORAL_E2E_PACKAGE: "integration_qdrant_temporal_e2e-ci-exact",
    TEMPORAL_E2E_PACKAGE: "integration_temporal_e2e-ci-exact",
    PG_APP_E2E_PACKAGE: "integration_pg_app_e2e-ci-exact",
}
RUNTIME_SUFFIX = ".exe" if os.name == "nt" else ""
E2E_MAX_PROCESSES = 2
TEST_RESULT_COUNT = re.compile(r"test result: ok\. (\d+) passed;")
GATE_A_MARKER = re.compile(
    r"CI_GATE_A_OPERATION=([a-z][a-z0-9._]*@[1-9][0-9]*) evidence=([a-z][a-z0-9_]*)"
)
GATE_A_POSITIVE_PURE = "one_node_typed_result_child_readback_both_replays"
GATE_A_NEGATIVE_PURE = "invalid_input_validate_only_no_execution"
GATE_A_EVIDENCE_KINDS = frozenset({
    GATE_A_POSITIVE_PURE, GATE_A_NEGATIVE_PURE,
    "one_node_typed_result_child_readback",
    "composed_child_history_result_readback",
    "typed_owner_diagnostic_readback",
    "signed_get_run_typed_refusal",
    "sql_policy_fixture_no_temporal",
    "execution_replay_after_typed_fixture_checks",
    "native_effect_refused_execution_replay",
    "sql_receipt_readback_and_execution_replay",
    "native_read_scope_and_execution_replay",
    "unadmitted_no_effect_execution_replay",
    "forged_capture_no_receipt_execution_replay",
    "stub_fixture_sql_child_readback_restart",
    "stub_ambiguous_post_no_second_effect",
    "paid_budget_denial_no_provider_call",
    "paid_budget_denial_native_history_both_replays_no_provider_call",
    "real_paid_demand_sql_page_both_replays",
    "sql_fixture_snapshot_receipt_idempotency_no_temporal",
    "forged_discovery_no_receipt_execution_replay",
    "stub_discovery_validate_only_denied_replay",
    "validate_only_readback_and_replay",
    "public_https_native_child_sql_receipt_both_replays",
    "public_https_browser_mediated_sql_child_both_replays",
    "native_dynamic_browser_sql_child_both_replays",
    "public_https_browser_dynamic_sql_child_both_replays",
    "verified_archive_registration_sql_receipt_both_replays",
    "real_paid_native_sql_child_both_replays",
    "paid_discovery_native_snapshot_sql_child_both_replays",
    "real_paid_vector_sql_child_both_replays",
    "admitted_vector_transport_refused_no_send_both_replays",
    "admitted_delivery_unavailable_no_external_attempt_both_replays",
    "native_core_sql_files_loopback_http_no_temporal",
    "native_immutable_release_cloudflare_preflight_only",
    "pg_evidence_quote_response_fixture_no_provider",
    "pg_exact_admission_reservation_revoked_evidence_no_send",
    "admitted_editorial_transport_refused_no_send_both_replays",
    "real_paid_editorial_sql_child_both_replays",
})
# The existing native test suites each run a distinct set of positive and
# negative fixtures. Count the paired observations, not the number of Rust
# test functions or a successful group marker. The SEO suite additionally
# exercises one internal helper that is intentionally outside the canonical action matrix.
# These pure suites cover every public contract in their subject owner files.
# The matrix is authoritative; adding another operation must not require
# editing a second hard-coded total.
GATE_A_PURE_SUITE_PATHS = {
    "semantic_pure_native_v2": {
        "app/rust/crates/seo_domain/src/extraction/operations.rs",
        "app/rust/crates/seo_domain/src/extraction/signal_owner_operations.rs",
        "app/rust/crates/seo_domain/src/knowledge_operations.rs",
        "app/rust/crates/truth_domain/src/peer_clustering.rs",
    },
    "seo_steps_native_v2": {
        "app/rust/crates/seo_steps/src/owner_pure_operations/procedural.rs",
        "app/rust/crates/seo_steps/src/owner_pure_operations/search_demand.rs",
        "app/rust/crates/seo_steps/src/owner_pure_operations/planning.rs",
        "app/rust/crates/seo_steps/src/owner_pure_operations/editorial.rs",
        "app/rust/crates/editorial_core/src/owner_pure_operations.rs",
        "app/rust/crates/editorial_core/src/design_spec.rs",
        "app/rust/crates/planning_contracts/src/reconcile.rs",
        "app/rust/crates/planning_contracts/src/author.rs",
        "app/rust/crates/seo_steps/src/publishing_operations.rs",
        "app/rust/crates/seo_steps/src/quality_audit.rs",
        "app/rust/crates/seo_steps/src/monitoring_series.rs",
    },
    "acquisition_native_v2": {
        "app/rust/crates/acquisition/src/operations.rs",
        "app/rust/crates/acquisition/src/source_version_comparison.rs",
    },
    "truth_native_v2": {
        "app/rust/crates/truth_domain/src/operations.rs",
        "app/rust/crates/truth_domain/src/knowledge_operations.rs",
        "app/rust/crates/truth_domain/src/knowledge_review.rs",
    },
}
GATE_A_INTERNAL_OPERATIONS = frozenset({"seo_steps.prepare_opportunity_input@1"})


def parse_gate_a_markers(marker_lines: list[str], canonical: set[str]) -> dict[str, set[str]]:
    observations: dict[str, set[str]] = {}
    for line in marker_lines:
        match = GATE_A_MARKER.fullmatch(line.rstrip("\r\n"))
        if match is None:
            raise ValueError("invalid bounded Gate A evidence marker")
        operation, evidence = match.groups()
        if operation not in canonical and operation not in GATE_A_INTERNAL_OPERATIONS:
            raise ValueError(f"Gate A observation has unknown operation: {operation}")
        if evidence not in GATE_A_EVIDENCE_KINDS:
            raise ValueError(f"Gate A observation has unknown evidence kind: {evidence}")
        observations.setdefault(operation, set()).add(evidence)
    return observations


def gate_a_fixture_observations(
    suite: str, marker_lines: list[str], *, successful: bool,
) -> dict:
    """Bounded, per-operation CI observations, never deployed/live acceptance.

    Only completed exact test processes can contribute passing observations.
    A failed process may retain diagnostic records but cannot confer coverage.
    The canonical matrix owns the operation IDs, not this feedback runner.
    """
    if not marker_lines and suite not in GATE_A_PURE_SUITE_PATHS:
        return {"status": "not_observed", "operations": []}
    matrix = json.loads(MATRIX.read_text(encoding="utf-8"))
    canonical = set(matrix["declared_rust_contracts"])
    if canonical & GATE_A_INTERNAL_OPERATIONS:
        raise ValueError("Gate A internal operation is now part of the canonical matrix")
    observations = parse_gate_a_markers(marker_lines, canonical)
    required_paths = GATE_A_PURE_SUITE_PATHS.get(suite)
    expected = None
    produced_only = set()
    if required_paths is not None:
        expected = {
            op for op, path in matrix["declared_rust_contracts"].items()
            if path in required_paths
        }
        if suite == "semantic_pure_native_v2":
            # The similarity file defines one pure peer operation, a
            # Qdrant matrix effect and a PostgreSQL matrix reader.
            peer = "knowledge.vector_similarity.analyze@1"
            if matrix["declared_rust_contracts"].get(peer) != "app/rust/crates/truth_domain/src/vector_similarity.rs":
                raise ValueError("Gate A pure peer similarity contract missing")
            expected.add(peer)
        if suite == "seo_steps_native_v2":
            # The CMS file contains both pure and effect contracts. Only its
            # pure decision check belongs in this suite; the other contracts
            # are independently tested by the PostgreSQL owner.
            review = "cms.review.decision.check@1"
            if matrix["declared_rust_contracts"].get(review) != "app/rust/crates/editorial_core/src/cms_review_contracts.rs":
                raise ValueError("Gate A CMS decision check contract missing")
            expected.add(review)
            expected.update(GATE_A_INTERNAL_OPERATIONS)
            # These contracts accept only a server-attested Produced input.
            # Independent refusal is mandatory here; positive composition
            # evidence belongs to the provider/owner integration suite.
            produced_only = {
                op for op, path in matrix["declared_rust_contracts"].items()
                if path in {
                    "app/rust/crates/seo_steps/src/monitoring_projection.rs",
                    "app/rust/crates/seo_steps/src/monitoring_projection/reports.rs",
                }
            }
            if not produced_only or produced_only & expected:
                raise ValueError("Gate A SEO projection contract partition invalid")
        if not expected:
            raise ValueError(f"Gate A pure suite has no canonical contracts: {suite}")
    required = len(expected) if expected is not None else None
    if successful and required is not None:
        positive = {op for op, evidence in observations.items() if GATE_A_POSITIVE_PURE in evidence}
        negative = {op for op, evidence in observations.items() if GATE_A_NEGATIVE_PURE in evidence}
        expected_negative = expected | produced_only
        replayed = {op for op, evidence in observations.items()
                    if "validate_only_readback_and_replay" in evidence}
        diagnosed = {op for op, evidence in observations.items()
                     if "typed_owner_diagnostic_readback" in evidence}
        if (positive != expected or negative != expected_negative
                or not produced_only <= replayed or not produced_only <= diagnosed):
            raise ValueError(
                f"Gate A pure evidence incomplete: {suite} positive={len(positive)} "
                f"negative={len(negative)} required={required} "
                f"without_positive={sorted(expected - positive)} "
                f"without_negative={sorted(expected_negative - negative)} "
                f"unexpected_positive={sorted(positive - expected)} "
                f"unexpected_negative={sorted(negative - expected_negative)} "
                f"projection_without_replay={sorted(produced_only - replayed)} "
                f"projection_without_diagnostic={sorted(produced_only - diagnosed)}"
            )
    return {
        "status": "passed_fixture_suite" if successful else "failed_suite_diagnostic_only",
        "operations": [
            {
                "operation": op,
                "in_canonical_matrix": op in canonical,
                "evidence": sorted(evidence),
                "live_acceptance": False,
            }
            for op, evidence in sorted(observations.items())
        ],
    }


def public_web_acceptance_observations(marker_lines: list[str]) -> dict:
    """Check only explicit public success proofs, retaining all refusal diagnostics."""
    report = gate_a_fixture_observations("pg_effect_v3", marker_lines, successful=True)
    observed = {row["operation"]: set(row["evidence"]) for row in report["operations"]}
    report["public_operations"] = sorted(verified_public_web_operations(observed))
    return report


def verified_public_web_operations(observed: dict[str, set[str]]) -> set[str]:
    public = "public_https_native_child_sql_receipt_both_replays"
    registration = "verified_archive_registration_sql_receipt_both_replays"
    expected = {
        "web.public_page.fetch@1": public,
        "web.public_pdf.fetch@1": public,
        "web.site.crawl@1": public,
        "web.site.crawl@2": public,
        "monitoring.availability.observe@2": public,
        "evidence.raw_source.register@1": registration,
    }
    proofs = {
        (operation, kind)
        for operation, kinds in observed.items()
        for kind in kinds & {public, registration}
    }
    if proofs != set(expected.items()):
        raise ValueError("missing or unexpected real public Web acceptance proof")
    for operation, proof in expected.items():
        required = {proof, "one_node_typed_result_child_readback", "validate_only_readback_and_replay"}
        if not required <= observed[operation]:
            raise ValueError(f"incomplete real public Web acceptance proof: {operation}")
    return set(expected)


def cargo_commands_for_ci(
    report: dict, *, delegate_workspace_unit_tests_to_verify: bool,
) -> tuple[list[list[str]], bool]:
    """Run all scoped tests here; delegate only full workspace tests to the gated verify job.

    The impact planner already owns the suite and Cargo package selection.
    This runner may move the single full-workspace test command to the
    existing parallel CI owner, but may not drop any narrower Cargo command.
    """
    commands = commands_for_report(report, check_only=False)
    if not delegate_workspace_unit_tests_to_verify or report.get("analysis") != "full":
        return commands, False

    owners = report.get("selected_ci_jobs")
    if (
        commands != [FULL_WORKSPACE_UNIT_TEST]
        or not isinstance(owners, list)
        or not all(isinstance(owner, str) for owner in owners)
        or not {"verify", "architecture-and-rust"}.issubset(owners)
    ):
        raise ValueError("full workspace unit test delegation requires both selected CI owners")
    return [], True


def scoped_suite_for_ci(report: dict, name: str) -> tuple[str, list[str]]:
    """Resolve one selected suite from a non-full exact-source impact plan.

    The matrix variable is only a selector into the immutable suite registry.
    It cannot supply test filters, preparation commands or runtime parameters.
    """
    scope = report.get("analysis")
    if scope not in ("none", "scoped") or report.get("scope", scope) != scope:
        raise ValueError("individual native suite requires exact-source non-full impact")
    if not isinstance(name, str) or name not in SUITE_OWNERS:
        raise ValueError("unknown scoped native E2E suite")
    assignments = suite_commands_by_ci_job(report)["architecture-and-rust"]
    matches = [(suite, command) for suite, command in assignments if suite == name]
    if len(matches) != 1:
        raise ValueError(f"scoped native suite was not selected by source impact: {name}")
    return matches[0]


def scoped_suite_expected_test_count(name: str, command: list[str]) -> int:
    """Keep scoped runs on the same immutable test coverage as full CI shards."""
    selected_filter = exact_verify_e2e_filter(command)
    filters = [
        (filter_, count)
        for specs in E2E_SHARD_RUNS.values()
        for suite, filter_, count in specs
        if suite == name
    ]
    if (not filters or len(filters) != len({filter_ for filter_, _ in filters})
            or any(not filter_.startswith(selected_filter)
                   or type(count) is not int or count <= 0 for filter_, count in filters)):
        raise ValueError(f"scoped native suite lacks exact full-E2E test coverage: {name}")
    return sum(count for _, count in filters)


def require_clean_truth_filter_environment(
    name: str, *, environment: Mapping[str, str] = os.environ,
) -> None:
    if name == "truth_certification" and (
        "TRUTH_CERT_FIXTURE_IDS" in environment or "TRUTH_CERT_LIMIT" in environment
    ):
        raise ValueError("externally supplied Truth fixture filters cannot shrink exact-source CI")


def selected_preparations(
    integration_commands: list[tuple[str, list[str]]],
) -> list[tuple[str, tuple[str, ...], bool]]:
    """Order selected binary builds before E2E changes the Cargo feature graph.

    The impact planner owns the suite selection and its exact commands. Build
    each selected runtime binary command once, even if several suites share it;
    do not build workers at all when no owner selected their preparation.
    """
    prepared: set[tuple[str, ...]] = set()
    schedule: list[tuple[str, tuple[str, ...], bool]] = []
    for name, _ in integration_commands:
        require_clean_truth_filter_environment(name)
        preparation = SUITE_OWNERS[name].get("prepare")
        if preparation:
            reused = preparation in prepared
            schedule.append((name, preparation, reused))
            prepared.add(preparation)
    return schedule


def suite_runtime_environment(report: dict, name: str, *, shard: str | None = None) -> dict[str, str]:
    """Preserve all exact-source suite overrides for Cargo and precompiled runs."""
    owner = SUITE_OWNERS[name]
    target = Path(os.environ.get("CARGO_TARGET_DIR", WORKSPACE / "target"))
    if not target.is_absolute():
        target = WORKSPACE / target
    runtime_env = suite_environment_for_report(report, name)
    if name == "truth_certification":
        print("CI_SUITE_FIXTURE_IDS=" + runtime_env.get("TRUTH_CERT_FIXTURE_IDS", "ALL"), flush=True)
    binaries = owner.get("runtime_binaries", {})
    if shard == "pg_effect_admission":
        if name != "pg_effect_v3" or report.get("analysis") != "full":
            raise ValueError("independent PG admission runtime requires exact full shard")
        # These four admission/privilege tests use SQL and the native PG
        # operator CLI only, not a parent or provider executable.
        binaries = {"INTEGRATION_PG_EFFECT_WORKER_BIN":
                    binaries["INTEGRATION_PG_EFFECT_WORKER_BIN"]}
    if name == "pg_effect_v3" and shard is not None and shard not in {"pg_effect_cms_planning", "pg_effect_site_plan", "pg_effect_site_workspace", "pg_effect_sources"}:
        # CMS, site plan and mixed-source planning compose the independent SEO owner.
        binaries = {key: binary for key, binary in binaries.items()
                    if key != "INTEGRATION_SEO_STEPS_PURE_OWNER_BIN"}
    for variable, binary in binaries.items():
        path = target / "debug" / (binary + RUNTIME_SUFFIX)
        if not path.is_file() or not os.access(path, os.X_OK):
            raise FileNotFoundError(f"selected suite {name} lacks prebuilt runtime binary: {path}")
        runtime_env[variable] = str(path)
        print(f"CI_SUITE_PREBUILT={name} {variable}={path}", flush=True)
    return runtime_env


def stage_selected_runtime_binaries(name: str) -> None:
    """Keep feature-distinct Cargo builds separate for scoped developer runs.

    The suite registry alone can authorize a known executable alias after its
    exact Cargo preparation. CI's full E2E path uses SHA-bound binary artifacts
    instead, never this local staging shortcut.
    """
    target = Path(os.environ.get("CARGO_TARGET_DIR", WORKSPACE / "target"))
    if not target.is_absolute():
        target = WORKSPACE / target
    for alias, compiled_name in SUITE_OWNERS[name].get("stage_binaries", {}).items():
        if not all(re.fullmatch(r"[A-Za-z0-9_-]+", part) for part in (alias, compiled_name)):
            raise ValueError(f"invalid typed runtime staging name for {name}")
        source = target / "debug" / (compiled_name + RUNTIME_SUFFIX)
        staged = target / "debug" / (alias + RUNTIME_SUFFIX)
        if (not source.is_file() or source.is_symlink() or not os.access(source, os.X_OK)
                or staged.is_symlink()):
            raise RuntimeError(f"suite {name} lacks trusted feature-built executable: {source}")
        shutil.copyfile(source, staged)
        staged.chmod(0o755)
        if staged.stat().st_size != source.stat().st_size:
            raise RuntimeError(f"suite {name} staged a truncated binary: {staged}")
        print(f"CI_SUITE_RUNTIME_STAGED={name} alias={alias} source={compiled_name}", flush=True)


def exact_verify_e2e_filter(command: list[str]) -> str:
    """Only replace the transport of a known immutable Cargo test invocation.

    The suite owner still chooses and validates its filter. Any future Cargo
    command shape change must be reviewed before enabling direct execution.
    """
    if (len(command) != 11
            or tuple(command[:7]) not in E2E_COMMAND_PREFIXES
            or tuple(command[8:]) != VERIFY_E2E_COMMAND_SUFFIX
            or not command[7] or command[7].startswith("-")):
        raise ValueError(f"parallel E2E requires an exact, locked owner-package filter: {command}")
    return command[7]


def e2e_package_for_command(command: list[str]) -> str:
    exact_verify_e2e_filter(command)
    return command[3]


def exact_e2e_executable(package: str) -> Path:
    if package not in EXACT_EXECUTABLE_NAMES:
        raise ValueError(f"unsupported exact-source E2E owner package {package}")
    return WORKSPACE / "target/debug/deps" / EXACT_EXECUTABLE_NAMES[package]


def precompiled_verify_executable(
    measurement: dict, *, package: str = "integration_harness",
) -> Path:
    """Bind execution to the actual Cargo-produced test artifact, not a glob."""
    if package not in EXACT_EXECUTABLE_NAMES:
        raise ValueError(f"unsupported E2E package {package}")
    paths = [row["path"] for row in measurement.get("test_executables", [])
             if row.get("target") == package]
    if len(paths) != 1:
        raise RuntimeError(f"expected one compiled {package} lib test executable, found {len(paths)}")
    target = Path(os.environ.get("CARGO_TARGET_DIR", WORKSPACE / "target"))
    if not target.is_absolute():
        target = WORKSPACE / target
    executable = Path(paths[0])
    if not executable.is_absolute():
        executable = WORKSPACE / executable
    executable = executable.resolve()
    # Cargo can emit the test binary either in debug/deps or in the package's
    # hashed build output (observed in the real CI E2E logs). Never accept a
    # binary under an unrelated crate, target directory or symlink escape.
    debug = target.resolve() / "debug"
    normal = (
        executable.is_relative_to(debug / "deps")
        and executable.name.startswith(package + "-")
    )
    build_root = debug / "build" / package
    special = False
    if executable.is_relative_to(build_root):
        parts = executable.relative_to(build_root).parts
        special = (
            len(parts) == 3
            and re.fullmatch(r"[0-9a-f]{16}", parts[0]) is not None
            and parts[1] == "out"
            and parts[2].startswith(package + "-")
        )
    if (not (normal or special) or not executable.is_file()
            or not os.access(executable, os.X_OK)):
        raise RuntimeError(f"Cargo returned an unusable {package} test binary: {executable}")
    return executable


def run_precompiled_e2e_suite(
    name: str, command: list[str], executable: Path,
    runtime_env: Mapping[str, str], output_lock: threading.Lock,
    *, test_filter: str | None = None, expected_tests: int | None = None,
    exact_test_filters: tuple[str, ...] | None = None,
) -> dict:
    """Execute one already-selected test filter in its own process/env scope."""
    selected_filter = exact_verify_e2e_filter(command)
    if test_filter is None:
        test_filter = selected_filter
    elif (not isinstance(test_filter, str) or not test_filter.startswith(selected_filter)
          or test_filter.startswith("-") or not test_filter):
        raise ValueError(f"shard filter must narrow its selected source suite: {test_filter!r}")
    if expected_tests is not None and (type(expected_tests) is not int or expected_tests <= 0):
        raise ValueError("shard must require a positive exact test count")
    executed = [str(executable), test_filter, "--nocapture"]
    if exact_test_filters is not None:
        if (name != "pg_effect_v3" or selected_filter != "pg_v3_"
                or test_filter != selected_filter or exact_test_filters not in PG_EFFECT_SHARDS.values()
                or expected_tests != len(exact_test_filters)):
            raise ValueError("PG grouped execution must use one complete registry-owned exact test group")
        executed = [str(executable), "--exact", "--nocapture",
                    *(f"tests::{test}" for test in exact_test_filters)]
    environment = {**os.environ, **runtime_env}
    # Cargo usually appends target/debug/deps to the dynamic-loader path.
    # Reproduce that execution contract for the already compiled test binary.
    dependency_dir = str(executable.parent)
    previous = environment.get("LD_LIBRARY_PATH")
    environment["LD_LIBRARY_PATH"] = dependency_dir + (os.pathsep + previous if previous else "")
    if exact_test_filters is not None:
        # Prove the compiled harness has exactly the same complete inventory
        # as the source-reviewed partition, before executing the selected group.
        inventory = subprocess.check_output(
            [str(executable), selected_filter, "--list"], cwd=WORKSPACE,
            env=environment, text=True, timeout=30,
        )
        observed = {line.removesuffix(": test") for line in inventory.splitlines()
                    if line.endswith(": test")}
        required = {f"tests::{test}" for test in PG_EFFECT_TEST_NAMES}
        if observed != required:
            raise RuntimeError(f"PG compiled test inventory drift: missing={sorted(required - observed)} "
                               f"extra={sorted(observed - required)}")
        print(f"CI_PG_TEST_INVENTORY=PASS tests={len(required)}", flush=True)
    start = time.monotonic()
    matched_count = 0
    gate_a_markers: list[str] = []
    process = subprocess.Popen(
        executed, cwd=WORKSPACE, env=environment, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, text=True, errors="replace", bufsize=1,
    )
    assert process.stdout is not None
    for line in process.stdout:
        match = TEST_RESULT_COUNT.search(line)
        if match:
            matched_count = int(match.group(1))
        if line.startswith("CI_GATE_A_OPERATION="):
            gate_a_markers.append(line)
        with output_lock:
            print(f"[{name}] {line}", end="", flush=True)
    exit_code = process.wait()
    successful = (exit_code == 0 and matched_count > 0
                  and (expected_tests is None or matched_count == expected_tests))
    gate_a = gate_a_fixture_observations(name, gate_a_markers, successful=successful)
    measurement = {
        "command": executed,
        "selected_cargo_command": command,
        "runner": "precompiled-e2e-test-process",
        "suite": name,
        "exit_code": exit_code,
        "matched_tests": matched_count,
        "required_exact_tests": expected_tests,
        "exact_test_filters": list(exact_test_filters) if exact_test_filters is not None else None,
        "gate_a_fixture_observations": gate_a,
        "elapsed_seconds": round(time.monotonic() - start, 3),
        "compiler_seconds": None,
        "post_compiler_seconds": None,
        "rebuilt_workspace_targets": [],
        "fresh_workspace_targets": [],
        "artifact_evidence": "unavailable",
    }
    with output_lock:
        print("CARGO_FEEDBACK_JSON=" + json.dumps(measurement, sort_keys=True), flush=True)
    if exit_code or matched_count == 0 or (expected_tests is not None and matched_count != expected_tests):
        raise RuntimeError(
            f"E2E suite {name} failed (exit={exit_code}, matched_tests={matched_count}, "
            f"expected_tests={expected_tests})"
        )
    return measurement


def run_exact_precompiled_e2e_shard(
    report: dict, shard: str, *, suite_job: str, prebuilt_executable: Path,
    prebuilt_pg_executable: Path | None = None,
    prebuilt_outbox_executable: Path | None = None,
    extra_prebuilt_executables: Mapping[str, Path | None] | None = None,
) -> list[dict]:
    """Execute one nonempty, registry-owned E2E shard on its *own* CI runner.

    The planner is the single source of suite selection and exact test-filter
    assignments. A shard is intentionally process-serial; separate GitHub
    runners, not contending Docker containers, provide parallelism. Empty or
    narrowed fragments never produce an artificial successful E2E result.
    """
    if report.get("analysis") != "full":
        raise ValueError("sharded precompiled E2E requires exact-source full CI")
    plan = e2e_shard_commands_for_report(report)
    if shard not in plan:
        raise ValueError(f"unrecognized immutable E2E shard {shard!r}")
    selected = plan[shard]
    if not selected:
        raise ValueError(f"scheduled E2E shard {shard!r} has no selected real test filters")
    if suite_job not in ("architecture-and-rust", "verify"):
        raise ValueError("unknown sharded E2E owner")
    owner_commands = dict(suite_commands_by_ci_job(report)[suite_job])
    filters: set[str] = set()
    for name, command, filter_, count in selected:
        if (name not in owner_commands or command != owner_commands[name]
                or command != list(SUITE_OWNERS[name]["command"])):
            raise ValueError(f"shard {shard} selected a non-owner or rewritten Cargo command: {name}")
        source_filter = exact_verify_e2e_filter(command)
        if (not isinstance(filter_, str) or not filter_.startswith(source_filter)
                or filter_ in filters or type(count) is not int or count <= 0):
            raise ValueError(f"shard {shard} has an invalid or duplicate real test filter: {filter_!r}")
        filters.add(filter_)

    executables = {
        "integration_harness": prebuilt_executable,
        PG_E2E_PACKAGE: prebuilt_pg_executable,
        OUTBOX_E2E_PACKAGE: prebuilt_outbox_executable,
    }
    if extra_prebuilt_executables:
        if not set(extra_prebuilt_executables) <= set(NEW_E2E_ARTIFACT_OWNERS.values()):
            raise ValueError("unrecognized additional physical E2E owner")
        executables.update(extra_prebuilt_executables)
    for name, command, _, _ in selected:
        package = e2e_package_for_command(command)
        executable = executables[package]
        expected = exact_e2e_executable(package).resolve()
        if (executable is None or executable.resolve() != expected
                or not expected.is_file() or not os.access(expected, os.X_OK)):
            raise ValueError(
                f"E2E shard {shard} must execute only installed verified {package} test binary"
            )
    print(f"CI_E2E_SHARD_SOURCE=PASS shard={shard} owner={suite_job} filters={len(selected)}", flush=True)
    results: list[dict] = []
    output_lock = threading.Lock()
    if shard in PG_EFFECT_SHARDS:
        names = PG_EFFECT_SHARDS[shard]
        command = list(SUITE_OWNERS["pg_effect_v3"]["command"])
        if selected != [("pg_effect_v3", command, test, 1) for test in names]:
            raise ValueError("PG shard does not match the reviewed exact test group")
        require_clean_truth_filter_environment("pg_effect_v3")
        runtime_env = suite_runtime_environment(report, "pg_effect_v3", shard=shard)
        print(f"CI_PG_EXACT_GROUP={shard} tests={','.join(names)}", flush=True)
        results.append(run_precompiled_e2e_suite(
            "pg_effect_v3", command, exact_e2e_executable(PG_E2E_PACKAGE).resolve(),
            runtime_env, output_lock, exact_test_filters=names, expected_tests=len(names),
        ))
        selected_for_serial = []
    else:
        selected_for_serial = selected
    for name, command, filter_, count in selected_for_serial:
        require_clean_truth_filter_environment(name)
        runtime_env = suite_runtime_environment(report, name)
        print(f"CI_E2E_SHARD_FILTER={shard} suite={name} filter={filter_} expected_tests={count}", flush=True)
        results.append(run_precompiled_e2e_suite(
            name, command, exact_e2e_executable(e2e_package_for_command(command)).resolve(),
            runtime_env, output_lock,
            test_filter=filter_, expected_tests=count,
        ))
    actual = sum(row["matched_tests"] for row in results)
    required = sum(count for _, _, _, count in selected)
    if actual != required:
        raise RuntimeError(f"E2E shard {shard} mismatched required coverage {actual}!={required}")
    print(f"CI_E2E_SHARD=PASS shard={shard} filters={len(selected)} tests={actual}", flush=True)
    return results


def run_precompiled_e2e_suites(
    report: dict, integration_commands: list[tuple[str, list[str]]],
    *, suite_job: str, prebuilt_executable: Path | None = None,
) -> list[dict]:
    """Compile one harness per CI owner, then run every required E2E filter.

    Verify's independent PostgreSQL suites retain their proven two-process
    scheduling. The architecture owner's Temporal/Neo4j/Qdrant suites run
    strictly sequentially: GitHub CI #492 measured resource contention when
    they competed (Temporal infra startup ~58 s vs ~19-22 s serially).
    Process isolation did not provide runtime resource independence.
    """
    if len(integration_commands) < 2:
        raise ValueError("precompiled E2E needs at least two suites")
    if suite_job not in ("verify", "architecture-and-rust"):
        raise ValueError("unknown E2E CI owner")
    filters = [exact_verify_e2e_filter(command) for _, command in integration_commands]
    if any(e2e_package_for_command(command) != "integration_harness"
           for _, command in integration_commands):
        raise ValueError("mixed E2E owner binaries require the exact-source sharded executor")
    if len(filters) != len(set(filters)):
        raise ValueError("parallel E2E cannot execute duplicated filters")
    if integration_commands != suite_commands_by_ci_job(report)[suite_job]:
        raise ValueError("precompiled E2E must execute the exact suite owner partition")

    measurements: list[dict] = []
    if prebuilt_executable is None:
        print("CI_E2E_PRECOMPILE COMMAND=" + " ".join(E2E_COMPILE), flush=True)
        compilation = run_cargo(E2E_COMPILE, cwd=WORKSPACE)
        executable = precompiled_verify_executable(compilation)
        measurements.append(compilation)
    else:
        executable = prebuilt_executable.resolve()
        expected = (WORKSPACE / "target/debug/deps/integration_harness-ci-exact").resolve()
        if executable != expected or not executable.is_file() or not os.access(executable, os.X_OK):
            raise ValueError("prebuilt harness requires verified exact-source installed artifact")
        print(f"CI_E2E_PREBUILT=PASS executable={executable}", flush=True)
    environments: list[dict[str, str]] = []
    for name, command in integration_commands:
        environments.append(suite_runtime_environment(report, name))
        print(f"CI_SUITE={name} COMMAND=" + " ".join(command), flush=True)

    output_lock = threading.Lock()
    results: dict[str, dict] = {}
    failures: list[Exception] = []
    workers = E2E_MAX_PROCESSES if suite_job == "verify" else 1
    print(f"CI_E2E_PROCESSES={workers} owner={suite_job} suites={len(filters)}", flush=True)
    with ThreadPoolExecutor(max_workers=workers) as pool:
        pending = {
            pool.submit(run_precompiled_e2e_suite, name, command, executable, environment, output_lock): name
            for (name, command), environment in zip(integration_commands, environments)
        }
        for future in as_completed(pending):
            name = pending[future]
            try:
                results[name] = future.result()
            except Exception as error:
                failures.append(error)
                print(f"CI_E2E_SUITE_FAILURE={name} reason={error}", flush=True)
    if failures:
        raise RuntimeError(f"{len(failures)} mandatory E2E suites failed") from failures[0]
    return [*measurements, *(results[name] for name, _ in integration_commands)]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument(
        "--delegate-workspace-unit-tests-to-verify", action="store_true",
        help="For full impact only, require the parallel verify job to run cargo test --workspace",
    )
    parser.add_argument(
        "--suite-job", choices=("architecture-and-rust", "verify", "auto"),
        default="architecture-and-rust",
        help="Existing CI owner executing this exact-source suite partition",
    )
    parser.add_argument(
        "--parallel-verify-e2e", action="store_true",
        help="Compile once and run mandatory verify E2E filters in two isolated processes",
    )
    parser.add_argument("--compile-harness-only", action="store_true",
                        help="For full impact, compile exact E2E harness once and publish content-verified bundle")
    parser.add_argument("--compile-pg-harness-only", action="store_true",
                        help="Compile the independent PostgreSQL V3 E2E owner test target once")
    parser.add_argument("--compile-outbox-harness-only", action="store_true",
                        help="Compile the independent A14 Outbox E2E owner test target once")
    parser.add_argument("--compile-owner-harness", choices=tuple(NEW_E2E_ARTIFACT_OWNERS),
                        help="Compile one additional physically isolated exact-source E2E owner")
    parser.add_argument("--harness-bundle-dir", type=Path,
                        help="Fresh output directory for the single full-impact E2E compiler artifact")
    parser.add_argument("--pg-harness-bundle-dir", type=Path,
                        help="Fresh output directory for the independent PG V3 compiler artifact")
    parser.add_argument("--outbox-harness-bundle-dir", type=Path,
                        help="Fresh output directory for the independent A14 Outbox compiler artifact")
    parser.add_argument("--owner-harness-bundle-dir", type=Path,
                        help="Fresh output directory for the selected additional E2E owner")
    parser.add_argument("--execute-precompiled-e2e", action="store_true",
                        help="For full impact, run exact owner suites from previously verified binary artifacts")
    parser.add_argument("--e2e-shard",
                        help="Exact nonempty shard name selected by CI impact; full precompiled E2E only")
    parser.add_argument("--scoped-cargo-only", action="store_true",
                        help="For scoped impact, execute required Rust Cargo checks/tests without delegating native E2E")
    parser.add_argument("--scoped-check-only", action="store_true",
                        help="For scoped impact, execute only exact selected Cargo check commands")
    parser.add_argument("--scoped-test-only", action="store_true",
                        help="For scoped impact, execute only exact selected Cargo unit test commands")
    parser.add_argument("--scoped-suite", choices=tuple(SUITE_OWNERS),
                        help="Run one source-selected non-full native E2E and its trusted preparation")
    parser.add_argument("--scoped-precompiled-suite", choices=(*SUITE_OWNERS, *PG_EFFECT_SHARDS),
                        help="Run one selected native E2E from separately SHA-verified compiler artifacts")
    args = parser.parse_args()
    report = json.loads(args.report.read_text(encoding="utf-8"))
    if args.suite_job == "auto":
        if not args.execute_precompiled_e2e or not args.e2e_shard:
            raise ValueError("automatic source-suite CI owner requires a real exact E2E shard")
        if args.e2e_shard in E2E_ARCH_SHARDS:
            args.suite_job = "architecture-and-rust"
        elif args.e2e_shard in E2E_VERIFY_SHARDS:
            args.suite_job = "verify"
        else:
            raise ValueError("unknown physical shard has no authorized source-suite CI owner")
    actual_sha = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True
    ).strip()
    if report.get("source_sha") != actual_sha:
        raise ValueError("Rust impact report does not match the checked-out source SHA")
    compiling = (args.compile_harness_only or args.compile_pg_harness_only
                 or args.compile_outbox_harness_only or bool(args.compile_owner_harness))
    scoped_modes = (
        args.scoped_cargo_only, args.scoped_check_only, args.scoped_test_only,
        args.scoped_suite is not None, args.scoped_precompiled_suite is not None,
    )
    if any(scoped_modes):
        if (sum(scoped_modes) != 1
                or report.get("analysis") not in ("none", "scoped")
                or report.get("scope") != report.get("analysis")
                or (args.scoped_suite is None and args.scoped_precompiled_suite is None
                    and report.get("analysis") != "scoped")
                or args.suite_job != "architecture-and-rust"
                or args.parallel_verify_e2e or args.delegate_workspace_unit_tests_to_verify
                or compiling or args.execute_precompiled_e2e or args.e2e_shard is not None
                or any((args.harness_bundle_dir, args.pg_harness_bundle_dir,
                        args.outbox_harness_bundle_dir, args.owner_harness_bundle_dir))):
            raise ValueError("scoped Cargo/E2E modes must be exclusive and exact-source scoped")
        selected = suite_commands_by_ci_job(report)["architecture-and-rust"]
        if args.scoped_suite is None and args.scoped_precompiled_suite is None:
            all_commands, delegated = cargo_commands_for_ci(
                report, delegate_workspace_unit_tests_to_verify=False,
            )
            if delegated:
                raise ValueError("scoped Cargo tests cannot be delegated")
            if any(len(command) < 2 or command[:1] != ["cargo"]
                   or command[1] not in ("check", "test") for command in all_commands):
                raise ValueError("scoped Cargo split has an unknown planner command")
            commands = [
                command for command in all_commands
                if args.scoped_cargo_only
                or (args.scoped_check_only and command[1] == "check")
                or (args.scoped_test_only and command[1] == "test")
            ]
            measurements = []
            for command in commands:
                print("CI_RUST_COMMAND=" + " ".join(command), flush=True)
                measurements.append(run_cargo(command, cwd=WORKSPACE))
            execution = (
                "scoped_cargo_only" if args.scoped_cargo_only else
                "scoped_check_only" if args.scoped_check_only else "scoped_test_only"
            )
            selected_execution = []
            output_name = (
                "scoped_cargo_feedback_tests.json" if args.scoped_test_only
                else "scoped_cargo_feedback.json"
            )
            actual_job = "rust-scoped-cargo-tests" if args.scoped_test_only else "architecture-and-rust"
        else:
            route = args.scoped_precompiled_suite
            pg_shard = route if route in PG_EFFECT_SHARDS else None
            name, command = scoped_suite_for_ci(
                report, "pg_effect_v3" if pg_shard else args.scoped_suite or route,
            )
            expected_tests = (
                len(PG_EFFECT_SHARDS[pg_shard]) if pg_shard
                else scoped_suite_expected_test_count(name, command)
            )
            measurements = []
            if args.scoped_precompiled_suite is not None:
                if route not in scoped_native_e2e_routes_for_report(report):
                    raise ValueError(f"scoped native route {route} is not selected by exact-source matrix")
                # The workflow downloads two separately compiled, exact-SHA
                # artifact groups and installs them before this stage. Never
                # invoke Cargo, alias feature-incompatible workers, or allow a
                # renamed test target to produce a false-green E2E result.
                require_clean_truth_filter_environment(name)
                package = e2e_package_for_command(command)
                executable = exact_e2e_executable(package)
                if (executable.is_symlink() or not executable.is_file()
                        or not os.access(executable, os.X_OK)):
                    raise ValueError(
                        f"scoped native suite {name} lacks its verified installed "
                        f"{package} test executable: {executable}"
                    )
                runtime_env = suite_runtime_environment(report, name)
                print(f"CI_SCOPED_E2E_PREBUILT=PASS suite={name} package={package}", flush=True)
                group = {"exact_test_filters": PG_EFFECT_SHARDS[pg_shard]} if pg_shard else {}
                measurements.append(run_precompiled_e2e_suite(
                    name, command, executable, runtime_env, threading.Lock(),
                    expected_tests=expected_tests, **group,
                ))
                execution = "scoped_one_precompiled_native_suite"
            else:
                for _, preparation, reused in selected_preparations([(name, command)]):
                    if reused:
                        raise ValueError("one native suite cannot reuse an unbuilt preparation")
                    print(f"CI_SUITE_PREPARE={name} COMMAND=" + " ".join(preparation), flush=True)
                    measurements.append(run_cargo(list(preparation), cwd=WORKSPACE))
                    stage_selected_runtime_binaries(name)
                runtime_env = suite_runtime_environment(report, name)
                print(f"CI_SUITE={name} COMMAND=" + " ".join(command), flush=True)
                result = run_cargo(command, cwd=WORKSPACE, env=runtime_env or None)
                observed_counts = result.get("test_passed_counts")
                if (not isinstance(observed_counts, list)
                        or observed_counts != [expected_tests]):
                    raise RuntimeError(
                        f"scoped E2E {name} test count differs from full CI: "
                        f"observed={observed_counts} required={[expected_tests]}"
                    )
                measurements.append(result)
                execution = "scoped_one_native_suite"
            selected_execution = [name]
            output_name = f"scoped_cargo_feedback_suite_{route or name}.json"
            actual_job = "rust-scoped-native-e2e"
        output = ROOT / "automation/reports" / output_name
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(json.dumps({
            "source_sha": actual_sha, "impact": report["analysis"], "suite_job": actual_job,
            "execution_mode": execution,
            "selected_suites": [name for name, _ in selected],
            "executed_suites": selected_execution,
            "measurements": measurements,
        }, indent=2) + "\n", encoding="utf-8")
        print(f"CI_SCOPED_STAGE=PASS mode={execution} suites={len(selected_execution)} "
              f"commands={len(measurements)}", flush=True)
        return 0
    if compiling or args.execute_precompiled_e2e:
        if (report.get("analysis") != "full"
                or compiling == args.execute_precompiled_e2e
                or sum((args.compile_harness_only, args.compile_pg_harness_only,
                        args.compile_outbox_harness_only, bool(args.compile_owner_harness))) > 1
                or (compiling and args.e2e_shard is not None)
                or args.delegate_workspace_unit_tests_to_verify
                or (args.compile_harness_only != (args.harness_bundle_dir is not None))
                or (args.compile_pg_harness_only != (args.pg_harness_bundle_dir is not None))
                or (args.compile_outbox_harness_only != (args.outbox_harness_bundle_dir is not None))
                or (bool(args.compile_owner_harness) != (args.owner_harness_bundle_dir is not None))
                or (args.parallel_verify_e2e and args.suite_job != "verify")
                or not {"architecture-and-rust", "verify"}.issubset(report.get("selected_ci_jobs", []))):
            raise ValueError("full exact-source compiler/E2E stage must be exclusive and correctly gated")
        if args.compile_harness_only:
            print("CI_E2E_PRECOMPILE COMMAND=" + " ".join(E2E_COMPILE), flush=True)
            compilation = run_cargo(E2E_COMPILE, cwd=WORKSPACE)
            executable = precompiled_verify_executable(compilation)
            package_ci_artifact("harness", actual_sha, args.harness_bundle_dir, harness=executable)
            print("CI_E2E_HARNESS_BUILD=PASS", flush=True)
            return 0
        if args.compile_pg_harness_only:
            print("CI_PG_E2E_PRECOMPILE COMMAND=" + " ".join(PG_E2E_COMPILE), flush=True)
            compilation = run_cargo(PG_E2E_COMPILE, cwd=WORKSPACE)
            executable = precompiled_verify_executable(compilation, package=PG_E2E_PACKAGE)
            package_ci_artifact("pg_harness", actual_sha, args.pg_harness_bundle_dir, harness=executable)
            print("CI_PG_E2E_HARNESS_BUILD=PASS", flush=True)
            return 0
        if args.compile_outbox_harness_only:
            print("CI_OUTBOX_E2E_PRECOMPILE COMMAND=" + " ".join(OUTBOX_E2E_COMPILE), flush=True)
            compilation = run_cargo(OUTBOX_E2E_COMPILE, cwd=WORKSPACE)
            executable = precompiled_verify_executable(compilation, package=OUTBOX_E2E_PACKAGE)
            package_ci_artifact("outbox_harness", actual_sha, args.outbox_harness_bundle_dir, harness=executable)
            print("CI_OUTBOX_E2E_HARNESS_BUILD=PASS", flush=True)
            return 0
        if args.compile_owner_harness:
            kind = args.compile_owner_harness
            package = NEW_E2E_ARTIFACT_OWNERS[kind]
            command = NEW_E2E_COMPILES[package]
            print("CI_PHYSICAL_E2E_PRECOMPILE owner=" + package + " COMMAND=" + " ".join(command), flush=True)
            compilation = run_cargo(command, cwd=WORKSPACE)
            executable = precompiled_verify_executable(compilation, package=package)
            package_ci_artifact(kind, actual_sha, args.owner_harness_bundle_dir, harness=executable)
            print(f"CI_PHYSICAL_E2E_HARNESS_BUILD=PASS owner={package}", flush=True)
            return 0
        if args.e2e_shard is not None:
            if args.compile_harness_only or args.parallel_verify_e2e:
                raise ValueError("a precompiled shard cannot compile or request old worker-level parallelism")
            results = run_exact_precompiled_e2e_shard(
                report, args.e2e_shard, suite_job=args.suite_job,
                prebuilt_executable=exact_e2e_executable("integration_harness"),
                prebuilt_pg_executable=exact_e2e_executable(PG_E2E_PACKAGE),
                prebuilt_outbox_executable=exact_e2e_executable(OUTBOX_E2E_PACKAGE),
                extra_prebuilt_executables={
                    package: exact_e2e_executable(package)
                    for package in NEW_E2E_ARTIFACT_OWNERS.values()
                },
            )
            print(f"CI_E2E_PREBUILT_OWNER=PASS owner={args.suite_job} shard={args.e2e_shard} "
                  f"tests={sum(row['matched_tests'] for row in results)}", flush=True)
            return 0
        if args.suite_job == "verify" and not args.parallel_verify_e2e:
            raise ValueError("full verify suites must retain independent two-process E2E scheduling")
        suites = suite_commands_by_ci_job(report)[args.suite_job]
        results = run_precompiled_e2e_suites(
            report, suites, suite_job=args.suite_job,
            prebuilt_executable=WORKSPACE / "target/debug/deps/integration_harness-ci-exact",
        )
        print(f"CI_E2E_PREBUILT_OWNER=PASS owner={args.suite_job} suites={len(suites)} tests={sum(row['matched_tests'] for row in results)}", flush=True)
        return 0
    if (args.harness_bundle_dir is not None or args.pg_harness_bundle_dir is not None
            or args.outbox_harness_bundle_dir is not None or args.owner_harness_bundle_dir is not None
            or args.e2e_shard is not None):
        raise ValueError("harness bundle is valid only for the dedicated full compiler stage")
    if args.suite_job == "verify":
        if args.delegate_workspace_unit_tests_to_verify or report.get("analysis") != "full":
            raise ValueError("verify executes delegated E2E suites only for full impact")
        # The same verify job has already executed its mandatory workspace
        # unit tests. Never re-run those Cargo commands through this runner.
        commands, delegated = [], False
        if args.parallel_verify_e2e and report.get("analysis") != "full":
            raise ValueError("parallel verify E2E requires exact-source full impact")
    else:
        if args.parallel_verify_e2e:
            raise ValueError("parallel verify E2E cannot run in architecture owner")
        commands, delegated = cargo_commands_for_ci(
            report,
            delegate_workspace_unit_tests_to_verify=args.delegate_workspace_unit_tests_to_verify,
        )
    integration_commands = suite_commands_by_ci_job(report)[args.suite_job]
    preparations = selected_preparations(integration_commands)

    measurements = []
    if delegated:
        print(f"CI_WORKSPACE_UNIT_TESTS=DELEGATED_TO_VERIFY source_sha={actual_sha}", flush=True)
    for command in commands:
        print("CI_RUST_COMMAND=" + " ".join(command), flush=True)
        measurements.append(run_cargo(command, cwd=WORKSPACE))

    # In the measured full CI, compiling --features e2e before a late Worker
    # build invalidated the shared default-feature Cargo graph and rebuilt the
    # same crates. Keep the exact prebuilt binaries in the ordinary target,
    # immediately after default-feature tests and before any E2E compilation.
    for name, preparation, reused in preparations:
        if reused:
            print(f"CI_SUITE_PREPARE_REUSED={name}", flush=True)
        else:
            print(f"CI_SUITE_PREPARE={name} COMMAND=" + " ".join(preparation), flush=True)
            measurements.append(run_cargo(list(preparation), cwd=WORKSPACE))
        stage_selected_runtime_binaries(name)

    # All real integration commands and owners come from ci_impact.py; the
    # runner has no suite-specific compilation or filter-selection branches.
    if (args.parallel_verify_e2e or (
        args.suite_job == "architecture-and-rust" and report.get("analysis") == "full"
    )) and len(integration_commands) >= 2:
        measurements.extend(run_precompiled_e2e_suites(
            report, integration_commands, suite_job=args.suite_job,
        ))
    else:
        for name, command in integration_commands:
            # The prebuilt-binary hook is generic. A runtime suite can use its
            # existing override variables without recompiling the same Rust graph
            # under a second Cargo target directory inside the test process.
            runtime_env = suite_runtime_environment(report, name)
            print(f"CI_SUITE={name} COMMAND=" + " ".join(command), flush=True)
            measurements.append(run_cargo(command, cwd=WORKSPACE, env=runtime_env or None))

    output = ROOT / (
        "automation/reports/scoped_cargo_feedback.json"
        if args.suite_job == "architecture-and-rust"
        else "automation/reports/scoped_cargo_feedback_verify.json"
    )
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(
        json.dumps(
            {"source_sha": actual_sha, "impact": report["analysis"],
             "suite_job": args.suite_job,
             "selected_suites": [name for name, _ in integration_commands],
             "delegated_workspace_unit_tests_to": "verify" if delegated else None,
             "measurements": measurements}, indent=2
        ) + "\n",
        encoding="utf-8",
    )
    print(f"CI_RUST_FEEDBACK=PASS commands={len(measurements)}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
