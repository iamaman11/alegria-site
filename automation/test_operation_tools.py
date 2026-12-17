"""Fail-closed tests for the source editor and per-operation CI report."""
import copy
import io
import json
from pathlib import Path
import tempfile
import unittest
import zipfile

from check_site_architect_action_matrix import MATRIX, describe_typed_rust_operation
from manage_operation import (
    compare_audits, describe_binding, discover_source, inspect_operations, propose, save, validated_details,
)
from report_operation_acceptance import collect, coverage, inspect_run, read_feedback, REPO
from run_scoped_cargo_feedback import GATE_A_POSITIVE_PURE, GATE_A_NEGATIVE_PURE


class OperationTools(unittest.TestCase):
    def setUp(self):
        self.data = json.loads(MATRIX.read_text(encoding="utf-8"))
        self.op = "site.project.commit@1"
        self.path = self.data["declared_rust_contracts"][self.op]

    def test_binding_names_the_rust_operation_and_disambiguates_imports(self):
        details = validated_details(self.data)
        self.assertEqual(set(details), set(self.data["declared_rust_contracts"]))
        line = describe_binding(self.op, details[self.op], self.data)
        for word in ("STATE-02", "CommitSiteProject", "SiteProjectCommitV1",
                     "SiteProjectReceiptV1", "KnowledgeSchemaFailureV1", self.path):
            self.assertIn(word, line)
        source = """use module::One as Failure;
use other::Two as Failure;
impl Operation for Example {
    type Input = Input;
    type Output = Output;
    type Failure = Failure;
    fn contract() -> OperationContract { contract("example.test") }
}
"""
        self.assertNotIn("failure_import", describe_typed_rust_operation(source, "example.test"))

    def test_inspection_requires_exact_audit_revision_and_reports_structural_matches_only(self):
        def row(name, inputs, outputs):
            return {"operation": {"id": f"planning.site_plan.{name}", "revision": 1},
                    "owner": "example", "build_id": "a" * 40, "contract_hash": "b" * 64,
                    "schema_hash": "c" * 64, "route_declared": True, "inputs": inputs,
                    "outputs": outputs, "failure": dto("failure")}

        def dto(name, revision=1):
            return {"schema_id": "planning." + name, "revision": revision, "format": "json_schema2020_12"}

        operation = "planning.site_plan.author@1"
        audit = {"schema_revision": 1, "status": "structurally_valid_only", "operations": [
            row("read", {}, {"output": dto("snapshot"), "older": dto("snapshot", 2)}),
            row("author", {"current": dto("snapshot")}, {"changes": dto("changes")}),
            row("commit", {"changes": dto("changes")}, {}),
        ]}
        report = inspect_operations(self.data, operation, audit)
        self.assertEqual(report["runtime_readiness"], "not_checked")
        self.assertEqual(report["source"]["implementation"], "AuthorSitePlan")
        self.assertEqual(report["schema_matches"], {
            "inputs": {"current": ["planning.site_plan.read@1.output"]},
            "outputs": {"changes": ["planning.site_plan.commit@1.changes"]},
        })
        self.assertEqual(inspect_operations(self.data, operation, None)["status"], "source_only")
        with self.assertRaisesRegex(ValueError, "absent from structural audit"):
            inspect_operations(self.data, None, audit)
        self.assertEqual(len(compare_audits(audit, audit)["unchanged"]), 3)
        changed = copy.deepcopy(audit)
        changed["operations"][1]["inputs"]["current"]["revision"] = 2
        diff = compare_audits(audit, changed)
        self.assertEqual(diff["status"], "diagnostic_only")
        self.assertEqual(diff["changed"], {operation: ["inputs"]})
        self.assertEqual(diff["runtime_readiness"], "not_checked")
        removed = copy.deepcopy(changed)
        removed["operations"].pop(1)
        self.assertEqual(compare_audits(audit, removed)["removed"], [operation])
        changed["operations"][1]["build_id"] = "d" * 40
        with self.assertRaisesRegex(ValueError, "one build"):
            compare_audits(audit, changed)
        audit["operations"][1]["operation"]["revision"] = 2
        with self.assertRaisesRegex(ValueError, "absent from structural audit"):
            inspect_operations(self.data, operation, audit)

    def test_preview_binding_and_shared_revision_are_not_mutations(self):
        original = copy.deepcopy(self.data)
        self.assertEqual(self.data, propose(self.data, self.op))
        self.assertEqual(self.data, propose(self.data, self.op, self.path))
        old = "knowledge.vector_candidates.search@1"
        operation = old.split("@")[0]
        used_revisions = [
            int(key.rsplit("@", 1)[1])
            for key in self.data["declared_rust_contracts"]
            if key.startswith(f"{operation}@")
        ]
        new = f"{operation}@{max(used_revisions) + 1}"
        changed = propose(self.data, new, self.data["declared_rust_contracts"][old], previous=old)
        self.assertEqual(len(changed["shared_operation_ids"][new]), 2)
        self.assertNotIn(old, changed["declared_rust_contracts"])
        self.assertNotIn(old, str(changed["candidates"]))
        with self.assertRaises(ValueError):
            validated_details(changed)  # a new revision still needs real Rust code
        self.assertEqual(self.data, original)

    def test_auto_binding_matches_only_one_exact_typed_revision(self):
        source = '''impl Operation for Example {
    type Input = Request;
    type Output = Response;
    type Failure = Failure;
    fn contract() -> OperationContract {
        pure(OperationRef { id: "example.lookup".into(), revision: 1 })
    }
}
'''
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for group, revision in (("crates", 1), ("services", 2)):
                path = root / f"app/rust/{group}/example/src/lib.rs"
                path.parent.mkdir(parents=True)
                path.write_text(source.replace("revision: 1", f"revision: {revision}"))
            self.assertEqual(discover_source("example.lookup@2", root), path.relative_to(root).as_posix())
            with self.assertRaisesRegex(ValueError, "no matching"):
                discover_source("example.lookup@3", root)
            path.write_text(path.read_text().replace("type Input = Request", "type Input = serde_json::Value"))
            with self.assertRaisesRegex(ValueError, "no matching"):
                discover_source("example.lookup@2", root)
            path.write_text(source)
            with self.assertRaisesRegex(ValueError, "ambiguous.*crates/.*services/"):
                discover_source("example.lookup@1", root)

    def test_unrelated_source_and_invalid_edits_fail(self):
        proposed = propose(self.data, "site.project.unknown@1", self.path, candidate="STATE-900")
        with self.assertRaises(ValueError):
            validated_details(proposed)
        for key, path, options in [
            ("site.bad@1", "../x.rs", {"candidate": "STATE-900"}),
            ("site.bad@1", self.path, {"candidate": "STATE-02"}),
            ("site.bad@2", self.path, {"previous": self.op}),
            (self.op, self.path, {"previous": self.op}),
        ]:
            with self.assertRaises(ValueError):
                propose(self.data, key, path, **options)

    def test_stale_write_does_not_replace_a_new_edit(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "matrix.json"
            path.write_bytes(b"edited")
            with self.assertRaises(ValueError):
                save(path, b"old", "new")
            self.assertEqual(path.read_bytes(), b"edited")
            save(path, b"edited", "new")
            self.assertEqual(path.read_bytes(), b"new")

    def test_signals_are_separate_and_revision_specific(self):
        markers = [GATE_A_POSITIVE_PURE, GATE_A_NEGATIVE_PURE]
        observed = {self.op: {"job": markers}}
        overview = coverage(self.data, observed)
        self.assertEqual(overview["with_observations"], 1)
        self.assertEqual(overview["all_signals"], 0)
        markers.append("typed_owner_diagnostic_readback")
        self.assertEqual(coverage(self.data, observed)["all_signals"], 1)
        with self.assertRaises(ValueError):
            coverage(self.data, {"site.project.commit@99": {"job": markers}})
        composed = {self.op: {"job": ["composed_child_history_result_readback"]}}
        overview = coverage(self.data, composed)
        self.assertEqual(overview["signals"]["independent_result"], 0)
        self.assertEqual(overview["composed_result"], 1)
        self.assertEqual(overview["with_result"], 1)
        composed[self.op]["another job"] = markers
        overview = coverage(self.data, composed)
        self.assertEqual(overview["with_result"], 1)
        self.assertEqual(next(r for r in overview["operations"] if r["operation"] == self.op)["result_paths"],
                         ["independent", "composed"])

    def test_public_web_requires_complete_success_and_same_native_checkout(self):
        selected = set(self.data["declared_rust_contracts"])
        public = ["web.public_page.fetch@1", "web.public_pdf.fetch@1", "web.site.crawl@1", "web.site.crawl@2",
                  "monitoring.availability.observe@2", "evidence.raw_source.register@1"]
        sha = "a" * 40
        checkout = f"time [command]/usr/bin/git log -1 --format=%H\ntime {sha}\n"
        row = {"runner": "precompiled-e2e-test-process", "exit_code": 0, "matched_tests": 1,
               "required_exact_tests": 1, "gate_a_fixture_observations": {
                   "status": "passed_fixture_suite", "operations": [
                       {"operation": public[0], "in_canonical_matrix": True, "live_acceptance": False,
                        "evidence": [GATE_A_NEGATIVE_PURE]}]}}
        native = checkout + "time CARGO_FEEDBACK_JSON=" + json.dumps(row)
        log = checkout
        for op in public:
            proof = ("verified_archive_registration_sql_receipt_both_replays" if op == public[-1]
                     else "public_https_native_child_sql_receipt_both_replays")
            for kind in (proof, "one_node_typed_result_child_readback", "validate_only_readback_and_replay"):
                log += f"time CI_GATE_A_OPERATION={op} evidence={kind}\n"
        log += "time test result: ok. 1 passed; 0 failed; 0 ignored\n"
        log += "time CI_PUBLIC_WEB_ACCEPTANCE=PASS operations=5 deployed_user_acceptance=false\n"

        def run(web_log, status="success", include_native=True):
            jobs = [{"name": "rust-pg-e2e (pg)", "conclusion": "success", "html_url": "native"},
                    {"name": "public-web-acceptance", "conclusion": status, "html_url": "web"}]
            with zipfile.ZipFile(io.BytesIO(), "w") as archive:
                if include_native:
                    archive.writestr("1_rust-pg-e2e (pg).txt", native)
                if web_log:
                    archive.writestr("2_public-web-acceptance.txt", web_log)
                return collect(archive, jobs, selected)

        tested, observed = run(log)
        self.assertEqual(tested, sha)
        self.assertEqual(set(observed), set(public))
        self.assertEqual(set(observed[public[0]]), {"native", "web"})
        self.assertEqual(coverage(self.data, observed)["signals"]["independent_result"], len(public))
        self.assertEqual(coverage(self.data, run(log, "skipped")[1])["with_result"], 0)
        for bad in ("", log.replace(sha, "b" * 40), log.replace("1 passed", "0 passed"),
                    log.replace("=PASS", "=FAIL"), log.replace("time CI_GATE", "ignored", 1),
                    log.replace("readback_and_replay", "unknown", 1)):
            with self.assertRaises(ValueError):
                run(bad)
        with self.assertRaises(ValueError):
            run(log, include_native=False)

    def test_replay_of_a_refusal_is_not_a_positive_result(self):
        for kind, validation, execution in (
            ("native_effect_refused_execution_replay", 0, 1),
            ("unadmitted_no_effect_execution_replay", 0, 1),
            ("forged_capture_no_receipt_execution_replay", 0, 1),
            ("forged_discovery_no_receipt_execution_replay", 0, 1),
            ("stub_discovery_validate_only_denied_replay", 1, 0),
            ("paid_budget_denial_native_history_both_replays_no_provider_call", 1, 1),
        ):
            with self.subTest(kind=kind):
                signals = coverage(self.data, {self.op: {"job": [kind]}})["signals"]
                self.assertEqual(signals, {
                    "independent_result": 0, "refusal": 1, "typed_diagnostic": 0,
                    "validation_replay": validation, "execution_replay": execution,
                })

    def test_refuse_failed_process_or_claim_of_live_execution(self):
        entry = {"operation": self.op, "in_canonical_matrix": True, "live_acceptance": False,
                 "evidence": [GATE_A_NEGATIVE_PURE]}
        row = {"runner": "precompiled-e2e-test-process", "exit_code": 0, "matched_tests": 1,
               "required_exact_tests": 1, "gate_a_fixture_observations": {
                   "status": "passed_fixture_suite", "operations": [entry]}}

        def read():
            return read_feedback("time CARGO_FEEDBACK_JSON=" + json.dumps(row), {self.op})

        self.assertEqual(read(), {self.op: {GATE_A_NEGATIVE_PURE}})
        entry["live_acceptance"] = True
        with self.assertRaises(ValueError):
            read()
        entry["live_acceptance"] = False
        row["exit_code"] = 1
        with self.assertRaises(ValueError):
            read()

    def test_timing_uses_full_pr_and_refuses_reruns_or_other_sha(self):
        run = {"id": 9, "repository": {"full_name": REPO}, "head_repository": {"full_name": REPO},
               "event": "pull_request", "path": ".github/workflows/ci.yml", "head_sha": "a",
               "run_attempt": 1, "status": "completed", "conclusion": "success",
               "created_at": "2026-01-01T10:00:00Z", "updated_at": "2026-01-01T10:03:01Z"}
        jobs = [{"name": "CI", "run_id": 9, "run_attempt": 1, "head_sha": "a", "conclusion": "success"}]
        self.assertEqual(inspect_run(run, jobs, "a"), 181)
        for changed in ({"head_sha": "b"}, {"event": "push"}, {"run_attempt": 2}):
            with self.assertRaises(ValueError):
                inspect_run(dict(run, **changed), jobs, "a")


if __name__ == "__main__":
    unittest.main()
