#!/usr/bin/env python3
"""Read-only, exact-run PR CI critical-path evidence at the existing green gate.

This is diagnostic evidence, not a release gate or a substitute for the
three independently verified event-to-green measurements required by #94.
All required real tests have already completed before this script runs.
"""

from __future__ import annotations

from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import urllib.error
import urllib.request

from ci_impact import E2E_RUNNER_PARTITIONS


# Every row is an existing source-attested runner and its actual predecessors.
# No invented build/test durations and no change to the workflow's `needs`.
NATIVE_QDRANT_COMPILERS = (
    "rust-e2e-pure-owners", "rust-e2e-effect-owners",
    "rust-e2e-qdrant-temporal-harness",
    "rust-e2e-qdrant-effects-binaries",
    "rust-e2e-v3-binaries",
)
PG_COMPILERS = (
    "verify", "rust-e2e-pure-owners", "rust-e2e-effect-owners", "rust-e2e-pg-harness",
    "rust-e2e-v3-binaries", "rust-e2e-legacy-binaries",
)
# The canonical shard partition owns the set of measured paths.  This table
# describes actual physical prerequisites, not the business-suite owner.
RUNNER_COMPILERS = {
    "rust-graph-e2e": ("rust-e2e-graph-harness",),
    "rust-qdrant-e2e": ("rust-e2e-qdrant-harness",),
    "rust-qdrant-temporal-e2e": NATIVE_QDRANT_COMPILERS,
    "rust-qdrant-temporal-legacy-e2e": (
        "rust-e2e-qdrant-temporal-harness",
        "rust-e2e-qdrant-effects-binaries", "rust-e2e-legacy-binaries",
    ),
    "rust-pg-app-e2e": ("rust-e2e-pg-app-harness", "rust-e2e-effect-owners"),
    "rust-temporal-legacy-e2e": ("rust-e2e-temporal-harness", "rust-e2e-legacy-binaries"),
    "rust-temporal-v3-e2e": ("rust-e2e-temporal-harness", "rust-e2e-legacy-binaries"),
    "rust-pg-e2e": PG_COMPILERS,
    "rust-pg-local-e2e": ("rust-e2e-pg-harness", "rust-e2e-v3-binaries"),
    "rust-outbox-e2e": ("rust-e2e-outbox-harness", "rust-e2e-legacy-binaries"),
    "rust-truth-e2e": ("rust-e2e-truth-harness", "rust-e2e-legacy-binaries"),
}
# Preserve existing diagnostic route IDs; new shards use their canonical ID.
ROUTE_LABELS = {
    "temporal_manual": "manual-temporal",
    "temporal_qdrant": "native-qdrant",
    "temporal_mixed_v6": "native-mixed-v6",
    "temporal_mixed_v7": "native-mixed-v7",
    "temporal_mixed_v2": "native-mixed-v2",
    "temporal_dataforseo": "native-dataforseo",
    "temporal_semantic": "native-semantic",
}
if RUNNER_COMPILERS.keys() != E2E_RUNNER_PARTITIONS.keys():
    raise ValueError("critical-path runner prerequisites differ from canonical partition")
E2E_PATHS = {
    ROUTE_LABELS.get(shard, shard.replace("_", "-")): (
        f"{runner} ({shard})", RUNNER_COMPILERS[runner],
    )
    for runner, shards in E2E_RUNNER_PARTITIONS.items()
    for shard in shards
}
if len(E2E_PATHS) != sum(map(len, E2E_RUNNER_PARTITIONS.values())):
    raise ValueError("critical-path route labels collide")

# Actual YAML step labels, deliberately not regex-based guesses about whether
# Cargo ran. These are observable GitHub step durations, NOT per-rustc CPU time.
COMPILER_STEPS = {
    "verify": "Workspace crate tests and both mandatory policy phases",
    "rust-e2e-graph-harness": "Compile real Graph/Neo4j owner E2E test executable",
    "rust-e2e-qdrant-harness": "Compile real Qdrant/PG owner E2E test executable",
    "rust-e2e-pg-app-harness": "Compile real PostgreSQL application owner E2E test executable",
    "rust-e2e-truth-harness": "Compile optional full-Truth certification executable",
    "rust-e2e-pg-harness": "Compile independent PostgreSQL V3 exact-source E2E test executable",
    "rust-e2e-pure-owners": "Compile independent pure Temporal owners",
    "rust-e2e-effect-owners": "Compile independent effect owners and SQL issuers",
    "rust-e2e-temporal-harness": "Compile real Temporal/full-infra owner E2E test executable",
    "rust-e2e-legacy-binaries": "Compile canonical Worker, Outbox and historical Temporal in one Cargo pass",
    "rust-e2e-qdrant-temporal-harness": "Compile distinct live Temporal/PG/Qdrant E2E test executable",
    "rust-e2e-qdrant-effects-binaries": "Compile real Qdrant/PG Activity worker without contaminating pure parent",
    "rust-e2e-v3-binaries": "Compile default provider-free Temporal DAG and independent PostgreSQL Worker",
    "rust-e2e-outbox-harness": "Compile independent exact-source A14 Outbox E2E test executable",
}
# The V3 job compiles the provider-free parent and the native-policy client
# separately. Both are required binaries; the second Cargo pass is not
# artifact publication. The historical binaries share one Cargo resolution.
COMPILER_FINAL_STEPS = {
    "rust-e2e-v3-binaries": "Compile native command client with installed policy",
}
RUNNER_LIVE_STEPS = {
    "rust-graph-e2e": "Execute exact selected graph real E2E shard",
    "rust-qdrant-e2e": "Execute exact selected qdrant real E2E shard",
    "rust-qdrant-temporal-e2e": "Prove live Temporal history and durable PostgreSQL/Qdrant receipt",
    "rust-qdrant-temporal-legacy-e2e": "Prove live Temporal history and durable PostgreSQL/Qdrant receipt",
    "rust-pg-app-e2e": "Execute exact selected pg app real E2E shard",
    "rust-temporal-legacy-e2e": "Execute exact selected temporal legacy real E2E shard",
    "rust-temporal-v3-e2e": "Execute exact selected temporal v3 real E2E shard",
    "rust-pg-e2e": "Execute exact selected PG V3 effect and pure-DAG shard",
    "rust-pg-local-e2e": "Execute exact selected independent PG shard",
    "rust-outbox-e2e": "Execute nine exact A14 PostgreSQL/Worker E2E checks",
    "rust-truth-e2e": "Execute one exact Truth PostgreSQL/Worker E2E checks",
}
if RUNNER_LIVE_STEPS.keys() != E2E_RUNNER_PARTITIONS.keys():
    raise ValueError("critical-path live steps differ from canonical partition")
LIVE_E2E_STEPS = {
    route: RUNNER_LIVE_STEPS[display.partition(" (")[0]]
    for route, (display, _) in E2E_PATHS.items()
}

# Scoped PR suites use one GitHub matrix job per independently selected
# native suite. The selection is sourced from the exact-SHA impact job, never
# inferred from convenient/visible successes in a paginated REST response.
SCOPED_E2E_JOB = "rust-scoped-native-e2e"
SCOPED_E2E_PREPARE_STEP = "Prepare exact selected scoped native E2E suite"
SCOPED_E2E_LIVE_STEP = "Execute exact selected scoped native E2E suite"
SCOPED_E2E_SUITE_ID = re.compile(r"[a-z][a-z0-9_]{1,63}\Z")
SCOPED_COMPILER_STEPS = {
    "rust-scoped-runtime-compiler": "Compile selected scoped runtime owners and attest their executable bytes",
    "rust-scoped-harness-compiler": "Compile exact selected scoped E2E harness executables",
}


def timestamp(value: str | None) -> datetime | None:
    if not value:
        return None
    parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    if parsed.tzinfo is None:
        raise ValueError("GitHub job timestamps must contain an explicit timezone")
    return parsed.astimezone(timezone.utc)


def seconds(start: datetime, end: datetime) -> float:
    return round((end - start).total_seconds(), 3)


def observed_step(job: dict, step_name: str) -> tuple[datetime, datetime]:
    """No missing/failed/duplicate Cargo or live E2E step can masquerade as timing."""
    matches = [step for step in job.get("steps") or [] if step.get("name") == step_name]
    if len(matches) != 1 or matches[0].get("conclusion") != "success":
        raise ValueError(f"missing successful source-verified step {step_name} in {job['name']}")
    step = matches[0]
    started = timestamp(step.get("started_at"))
    finished = timestamp(step.get("completed_at"))
    job_start = timestamp(job.get("started_at"))
    job_end = timestamp(job.get("completed_at"))
    if not (started and finished and job_start and job_end
            and job_start <= started <= finished <= job_end):
        raise ValueError(f"out-of-job timestamp for {step_name} in {job['name']}")
    return started, finished


def observed_compiler_span(job: dict, owner: str) -> tuple[datetime, datetime]:
    first, finished = observed_step(job, COMPILER_STEPS[owner])
    additional = COMPILER_FINAL_STEPS.get(owner)
    if additional is not None:
        later_started, later_finished = observed_step(job, additional)
        if later_started < finished:
            raise ValueError(f"additional compiler step started before the first compile completed in {owner}")
        finished = later_finished
    return first, finished


def analyze(
    run: dict, jobs: list[dict], observed_at: datetime,
    *, checkout_sha: str | None = None, expected_attempt: int | None = None,
    expected_scoped_suites: list[str] | None = None,
) -> dict:
    """Explain observed elapsed time without treating skips as passing tests."""
    if run.get("event") != "pull_request":
        raise ValueError("PR-only report received a non-PR workflow")
    if not re.fullmatch(r"[0-9a-f]{40}", run.get("head_sha") or ""):
        raise ValueError("PR workflow run is missing its exact canonical source SHA")
    if checkout_sha is not None and not re.fullmatch(r"[0-9a-f]{40}", checkout_sha):
        raise ValueError("CI checkout requires an exact synthetic-merge source SHA")
    if expected_attempt is not None and run.get("run_attempt") != expected_attempt:
        raise ValueError("GitHub run attempt differs from the reporter invocation")
    created = timestamp(run.get("created_at"))
    if created is None or observed_at < created:
        raise ValueError("missing or future GitHub workflow creation timestamp")
    by_name: dict[str, dict] = {}
    completed: list[dict] = []
    for job in jobs:
        name = job.get("name")
        if not isinstance(name, str) or name in by_name:
            raise ValueError("missing or duplicate GitHub job display name")
        if ("run_id" in job or (checkout_sha is not None and job.get("conclusion") == "success")) \
                and job.get("run_id") != run.get("id"):
            raise ValueError(f"job {name} belongs to a different workflow run")
        if expected_attempt is not None and "run_attempt" in job and job["run_attempt"] != expected_attempt:
            raise ValueError(f"job {name} belongs to a different workflow run attempt")
        if ("head_sha" in job or (checkout_sha is not None and job.get("conclusion") == "success")) \
                and job.get("head_sha") not in {run["head_sha"], checkout_sha}:
            raise ValueError(f"job {name} is from an unrelated source checkout SHA")
        by_name[name] = job
        started, finished = timestamp(job.get("started_at")), timestamp(job.get("completed_at"))
        if job.get("conclusion") != "success" or not started or not finished:
            continue
        if not created <= started <= finished <= observed_at:
            raise ValueError(f"inconsistent server timestamps for {name}")
        if name != "CI":
            completed.append({
                "name": name,
                "job_seconds": seconds(started, finished),
                "event_to_finish_seconds": seconds(created, finished),
                "finished_at": finished,
            })

    completed.sort(key=lambda row: row["finished_at"], reverse=True)

    scoped_paths: list[dict] = []
    scoped_producer_paths: list[dict] = []
    scoped_not_applicable = False
    if expected_scoped_suites is not None:
        if (not isinstance(expected_scoped_suites, list)
                or any(not isinstance(name, str) or not SCOPED_E2E_SUITE_ID.fullmatch(name)
                       for name in expected_scoped_suites)
                or len(expected_scoped_suites) != len(set(expected_scoped_suites))
                or len(expected_scoped_suites) > 64):
            raise ValueError("invalid exact-SHA scoped native E2E selection")
        # GitHub rejects an empty matrix, so `impact` emits this explicit
        # sentinel when the entire job is skipped. It is NEVER an E2E suite.
        scoped_not_applicable = expected_scoped_suites == ["not_applicable"]
        if "not_applicable" in expected_scoped_suites and not scoped_not_applicable:
            raise ValueError("not_applicable cannot accompany a selected native E2E suite")
        if scoped_not_applicable:
            expected_scoped_suites = []
            for producer_name in SCOPED_COMPILER_STEPS:
                producer = by_name.get(producer_name)
                if producer is not None and producer.get("conclusion") != "skipped":
                    raise ValueError(f"unselected scoped compiler unexpectedly executed: {producer_name}")
        expected_names = {f"{SCOPED_E2E_JOB} ({suite})" for suite in expected_scoped_suites}
        observed_names = {name for name in by_name if name.startswith(f"{SCOPED_E2E_JOB} (")}
        # GitHub may materialize a skipped matrix under its sentinel, an
        # empty expansion, or the literally unresolved expression. Its own
        # merge-provenance gate accepts exactly these same spellings, but
        # none can be accepted as an executed physical suite.
        sentinel_names = {
            f"{SCOPED_E2E_JOB} (not_applicable)",
            f"{SCOPED_E2E_JOB} ()",
            SCOPED_E2E_JOB + " ($" + "{{ matrix.suite }})",
        }
        if scoped_not_applicable:
            skipped = observed_names & sentinel_names
            if len(skipped) > 1:
                raise ValueError("multiple skipped matrix sentinel representations")
            for sentinel in skipped:
                if by_name[sentinel].get("conclusion") != "skipped":
                    raise ValueError("not_applicable matrix sentinel unexpectedly executed")
                observed_names.remove(sentinel)
        if observed_names != expected_names:
            raise ValueError("actual scoped native E2E jobs differ from exact-SHA selection")
        if expected_names:
            impact = by_name.get("impact")
            impact_finished = timestamp(impact.get("completed_at")) if impact else None
            if not impact or impact.get("conclusion") != "success" or not impact_finished:
                raise ValueError("scoped E2E jobs have no successful exact-source impact prerequisite")
            producer_finishes: list[tuple[str, datetime]] = []
            for producer_name, compile_step in SCOPED_COMPILER_STEPS.items():
                producer = by_name.get(producer_name)
                if producer is None or producer.get("conclusion") != "success":
                    raise ValueError(f"scoped E2E has no successful compiler prerequisite {producer_name}")
                producer_started = timestamp(producer.get("started_at"))
                producer_finished = timestamp(producer.get("completed_at"))
                if not producer_started or not producer_finished or producer_started < impact_finished:
                    raise ValueError(f"scoped compiler {producer_name} started before successful impact")
                compile_started, compile_finished = observed_step(producer, compile_step)
                if producer_finished < compile_finished:
                    raise ValueError(f"scoped compiler {producer_name} finished before its actual compile step")
                producer_finishes.append((producer_name, producer_finished))
                scoped_producer_paths.append({
                    "owner": producer_name,
                    "setup_before_compile_seconds": seconds(producer_started, compile_started),
                    "cargo_and_attestation_step_seconds": seconds(compile_started, compile_finished),
                    "post_compile_publish_seconds": seconds(compile_finished, producer_finished),
                    "event_to_ready_seconds": seconds(created, producer_finished),
                    "event_to_compile_finish_seconds": seconds(created, compile_finished),
                    "job_seconds": seconds(producer_started, producer_finished),
                })
            last_compiler, compiler_ready = max(producer_finishes, key=lambda entry: entry[1])
            for suite in expected_scoped_suites:
                name = f"{SCOPED_E2E_JOB} ({suite})"
                runner = by_name[name]
                if runner.get("conclusion") != "success":
                    raise ValueError(f"selected scoped native E2E did not succeed: {name}")
                started, finished = timestamp(runner.get("started_at")), timestamp(runner.get("completed_at"))
                if not started or not finished or started < compiler_ready:
                    raise ValueError(f"selected scoped E2E started before both successful compilers: {name}")
                setup_started, setup_finished = observed_step(runner, SCOPED_E2E_PREPARE_STEP)
                live_started, live_finished = observed_step(runner, SCOPED_E2E_LIVE_STEP)
                if setup_finished > live_started:
                    raise ValueError(f"selected scoped native E2E executed before runner setup finished: {name}")
                scoped_paths.append({
                    "suite": suite,
                    "job": name,
                    "last_compiler": last_compiler,
                    "compiler_ready_seconds": seconds(created, compiler_ready),
                    "compiler_to_runner_gap_seconds": seconds(compiler_ready, started),
                    "event_to_job_start_seconds": seconds(created, started),
                    "runner_bootstrap_seconds": seconds(started, setup_started),
                    "runner_prepare_step_seconds": seconds(setup_started, setup_finished),
                    "runner_pre_suite_gap_seconds": seconds(setup_finished, live_started),
                    # The new scoped runner only executes installed,
                    # content-verified native executables. Its Cargo compile
                    # and owner binary build stages completed in the two
                    # separately observed compiler jobs above.
                    "real_e2e_step_seconds": seconds(live_started, live_finished),
                    "runner_epilogue_seconds": seconds(live_finished, finished),
                    "job_seconds": seconds(started, finished),
                    "event_to_e2e_finish_seconds": seconds(created, finished),
                })
    paths = []
    for label, (runner_name, upstream_names) in E2E_PATHS.items():
        runner = by_name.get(runner_name)
        if not runner or runner.get("conclusion") != "success":
            continue
        runner_started = timestamp(runner.get("started_at"))
        runner_done = timestamp(runner.get("completed_at"))
        upstream = []
        for name in upstream_names:
            candidate = by_name.get(name)
            finished = timestamp(candidate.get("completed_at")) if candidate else None
            if not candidate or candidate.get("conclusion") != "success" or not finished:
                raise ValueError(f"{runner_name} succeeded without successful prerequisite {name}")
            upstream.append((name, finished))
        if not runner_started or not runner_done:
            raise ValueError(f"successful {runner_name} is missing timestamps")
        slowest_dep_name, last_dep_finish = max(upstream, key=lambda item: item[1])
        if runner_started < last_dep_finish:
            raise ValueError(f"{runner_name} started before its source-bound prerequisite")
        compile_steps = []
        for upstream_name, finished in upstream:
            compile_started, compile_finished = observed_compiler_span(
                by_name[upstream_name], upstream_name,
            )
            compile_steps.append({
                "owner": upstream_name,
                "setup_before_compile_seconds": seconds(
                    timestamp(by_name[upstream_name]["started_at"]), compile_started,
                ),
                "cargo_step_seconds": seconds(compile_started, compile_finished),
                "compile_to_artifact_job_finish_seconds": seconds(compile_finished, finished),
                "event_to_compile_finish_seconds": seconds(created, compile_finished),
            })
        live_started, live_finished = observed_step(runner, LIVE_E2E_STEPS[label])
        if live_started < last_dep_finish:
            raise ValueError(f"real {label} E2E step executed before its required compiler completed")
        paths.append({
            "route": label,
            "last_compiler": slowest_dep_name,
            "compiler_ready_seconds": seconds(created, last_dep_finish),
            "runner_gap_seconds": seconds(last_dep_finish, runner_started),
            "e2e_job_seconds": seconds(runner_started, runner_done),
            "e2e_runner_setup_and_artifact_seconds": seconds(runner_started, live_started),
            "real_e2e_step_seconds": seconds(live_started, live_finished),
            "e2e_job_epilogue_seconds": seconds(live_finished, runner_done),
            "event_to_e2e_finish_seconds": seconds(created, runner_done),
            "compiler_steps": compile_steps,
        })
    impact = by_name.get("impact")
    impact_started = timestamp(impact.get("started_at")) if impact else None
    impact_finished = timestamp(impact.get("completed_at")) if impact else None
    if impact_started is not None and not created <= impact_started <= observed_at:
        raise ValueError("impact startup timestamp differs from the workflow")
    return {
        "event_to_impact_start_seconds": seconds(created, impact_started) if impact_started else None,
        "impact_job_seconds": seconds(impact_started, impact_finished)
        if impact_started and impact_finished else None,
        "run_id": run.get("id"),
        "head_sha": run.get("head_sha"),
        "checkout_sha": checkout_sha,
        "run_attempt": run.get("run_attempt"),
        "observed_event_to_current_step_seconds": seconds(created, observed_at),
        "finishers": completed[:6],
        "measured_paths": paths,
        "scoped_native_paths": scoped_paths,
        "scoped_compiler_paths": scoped_producer_paths,
        "scoped_native_selection_verified": expected_scoped_suites is not None,
        "scoped_native_skipped_not_applicable": scoped_not_applicable,
        "observed_over_180_seconds": seconds(created, observed_at) > 180,
        "observed_over_300_seconds": seconds(created, observed_at) > 300,
        "status": "PRE_GATE_COMPLETION_OBSERVATION_ONLY",
        "event_to_green_180_confirmed": False,
    }


def to_summary(report: dict) -> str:
    rows = [
        "### #94: exact PR event-to-gate critical-path observation",
        "",
        f"Source: PR workflow `{report['run_id']}` attempt `{report['run_attempt']}`, "
        f"canonical PR head `{report['head_sha']}`, "
        f"actual checkout `{report['checkout_sha'] or 'unavailable'}`. "
        "These commit IDs may differ; successful required jobs bind their artifacts to the checkout SHA.",
        f"Elapsed at diagnostic step: **{report['observed_event_to_current_step_seconds']:.1f}s**. "
        "The final gate end is measured independently by GitHub Actions; "
        "this observation alone is **not** an accepted ≤180s green result.",
        "",
    ]
    if report["event_to_impact_start_seconds"] is not None:
        rows += [f"Event to first impact runner: **{report['event_to_impact_start_seconds']:.1f}s**.",
                 f"Impact execution: **{report['impact_job_seconds']:.1f}s**."
                 if report["impact_job_seconds"] is not None else "Impact execution not finished.", ""]
    if report["measured_paths"]:
        rows += ["| Real E2E path | Last required compiler | Ready since event | Runner gap | Real E2E job | End since event |",
                 "| --- | --- | ---: | ---: | ---: | ---: |"]
        for path in report["measured_paths"]:
            rows.append(
                f"| {path['route']} | `{path['last_compiler']}` | "
                f"{path['compiler_ready_seconds']:.1f}s | {path['runner_gap_seconds']:.1f}s | "
                f"{path['e2e_job_seconds']:.1f}s | {path['event_to_e2e_finish_seconds']:.1f}s |"
            )
    if report["scoped_native_selection_verified"] and not report["scoped_native_skipped_not_applicable"]:
        rows += ["", "Both exact-SHA scoped artifact producers (independent compiler runners):", "",
                 "| Producer | Setup | Compile + attestation | Publish | Ready since event |",
                 "| --- | ---: | ---: | ---: | ---: |"]
        for producer in report["scoped_compiler_paths"]:
            rows.append(
                f"| `{producer['owner']}` | {producer['setup_before_compile_seconds']:.1f}s | "
                f"{producer['cargo_and_attestation_step_seconds']:.1f}s | "
                f"{producer['post_compile_publish_seconds']:.1f}s | "
                f"{producer['event_to_ready_seconds']:.1f}s |"
            )
        rows += ["", "Exact-SHA selected scoped native E2E jobs (independent matrix runners):", "",
                 "| Suite | Compiler ready | Handoff gap | Bootstrap | Setup | Physical E2E | End since event |",
                 "| --- | ---: | ---: | ---: | ---: | ---: | ---: |"]
        for path in report["scoped_native_paths"]:
            rows.append(
                f"| `{path['suite']}` | {path['compiler_ready_seconds']:.1f}s | "
                f"{path['compiler_to_runner_gap_seconds']:.1f}s | "
                f"{path['runner_bootstrap_seconds']:.1f}s | "
                f"{path['runner_prepare_step_seconds']:.1f}s | "
                f"{path['real_e2e_step_seconds']:.1f}s | "
                f"{path['event_to_e2e_finish_seconds']:.1f}s |"
            )
        rows += ["", "All scoped E2E selections matched successful exact-SHA matrix jobs. "
                 "Both independent compiler producers completed before each physical runner; "
                 "the measured E2E step executes precompiled, verified binaries only."]
    if report["scoped_native_skipped_not_applicable"]:
        rows += ["", "Scoped native E2E was not selected by the exact-source impact plan; "
                 "the GitHub matrix sentinel did not execute a physical suite."]
    if report["observed_over_180_seconds"]:
        rows += ["", "**CI target observation: >180s elapsed before the gate finished.** "
                 "This diagnostic is not an accepted event-to-green sample."]
    if report["observed_over_300_seconds"]:
        rows += ["", "**CI performance observation: >300s elapsed before the gate finished.** "
                 "This is a measured SLA miss, not a reason to suppress successful security or E2E evidence."]
    if report["measured_paths"]:
        rows += ["", "Precise runner stages from GitHub's successful steps (seconds):", "",
                 "| Route | Cargo owner (actual step) | Setup | Cargo | Pack/upload | Download/setup | Live E2E |",
                 "| --- | --- | ---: | ---: | ---: | ---: | ---: |"]
        for path in report["measured_paths"]:
            for compiler in path["compiler_steps"]:
                rows.append(
                    f"| {path['route']} | `{compiler['owner']}` | "
                    f"{compiler['setup_before_compile_seconds']:.1f} | "
                    f"{compiler['cargo_step_seconds']:.1f} | "
                    f"{compiler['compile_to_artifact_job_finish_seconds']:.1f} | "
                    f"{path['e2e_runner_setup_and_artifact_seconds']:.1f} | "
                    f"{path['real_e2e_step_seconds']:.1f} |"
                )
    rows += ["", "Last successfully finished mandatory jobs (excluding this gate):", ""]
    for job in report["finishers"]:
        rows.append(
            f"- `{job['name']}`: {job['job_seconds']:.1f}s runner; "
            f"{job['event_to_finish_seconds']:.1f}s after event"
        )
    return "\n".join(rows) + "\n"


def fetch(path: str, token: str, repository: str) -> dict:
    url = f"https://api.github.com/repos/{repository}/{path}"
    request = urllib.request.Request(url, headers={
        "Authorization": f"Bearer {token}",
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "alegria-ci-critical-path",
    })
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.load(response)


def main() -> int:
    token = os.environ.get("GITHUB_TOKEN", "")
    repository = os.environ.get("GITHUB_REPOSITORY", "")
    run_id = os.environ.get("CI_RUN_ID", "")
    source_sha = os.environ.get("CI_SOURCE_SHA", "")
    checkout_sha = os.environ.get("CI_CHECKOUT_SHA", "")
    run_attempt = os.environ.get("CI_RUN_ATTEMPT", "")
    scoped_suites_json = os.environ.get("CI_SCOPED_NATIVE_E2E_SUITES")
    if not (token and repository and run_id.isdecimal() and len(source_sha) == 40
            and all(ch in "0123456789abcdef" for ch in source_sha)
            and re.fullmatch(r"[0-9a-f]{40}", checkout_sha)
            and run_attempt.isdecimal() and int(run_attempt) > 0):
        print("CI_CRITICAL_PATH=UNAVAILABLE missing GitHub run credentials or identity")
        return 0
    try:
        run = fetch(f"actions/runs/{run_id}", token, repository)
        jobs = []
        for page in range(1, 6):
            response = fetch(f"actions/runs/{run_id}/jobs?per_page=100&page={page}", token, repository)
            batch = response["jobs"]
            jobs.extend(batch)
            if len(batch) < 100:
                break
        else:
            raise ValueError("workflow has over 500 jobs; incomplete evidence")
        if run.get("id") != int(run_id) or run.get("head_sha") != source_sha:
            raise ValueError("GitHub workflow run does not attest this exact PR source SHA")
        scoped_suites = json.loads(scoped_suites_json) if scoped_suites_json is not None else None
        report = analyze(run, jobs, datetime.now(timezone.utc),
                         checkout_sha=checkout_sha, expected_attempt=int(run_attempt),
                         expected_scoped_suites=scoped_suites)
        print("CI_CRITICAL_PATH=" + json.dumps({
            k: v for k, v in report.items() if k != "finishers"
        }, sort_keys=True))
        summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
        if summary_path:
            with Path(summary_path).open("a", encoding="utf-8") as stream:
                stream.write(to_summary(report))
    except (OSError, ValueError, KeyError, urllib.error.URLError) as error:
        # The actual selected-job acceptance gate immediately above is still
        # authoritative. A transient GitHub REST outage cannot turn the same
        # verified source into an artificial PR failure or a false SLA PASS.
        print(f"CI_CRITICAL_PATH=UNAVAILABLE {type(error).__name__}: {error}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
