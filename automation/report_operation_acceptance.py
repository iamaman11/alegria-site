#!/usr/bin/env python3
"""Read individual CI observations from one successful Site Architect PR.

Read-only. Never combine builds, infer individual evidence from a passing job,
or use CI evidence to authorize execution, installation or deployment.
"""
from __future__ import annotations

import argparse
import base64
from collections import Counter, defaultdict
from datetime import datetime
import io
import json
import re
import subprocess
import zipfile

from check_site_architect_action_matrix import MATRIX, ROOT
from run_scoped_cargo_feedback import (
    GATE_A_EVIDENCE_KINDS, GATE_A_NEGATIVE_PURE, GATE_A_POSITIVE_PURE,
    parse_gate_a_markers, verified_public_web_operations,
)

REPO = "iamaman11/alegria-site"
# Exact marker semantics. Never treat generic success, admission or a DAG
# observation as the positive result of an independent operation.
POSITIVE = {GATE_A_POSITIVE_PURE, "one_node_typed_result_child_readback"}
NEGATIVE = {
    GATE_A_NEGATIVE_PURE, "signed_get_run_typed_refusal", "native_effect_refused_execution_replay",
    "unadmitted_no_effect_execution_replay", "forged_capture_no_receipt_execution_replay",
    "forged_discovery_no_receipt_execution_replay", "stub_discovery_validate_only_denied_replay",
    "paid_budget_denial_native_history_both_replays_no_provider_call",
    "admitted_editorial_transport_refused_no_send_both_replays",
    "admitted_vector_transport_refused_no_send_both_replays",
    "admitted_delivery_unavailable_no_external_attempt_both_replays",
}
VALIDATION_REPLAY = {"validate_only_readback_and_replay", "stub_discovery_validate_only_denied_replay"}
EXECUTION_REPLAY = {
    "sql_receipt_readback_and_execution_replay", "native_read_scope_and_execution_replay",
    "execution_replay_after_typed_fixture_checks", "native_effect_refused_execution_replay",
    "unadmitted_no_effect_execution_replay", "forged_capture_no_receipt_execution_replay",
    "forged_discovery_no_receipt_execution_replay",
}
# A refusal can prove deterministic replay, never successful execution.
BOTH = {kind for kind in GATE_A_EVIDENCE_KINDS if kind.endswith("_both_replays")} | {
    "paid_budget_denial_native_history_both_replays_no_provider_call",
}
SIGNALS = {
    "independent_result": POSITIVE,
    "refusal": NEGATIVE,
    "validation_replay": VALIDATION_REPLAY | BOTH,
    "execution_replay": EXECUTION_REPLAY | BOTH,
    "typed_diagnostic": {"typed_owner_diagnostic_readback", "signed_get_run_typed_refusal"},
}
CHECKOUT = re.compile(r"(?m)^\S+ \[command\]/usr/bin/git log -1 --format=%H\r?\n\S+ ([a-f0-9]{40})\r?$")
FEEDBACK = re.compile(r"(?m)^\S+ CARGO_FEEDBACK_JSON=(\{[^\n]*\})\r?$")


def github(endpoint: str) -> bytes:
    return subprocess.check_output(
        ["gh", "api", f"repos/{REPO}/{endpoint}"], cwd=ROOT, timeout=120
    )


def inspect_run(run: dict, jobs: list[dict], expected: str) -> int:
    if (run["repository"]["full_name"] != REPO or run["head_repository"]["full_name"] != REPO
            or run["event"] != "pull_request" or run["path"] != ".github/workflows/ci.yml"
            or run["head_sha"] != expected or run["status"] != "completed"
            or run["conclusion"] != "success" or run["run_attempt"] != 1):
        raise ValueError("need a first-attempt successful same-repository CI pull_request at the exact head")
    gates = [j for j in jobs if j["name"] == "CI"]
    if len(gates) != 1 or gates[0]["conclusion"] != "success" or any(
        j["run_id"] != run["id"] or j["run_attempt"] != 1 or j["head_sha"] != expected
        or j["conclusion"] not in ("success", "skipped") for j in jobs
    ):
        raise ValueError("CI job identity, conclusion or aggregate gate mismatch")
    seconds = (datetime.fromisoformat(run["updated_at"].replace("Z", "+00:00"))
               - datetime.fromisoformat(run["created_at"].replace("Z", "+00:00"))).total_seconds()
    if seconds <= 0:
        raise ValueError("invalid PR duration")
    return int(seconds)


def read_feedback(log: str, selected: set[str]) -> dict[str, set[str]]:
    found: dict[str, set[str]] = defaultdict(set)
    for match in FEEDBACK.finditer(log):
        row = json.loads(match[1])
        evidence = row.get("gate_a_fixture_observations")
        if not evidence or evidence["status"] == "not_observed":
            continue
        if (row["runner"] != "precompiled-e2e-test-process" or row["exit_code"] != 0
                or type(row["matched_tests"]) is not int or row["matched_tests"] <= 0
                or row["required_exact_tests"] != row["matched_tests"]
                or evidence["status"] != "passed_fixture_suite"):
            raise ValueError("unverified fixture process or incomplete test inventory")
        for entry in evidence["operations"]:
            op = entry["operation"]
            if entry["in_canonical_matrix"] is False and op not in selected:
                continue
            kinds = entry["evidence"]
            if (op not in selected or entry["in_canonical_matrix"] is not True
                    or entry["live_acceptance"] is not False or not isinstance(kinds, list)
                    or not kinds or not set(kinds) <= GATE_A_EVIDENCE_KINDS):
                raise ValueError("invalid operation, marker kind or authority claim")
            found[op].update(kinds)
    return found


PUBLIC_JOB = "public-web-acceptance"
PUBLIC_PASS = "CI_PUBLIC_WEB_ACCEPTANCE=PASS operations=5 deployed_user_acceptance=false"


def read_public_web(log: str, selected: set[str]) -> dict[str, set[str]]:
    # Use the same proof checks as the dispatch job, with the tested PR matrix.
    lines = [line.partition(" ")[2] for line in log.splitlines()]
    if (lines.count(PUBLIC_PASS) != 1
            or sum(line.startswith("test result: ok. 1 passed; 0 failed;") for line in lines) != 1):
        raise ValueError("incomplete public Web test or acceptance summary")
    markers = [line for line in lines if line.startswith("CI_GATE_A_OPERATION=")]
    found = parse_gate_a_markers(markers, selected)
    return {op: found[op] for op in verified_public_web_operations(found)}


def collect(archive: zipfile.ZipFile, jobs: list[dict], selected: set[str]) -> tuple[str, dict]:
    successful = {j["name"]: j["html_url"] for j in jobs if j["conclusion"] == "success"}
    observed: dict[str, dict[str, list[str]]] = defaultdict(dict)
    sources: set[str] = set()
    public_seen = False
    native_seen = False
    for file in archive.namelist():
        match = re.fullmatch(rf"\d+_({PUBLIC_JOB}|rust-[^/]+-e2e \([a-z0-9_]+\))\.txt", file)
        if not match or match[1] not in successful:
            continue
        log = archive.read(file).decode("utf-8-sig")
        if match[1] == PUBLIC_JOB:
            if public_seen:
                raise ValueError("duplicate public Web job log")
            entries = read_public_web(log, selected)
            public_seen = True
        else:
            entries = read_feedback(log, selected)
            native_seen |= bool(entries)
        if entries:
            checkouts = set(CHECKOUT.findall(log))
            if len(checkouts) != 1:
                raise ValueError("expected exact checked-out SHA for native job")
            sources.update(checkouts)
            for op, kinds in entries.items():
                observed[op][successful[match[1]]] = sorted(kinds)
    if PUBLIC_JOB in successful and not public_seen:
        raise ValueError("missing successful public Web job log")
    if not native_seen or len(sources) != 1:
        raise ValueError("missing or mixed full native PR evidence")
    return sources.pop(), observed


def coverage(matrix: dict, observed: dict) -> dict:
    by_id: dict[str, list[str]] = defaultdict(list)
    for candidate in matrix["candidates"]:
        for operation in candidate["operations"]:
            by_id[operation].append(candidate["id"])
    if set(by_id) != set(matrix["declared_rust_contracts"]) or not set(observed) <= set(by_id):
        raise ValueError("unexpected declaration or missing operation")
    rows = []
    counts: Counter[str] = Counter()
    for op in sorted(by_id):
        jobs = observed.get(op, {})
        kinds = {kind for markers in jobs.values() for kind in markers}
        missing = [key for key, required in SIGNALS.items() if not required & kinds]
        counts.update(set(SIGNALS) - set(missing))
        paths = []
        if "independent_result" not in missing:
            paths.append("independent")
        if "composed_child_history_result_readback" in kinds:
            paths.append("composed")
        counts.update(paths)
        rows.append({"operation": op, "candidates": sorted(by_id[op]),
                     "source": matrix["declared_rust_contracts"][op],
                     "jobs": jobs, "result_paths": paths, "missing": missing})
    return {"selected": len(rows), "with_observations": len(observed),
            "with_result": sum(bool(row["result_paths"]) for row in rows),
            "composed_result": counts["composed"],
            "signals": {key: counts[key] for key in SIGNALS},
            "all_signals": sum(not row["missing"] for row in rows),
            "operations": rows}


def report(run_id: int, expected: str) -> dict:
    if run_id <= 0 or not re.fullmatch("[a-f0-9]{40}", expected):
        raise ValueError("use a numeric run ID and full PR commit SHA")
    api = f"actions/runs/{run_id}"
    run = json.loads(github(api))
    page = json.loads(github(api + "/jobs?per_page=100"))
    if run["id"] != run_id or len(page["jobs"]) != page["total_count"]:
        raise ValueError("incomplete job inventory or wrong run")
    elapsed = inspect_run(run, page["jobs"], expected)
    with zipfile.ZipFile(io.BytesIO(github(api + "/logs"))) as logs:
        # Use the tested merge tree, not the current workspace or a newer main.
        revision = json.loads(github(f"git/commits/{expected}"))
        matrix = json.loads(github(f"contents/{MATRIX.relative_to(ROOT).as_posix()}?ref={expected}"))
        data = json.loads(base64.b64decode(matrix["content"]))
        tested, observed = collect(logs, page["jobs"], set(data["declared_rust_contracts"]))
    merge = json.loads(github(f"git/commits/{tested}"))
    if (merge["tree"]["sha"] != revision["tree"]["sha"]
            or (tested != expected and expected not in [p["sha"] for p in merge["parents"]])):
        raise ValueError("tested tree differs from the requested PR head")
    return {"run": run["html_url"], "head": expected, "checkout": tested,
            "tree": merge["tree"]["sha"], "wall_seconds": elapsed,
            "within_180_seconds": elapsed <= 180, "scope": "native_ci_observations_only",
            "installed": "not_assessed", "external_providers": "not_assessed",
            "signed_release": "not_assessed", **coverage(data, observed)}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", type=int, required=True)
    parser.add_argument("--head", required=True)
    parser.add_argument("--require-signals", action="store_true")
    args = parser.parse_args()
    result = report(args.run, args.head)
    print(json.dumps(result, indent=2))
    if args.require_signals and (result["selected"] != result["all_signals"]
                                 or not result["within_180_seconds"]):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
