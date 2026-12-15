#!/usr/bin/env python3
"""Execute the actual protected-main CI gate against offline GitHub fixtures."""

from __future__ import annotations

import contextlib
import io
import json
import os
import textwrap
import tempfile
import unittest
import urllib.request
from pathlib import Path
from unittest.mock import patch

from ci_impact import (
    CI_PR_OWNERS, E2E_RUNNER_PARTITIONS,
)


ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/ci.yml"
MERGE = "m" * 40
SOURCE = "s" * 40
BASE = "b" * 40
JOBS = (
    "impact",
    "rust-scoped-runtime-compiler", "rust-scoped-harness-compiler",
    "architecture-and-rust", "rust-e2e-pure-owners", "rust-e2e-effect-owners", "rust-workspace-services",
    "rust-e2e-graph-harness", "rust-e2e-qdrant-harness",
    "rust-e2e-qdrant-temporal-harness", "rust-e2e-qdrant-effects-binaries",
    "rust-e2e-pg-app-harness", "rust-e2e-temporal-harness", "rust-e2e-truth-harness",
    "rust-e2e-pg-harness", "rust-e2e-outbox-harness", "rust-e2e-legacy-binaries",
    "rust-e2e-v3-binaries",
    *(f"{owner} ({name})" for owner, shards in E2E_RUNNER_PARTITIONS.items() for name in shards),
    "product-truth", "rust-security",
    "cloudflare-static-build", "stack-temporal-postgres18",
    "stack-storage-graph", "verify", "Native Windows first-site operator regression", "CI",
)


def main_gate_source() -> str:
    """Get the inline Python used by the real main-merge gate, not a duplicate."""
    lines = WORKFLOW.read_text(encoding="utf-8").splitlines()
    marker = "      - name: Verify main merge comes from a fully successful PR CI"
    if lines.count(marker) != 1:
        raise ValueError("protected main gate missing or duplicated")
    start = lines.index(marker)
    try:
        begin = lines.index("          python3 - <<'PY'", start) + 1
        end = lines.index("          PY", begin)
    except ValueError as error:
        raise ValueError("protected main gate source not found") from error
    source = textwrap.dedent("\n".join(lines[begin:end]))
    compile(source, str(WORKFLOW), "exec")
    return source


def pr_gate_source() -> str:
    """Use the actual PR aggregation script, not a hand-written approximation."""
    lines = WORKFLOW.read_text(encoding="utf-8").splitlines()
    marker = "      - name: Require every mandatory job to succeed"
    if lines.count(marker) != 1:
        raise ValueError("exact-source PR gate missing or duplicated")
    begin = lines.index("          python3 - <<'PY'", lines.index(marker)) + 1
    end = lines.index("          PY", begin)
    source = textwrap.dedent("\n".join(lines[begin:end]))
    compile(source, str(WORKFLOW), "exec")
    return source


def execute_pr_gate(
    selected: list[str], *, omitted: str | None = None,
    wrong_status: str | None = None, wrong_sha: bool = False,
) -> tuple[bool, str]:
    results = {
        name: {"result": "success" if name in selected else "skipped"}
        for name in CI_PR_OWNERS if name != omitted
    }
    results["impact"] = {"result": "success"}
    if wrong_status:
        results[wrong_status]["result"] = "skipped" if wrong_status in selected else "success"
    output = io.StringIO()
    with contextlib.redirect_stdout(output), patch.dict(os.environ, {
        "NEEDS_JSON": json.dumps(results),
        "SELECTED_CI_JOBS": json.dumps(selected),
        "CI_PLAN_SHA": "wrong" if wrong_sha else SOURCE,
        "CI_HEAD_SHA": SOURCE,
    }):
        try:
            exec(pr_gate_source(), {"__name__": "__main__"})
        except SystemExit as error:
            return False, str(error) + output.getvalue()
    return True, output.getvalue()


def execute_gate(*, equal_tree: bool = True, omit_job: str | None = None,
                 skipped_job: str | None = None, delayed_pr_indexes: int = 0,
                 missing_pr: bool = False,
                 accepted_run: bool = True,
                 scoped_matrix: bool = False,
                 scoped_matrix_name: str | None = None,
                 omit_matrix_owner: str | None = None,
                 squash: bool = False,
                 wrong_pr_base: bool = False,
                 stale_pr_base: bool = False,
                 stale_source_behind: bool = False,
                 wrong_pr_head: bool = False,
                 no_parents: bool = False,
                 catalog_preflight: bool = True,
                 scoped_release: bool = False,
                 event: str = "push") -> tuple[bool, str, set[str]]:
    calls: set[str] = set()
    # Full CI has its scoped compiler owners explicitly skipped. A scoped
    # accepted PR has them successful; both outcomes are individually gated
    # by the PR's exact source-owned CI impact report before main promotion.
    scoped_compilers = {"rust-scoped-runtime-compiler", "rust-scoped-harness-compiler"}
    jobs = [{"name": name, "conclusion": "skipped" if name == skipped_job or name in scoped_compilers
             else "success"}
            for name in JOBS if name != omit_job
            and not (omit_matrix_owner and name.startswith(omit_matrix_owner + " ("))
            and not (scoped_matrix and any(name.startswith(owner + " (")
                                           for owner in E2E_RUNNER_PARTITIONS))]
    if scoped_matrix:
        jobs += [{"name": (name if scoped_matrix_name is None
                          else f"{name} ({scoped_matrix_name})"), "conclusion": "skipped"}
                 for name in E2E_RUNNER_PARTITIONS]
    if scoped_release:
        for job in jobs:
            if job["name"] in ("rust-e2e-pure-owners", "rust-e2e-effect-owners",
                               "rust-e2e-v3-binaries", "rust-e2e-legacy-binaries"):
                job["conclusion"] = "skipped"
    for job in jobs:
        if job["name"] == "CI":
            job["steps"] = [{"name": name, "conclusion": (
                "success" if catalog_preflight and not scoped_release else "skipped"
            )} for name in ("Assemble and audit complete native catalog before release",
                            "Preserve complete native PR catalog preflight evidence")]
    responses = {
        f"commits/{MERGE}": {"parents": ([] if no_parents else
                                         [{"sha": BASE}] if squash else
                                         [{"sha": BASE}, {"sha": SOURCE}])},
        f"commits/{MERGE}/pulls": [{"merged_at": "2026-11-20T21:00:00Z",
                                      "merge_commit_sha": MERGE,
                                      "head": {"sha": "w" * 40 if wrong_pr_head else SOURCE},
                                      "base": {"ref": "main", "sha": "x" * 40 if wrong_pr_base or stale_pr_base else BASE},
                                      "number": 38}],
        f"compare/{'x' * 40}...{BASE}?per_page=1": {
            "merge_base_commit": {"sha": "x" * 40 if stale_pr_base else "z" * 40},
            "behind_by": 0 if stale_pr_base else 1,
            "status": "ahead" if stale_pr_base else "diverged",
        },
        f"compare/{BASE}...{SOURCE}?per_page=1": {
            "merge_base_commit": {"sha": "z" * 40 if stale_source_behind else BASE},
            "behind_by": 1 if stale_source_behind else 0,
            "status": "diverged" if stale_source_behind else "ahead",
        },
        f"git/commits/{MERGE}": {"tree": {"sha": "a" * 40}},
        f"git/commits/{SOURCE}": {"tree": {"sha": ("a" if equal_tree else "c") * 40}},
        f"actions/runs?head_sha={SOURCE}&per_page=100": {"workflow_runs": ([{
            "head_sha": SOURCE, "event": "pull_request", "name": "ci",
            "status": "completed", "conclusion": "success", "id": 42,
        }] if accepted_run else [])},
        "actions/runs/42/jobs?per_page=100": {"jobs": jobs},
    }
    base_url = "https://api.github.com/repos/iamaman11/alegria-site/"
    pr_queries = 0

    def urlopen(request: urllib.request.Request, *, timeout: int) -> io.BytesIO:
        nonlocal pr_queries
        if timeout != 20 or not request.full_url.startswith(base_url):
            raise AssertionError("unexpected GitHub request")
        path = request.full_url[len(base_url):]
        calls.add(path)
        if path not in responses:
            raise AssertionError(f"unknown GitHub endpoint: {path}")
        if path == f"commits/{MERGE}/pulls":
            pr_queries += 1
            if missing_pr or pr_queries <= delayed_pr_indexes:
                return io.BytesIO(b"[]")
        return io.BytesIO(json.dumps(responses[path]).encode("utf-8"))

    output = io.StringIO()
    with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stdout(output), patch.dict(os.environ, {
        "REPO_NAME": "iamaman11/alegria-site", "MERGE_SHA": MERGE,
        "GITHUB_TOKEN": "offline-test-token", "GITHUB_EVENT_NAME": event,
        "GITHUB_OUTPUT": str(Path(directory) / "outputs"),
    }), patch("urllib.request.urlopen", side_effect=urlopen), patch("time.sleep") as sleep:
        try:
            exec(main_gate_source(), {"__name__": "__main__"})
        except SystemExit as failure:
            if delayed_pr_indexes and not missing_pr:
                assert sleep.call_count == min(delayed_pr_indexes, 10)
            return False, str(failure), calls
    if delayed_pr_indexes:
        assert sleep.call_count == min(delayed_pr_indexes, 10)
    return True, output.getvalue(), calls


class MainMergeProvenanceTests(unittest.TestCase):
    def test_protected_main_gate_imports_its_exact_checked_out_source_registry(self) -> None:
        # This gate runs on PR *and* accepted-main push. Its matrix owner
        # import must never depend on the PR-only checkout that existed
        # before sharding; that would block the signed-artifact release.
        source = WORKFLOW.read_text(encoding="utf-8")
        checkout = "      - name: Checkout exact CI plan owner registry\n"
        marker = "      - name: Require every mandatory job to succeed\n"
        self.assertEqual(source.count(checkout), 1)
        _, after = source.split(checkout, 1)
        checkout_step = after.split(marker, 1)[0]
        self.assertIn("uses: actions/checkout@v7", checkout_step)
        self.assertIn("ref: ${{ github.sha }}", checkout_step)
        self.assertNotIn("if: github.event_name == 'pull_request'", checkout_step)
        self.assertIn("from ci_impact import E2E_RUNNER_PARTITIONS", main_gate_source())
        self.assertIn("matrix_owners = {owner: set(shards) for owner, shards in E2E_RUNNER_PARTITIONS.items()}", main_gate_source())

    def test_identical_git_trees_and_all_required_green_jobs_accept_without_build(self) -> None:
        ok, message, calls = execute_gate()
        self.assertTrue(ok, message)
        self.assertIn("CI_GATE=PASS", message)
        self.assertIn(f"git/commits/{MERGE}", calls)
        self.assertIn(f"git/commits/{SOURCE}", calls)

    def test_full_release_requires_catalog_preflight_and_uses_only_push(self) -> None:
        ok, message, _ = execute_gate(catalog_preflight=False)
        self.assertFalse(ok, message)
        self.assertIn("complete native catalog preflight", message)
        for kwargs, expected in (({}, "true"), ({"scoped_release": True}, "false"),
                                 ({"event": "workflow_dispatch"}, "false")):
            with self.subTest(kwargs=kwargs):
                ok, message, _ = execute_gate(**kwargs)
                self.assertTrue(ok, message)
                self.assertIn("site_architect_release=" + expected, message)

    def test_exact_github_squash_is_accepted_with_its_independent_tested_head(self) -> None:
        ok, message, calls = execute_gate(squash=True)
        self.assertTrue(ok, message)
        self.assertIn(f"git/commits/{SOURCE}", calls)
        self.assertIn(f"actions/runs?head_sha={SOURCE}&per_page=100", calls)

    def test_refreshed_pr_accepts_stale_base_only_with_git_ancestry(self) -> None:
        for squash in (True, False):
            with self.subTest(squash=squash):
                ok, message, calls = execute_gate(squash=squash, stale_pr_base=True)
                self.assertTrue(ok, message)
                self.assertIn("CI_GATE_STALE_BASE=VERIFIED", message)
                self.assertIn(f"compare/{'x' * 40}...{BASE}?per_page=1", calls)
                self.assertIn(f"compare/{BASE}...{SOURCE}?per_page=1", calls)
                self.assertIn(f"git/commits/{SOURCE}", calls)
                self.assertIn(f"actions/runs?head_sha={SOURCE}&per_page=100", calls)

    def test_stale_base_does_not_bypass_ancestry_tree_or_ci(self) -> None:
        for params in (
            {"stale_source_behind": True},
            {"equal_tree": False},
            {"accepted_run": False},
            {"omit_job": "verify"},
            {"missing_pr": True},
        ):
            with self.subTest(params=params):
                ok, message, _ = execute_gate(squash=True, stale_pr_base=True, **params)
                self.assertFalse(ok, message)

    def test_squash_rejects_unproven_or_wrong_base_and_mismatched_tree(self) -> None:
        for params in (
            {"squash": True, "missing_pr": True},
            {"squash": True, "wrong_pr_base": True},
            {"squash": True, "equal_tree": False},
            {"squash": True, "accepted_run": False},
            {"squash": True, "no_parents": True},
            {"wrong_pr_base": True},
            {"wrong_pr_head": True},
        ):
            with self.subTest(params=params):
                ok, message, _ = execute_gate(**params)
                self.assertFalse(ok, message)

    def test_different_merge_tree_rejects_previous_pr_proof(self) -> None:
        ok, message, _ = execute_gate(equal_tree=False)
        self.assertFalse(ok)
        self.assertIn("merge tree differs", message)

    def test_missing_owner_job_rejects_previous_pr_proof(self) -> None:
        ok, message, _ = execute_gate(omit_job="product-truth")
        self.assertFalse(ok)
        self.assertIn("did not pass every mandatory owner", message)

    def test_missing_verify_owner_rejects_previous_pr_proof(self) -> None:
        ok, message, _ = execute_gate(omit_job="verify")
        self.assertFalse(ok)
        self.assertIn("did not pass every mandatory owner", message)

    def test_missing_precompiled_e2e_or_verified_binary_owner_blocks_merge(self) -> None:
        for omitted in (
            "rust-scoped-runtime-compiler", "rust-scoped-harness-compiler",
            "rust-e2e-graph-harness", "rust-e2e-qdrant-harness",
            "rust-e2e-qdrant-temporal-harness", "rust-e2e-qdrant-effects-binaries",
            "rust-e2e-pg-app-harness",
            "rust-e2e-temporal-harness", "rust-e2e-pg-harness", "rust-e2e-outbox-harness",
            "rust-e2e-legacy-binaries", "rust-e2e-v3-binaries", "rust-e2e-truth-harness",
        ):
            with self.subTest(omitted=omitted):
                ok, message, _ = execute_gate(omit_job=omitted)
                self.assertFalse(ok)
                self.assertIn("did not pass every mandatory owner", message)

    def test_matrix_real_e2e_shards_are_all_green_and_scoped_skip_is_explicit(self) -> None:
        ok, message, _ = execute_gate()
        self.assertTrue(ok, message)
        for name in (None, "", "not_applicable"):
            with self.subTest(scoped_display=name):
                ok, message, _ = execute_gate(scoped_matrix=True, scoped_matrix_name=name)
                self.assertTrue(ok, message)
        ok, message, _ = execute_gate(scoped_matrix=True, scoped_matrix_name="unknown")
        self.assertFalse(ok)
        self.assertIn("unrecognized E2E shard", message)
        for omitted in E2E_RUNNER_PARTITIONS:
            with self.subTest(omitted=omitted):
                ok, message, _ = execute_gate(omit_matrix_owner=omitted)
                self.assertFalse(ok)
                self.assertIn("neither selected shards", message)
        for skipped in ("rust-graph-e2e (graph)", "rust-qdrant-e2e (qdrant_knowledge)",
                        "rust-pg-app-e2e (pg_app_truth)", "rust-temporal-v3-e2e (temporal_pure)",
                        *(f"{owner} ({shard})" for owner in ("rust-pg-e2e", "rust-pg-local-e2e")
                          for shard in E2E_RUNNER_PARTITIONS[owner]),
                        "rust-truth-e2e (truth_certification)"):
            with self.subTest(skipped=skipped):
                ok, message, _ = execute_gate(skipped_job=skipped)
                self.assertFalse(ok)
                self.assertIn("did not pass all selected E2E shards", message)

    def test_fresh_merge_waits_for_github_pr_indexing_then_accepts(self) -> None:
        ok, message, _ = execute_gate(delayed_pr_indexes=2)
        self.assertTrue(ok, message)
        self.assertIn("CI_GATE=PASS", message)

    def test_permanently_missing_pr_fails_closed_after_bounded_poll(self) -> None:
        ok, message, _ = execute_gate(missing_pr=True)
        self.assertFalse(ok)
        self.assertIn("merge commit does not match one accepted PR head", message)

    def test_no_accepted_exact_head_run_rejects_reuse(self) -> None:
        ok, message, _ = execute_gate(accepted_run=False)
        self.assertFalse(ok)
        self.assertIn("no successful full CI", message)

    def test_optional_skipped_job_requires_previous_green_pr_aggregate(self) -> None:
        ok, message, _ = execute_gate(skipped_job="stack-storage-graph")
        self.assertTrue(ok, message)
        ok, message, _ = execute_gate(skipped_job="impact")
        self.assertFalse(ok)
        self.assertIn("impact selector or aggregate gate", message)


class PrSelectedOwnersGateTests(unittest.TestCase):
    def test_docs_only_skips_every_unneeded_owner_without_docker(self) -> None:
        ok, message = execute_pr_gate([])
        self.assertTrue(ok, message)
        self.assertIn("CI_GATE=PASS", message)

    def test_full_unknown_impact_requires_all_real_owners(self) -> None:
        ok, message = execute_pr_gate(list(CI_PR_OWNERS))
        self.assertTrue(ok, message)

    def test_missing_owner_or_wrong_sha_fails_closed(self) -> None:
        for params in ({"omitted": "stack-storage-graph"}, {"omitted": "rust-e2e-pure-owners"},
                       {"omitted": "rust-e2e-effect-owners"}, {"omitted": "rust-workspace-services"}, {"wrong_sha": True}):
            with self.subTest(params=params):
                ok, message = execute_pr_gate([], **params)
                self.assertFalse(ok)
                self.assertIn("CI_GATE=FAIL", message)

    def test_selected_skipped_or_unselected_executed_fails_closed(self) -> None:
        for selected, wrong in [(["architecture-and-rust"], "architecture-and-rust"),
                                (["rust-e2e-pure-owners"], "rust-e2e-pure-owners"),
                                (["rust-e2e-effect-owners"], "rust-e2e-effect-owners"),
                                (["rust-workspace-services"], "rust-workspace-services"),
                                ([], "cloudflare-static-build")]:
            with self.subTest(wrong=wrong):
                ok, message = execute_pr_gate(selected, wrong_status=wrong)
                self.assertFalse(ok)
                self.assertIn("CI_GATE=FAIL", message)


if __name__ == "__main__":
    unittest.main()
