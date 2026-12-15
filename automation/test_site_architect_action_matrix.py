#!/usr/bin/env python3
"""Negative tests for source-derived #94 planning matrix drift detection."""

from __future__ import annotations

import copy
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import audit_operation_inventory as ledger
from assemble_site_architect_release_catalog import (
    compare_release_audits, previous_release_catalog, PUBLISHING_CUTOVER_SOURCE, PUBLISHING_RETIREMENTS,
)
from check_site_architect_action_matrix import (
    MATRIX, ROOT, audit_operations, coverage, declared_catalog_routes, describe_typed_rust_operation, validate,
)


class ExplicitRevisionSourceTests(unittest.TestCase):
    def test_explicit_revision_matches_exact_operation_ref(self) -> None:
        source = """
impl Operation for Example {
    type Input = ExampleInput;
    type Output = ExampleOutput;
    type Failure = ExampleFailure;
    fn contract() -> OperationContract {
        OperationContract::pure_single_port(
            OperationRef { id: "example.validate".into(), revision: 2 },
            owner(), input(), output(),
        )
    }
}
"""
        self.assertEqual("ExampleInput",
                         describe_typed_rust_operation(source, "example.validate", 2)["input"])
        previous = (source.replace("Example {", "Previous {")
                    .replace("ExampleInput", "PreviousInput").replace("revision: 2", "revision: 1"))
        for combined in (source + previous, previous + source):
            for revision, expected in ((1, "PreviousInput"), (2, "ExampleInput")):
                self.assertEqual(expected, describe_typed_rust_operation(
                    combined, "example.validate", revision)["input"])
        for ambiguous in (source + source, previous + source.replace("revision: 2", "revision: R")):
            with self.assertRaisesRegex(ValueError, "exactly one matching"):
                describe_typed_rust_operation(ambiguous, "example.validate", 2)
        with self.assertRaisesRegex(ValueError, "exactly one matching"):
            describe_typed_rust_operation(previous + source, "example.validate", 3)
        for revision in (1, 3):
            with self.assertRaisesRegex(ValueError, "revision differs"):
                describe_typed_rust_operation(source, "example.validate", revision)
        with self.assertRaisesRegex(ValueError, "exact literal versioned"):
            describe_typed_rust_operation(
                source.replace('OperationRef { id: "example.validate".into(), revision: 2 }',
                               '"example.validate"'), "example.validate", 2)


class ReleaseCompatibilityTests(unittest.TestCase):
    OLD = "a" * 40
    NEW = "b" * 40

    @staticmethod
    def report(source: str, *revisions: int) -> dict:
        dto = {"schema_id": "knowledge.schema", "revision": 1, "format": "json_schema2020_12"}
        return {"schema_revision": 1, "status": "structurally_valid_only",
                "operations": [{
                    "operation": {"id": "knowledge.schema.validate", "revision": revision},
                    "owner": "truth", "build_id": source, "route_declared": True,
                    "contract_hash": "1" * 64, "schema_hash": "2" * 64,
                    "inputs": {"input": dto}, "outputs": {"output": dto}, "failure": dto,
                } for revision in revisions]}

    def compare(self, before: dict, after: dict) -> dict:
        return compare_release_audits(before, self.OLD, after, self.NEW)

    def test_build_change_is_not_contract_change(self) -> None:
        result = self.compare(self.report(self.OLD, 1), self.report(self.NEW, 1))
        self.assertEqual(["knowledge.schema.validate@1"], result["unchanged"])
        self.assertEqual("not_checked", result["runtime_readiness"])
        self.assertEqual("requires_owner_review", result["semantic_compatibility"])

    def test_exact_revision_rejects_contract_schema_port_and_owner_drift(self) -> None:
        for field, value in (("contract_hash", "3" * 64), ("schema_hash", "4" * 64),
                             ("owner", "other"), ("inputs", {}), ("outputs", {}),
                             ("failure", {"schema_id": "knowledge.failure", "revision": 2,
                                          "format": "json_schema2020_12"})):
            with self.subTest(field=field):
                after = self.report(self.NEW, 1)
                after["operations"][0][field] = value
                with self.assertRaisesRegex(ValueError, "knowledge.schema.validate@1: same revision changed"):
                    self.compare(self.report(self.OLD, 1), after)

    def test_new_revision_can_replace_old_without_silent_recipe_migration(self) -> None:
        result = self.compare(self.report(self.OLD, 1), self.report(self.NEW, 2))
        self.assertEqual(["knowledge.schema.validate@2"], result["added"])
        self.assertEqual([{"operation": "knowledge.schema.validate@1",
                           "successors": ["knowledge.schema.validate@2"],
                           "saved_recipe": "incompatible_requires_explicit_revision"}],
                         result["retired_revisions"])

    def test_keep_old_revision_requires_unchanged_contract(self) -> None:
        after = self.report(self.NEW, 1, 2)
        after["operations"][0]["schema_hash"] = "3" * 64
        with self.assertRaisesRegex(ValueError, "same revision changed"):
            self.compare(self.report(self.OLD, 1), after)

    def test_missing_operation_and_downgrade_fail_closed(self) -> None:
        after = self.report(self.NEW, 2)
        after["operations"][0]["operation"]["id"] = "knowledge.claims.validate"
        with self.assertRaisesRegex(ValueError, "reviewed retirement required"):
            self.compare(self.report(self.OLD, 1), after)
        with self.assertRaisesRegex(ValueError, "lower revision introduced"):
            self.compare(self.report(self.OLD, 2), self.report(self.NEW, 1, 2))

    def test_reviewed_publishing_retirement_is_exact_baseline_only(self) -> None:
        operation = "publishing.render_candidate@1"
        contract_hash, schema_hash, successors, _ = PUBLISHING_RETIREMENTS[operation]
        before = self.report(PUBLISHING_CUTOVER_SOURCE, 1)
        before["operations"][0].update(
            operation={"id": operation.rsplit("@", 1)[0], "revision": 1},
            contract_hash=contract_hash, schema_hash=schema_hash,
        )
        after = self.report(self.NEW, *([1] * len(successors)))
        for row, successor in zip(after["operations"], successors, strict=True):
            name, revision = successor.rsplit("@", 1)
            row["operation"] = {"id": name, "revision": int(revision)}
        result = compare_release_audits(before, PUBLISHING_CUTOVER_SOURCE, after, self.NEW)
        self.assertEqual(result["retired_operations"][0]["saved_recipe"], "incompatible_requires_reauthoring")
        for field in ("schema_hash", "contract_hash"):
            bad = copy.deepcopy(before)
            bad["operations"][0][field] = "9" * 64
            with self.assertRaisesRegex(ValueError, "reviewed retirement does not match"):
                compare_release_audits(bad, PUBLISHING_CUTOVER_SOURCE, after, self.NEW)
        with self.assertRaisesRegex(ValueError, "replacement inventory"):
            compare_release_audits(before, PUBLISHING_CUTOVER_SOURCE,
                                   {**after, "operations": after["operations"][:1]}, self.NEW)
        bad = copy.deepcopy(before)
        bad["operations"][0]["build_id"] = self.OLD
        with self.assertRaisesRegex(ValueError, "reviewed retirement required"):
            self.compare(bad, after)

    def test_malformed_duplicate_or_mixed_build_audit_rejected(self) -> None:
        for field, value in (("build_id", self.OLD), ("route_declared", False),
                             ("schema_hash", "unverified")):
            with self.subTest(field=field):
                after = self.report(self.NEW, 1)
                after["operations"][0][field] = value
                with self.assertRaises(ValueError):
                    self.compare(self.report(self.OLD, 1), after)
        with self.assertRaisesRegex(ValueError, "duplicate audited operation"):
            self.compare(self.report(self.OLD, 1), self.report(self.NEW, 1, 1))


class PriorReleaseSelectionTests(unittest.TestCase):
    REPO = "example/site"
    SOURCE = "b" * 40
    PREVIOUS = "a" * 40

    def select(self, destination: Path, *, expired: bool = False,
               event: str = "workflow_dispatch", previous_event: str = "workflow_dispatch") -> tuple:
        current = {"head_sha": "e" * 40 if event == "pull_request" else self.SOURCE,
                   "head_branch": "candidate" if event == "pull_request" else "main",
                   "event": event, "workflow_id": 7, "run_number": 10}
        runs = [{"id": 9, "run_number": 9, "head_sha": "c" * 40,
                 "event": "push", "head_branch": "main"},
                {"id": 8, "run_number": 8, "head_sha": self.PREVIOUS,
                 "event": previous_event, "head_branch": "main"},
                {"id": 7, "run_number": 7, "head_sha": "d" * 40,
                 "event": "workflow_dispatch", "head_branch": "main"}]

        def pages(endpoint: str) -> list[dict]:
            if "/workflows/7/runs?" in endpoint:
                return [{"workflow_runs": runs}]
            if "/runs/9/jobs?" in endpoint:
                return [{"jobs": [{"name": "package-site-architect", "conclusion": "skipped"}]}]
            if "/runs/8/jobs?" in endpoint:
                return [{"jobs": [{"name": "package-site-architect", "conclusion": "success"}]}]
            if "/runs/8/artifacts?" in endpoint:
                return [{"artifacts": [
                    {"name": f"site-architect-catalog-{self.PREVIOUS}", "expired": expired},
                    {"name": f"site-architect-images-{self.PREVIOUS}", "expired": False},
                ]}]
            self.fail(f"unexpected API call or older release fallback: {endpoint}")

        def capture(args: list[str], **kwargs: object) -> bytes:
            if args[:2] == ["gh", "api"]:
                self.assertEqual(["gh", "api", f"repos/{self.REPO}/actions/runs/10"], args)
                return json.dumps(current).encode()
            if args == ["git", "rev-parse", "HEAD"]:
                return self.SOURCE.encode()
            if args == ["git", "rev-parse", "HEAD^2"]:
                return current["head_sha"].encode()
            if args[:2] == ["git", "merge-base"]:
                self.assertEqual(["git", "merge-base", "--is-ancestor", self.PREVIOUS, self.SOURCE], args)
                return b""
            if args[:3] == ["gh", "run", "download"]:
                self.assertIn(f"site-architect-catalog-{self.PREVIOUS}", args)
                self.assertEqual("8", args[3])
                (destination / "trusted-owner-catalog.json").write_bytes(b"fixture")
                return b""
            if args[:3] == ["gh", "attestation", "verify"]:
                self.assertIn(self.PREVIOUS, args)
                self.assertIn(f"{self.REPO}/.github/workflows/ci.yml", args)
                self.assertIn("refs/heads/main", args)
                self.assertIn("--deny-self-hosted-runners", args)
                return b""
            self.fail(f"unexpected release command: {args}")

        with patch.dict(os.environ, {"GITHUB_REPOSITORY": self.REPO, "GITHUB_RUN_ID": "10",
                                     "GITHUB_BASE_REF": "main"}), \
                patch("assemble_site_architect_release_catalog.gh_pages", side_effect=pages), \
                patch("assemble_site_architect_release_catalog.capture", side_effect=capture) as commands:
            selected = previous_release_catalog(destination, self.SOURCE)
            self.assertEqual(6 if event == "pull_request" else 4, commands.call_count)
            return selected

    def test_select_latest_successful_package_and_attest(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual((self.PREVIOUS, 8, Path(directory) / "trusted-owner-catalog.json"),
                             self.select(Path(directory)))

    def test_pr_merge_and_main_push_use_same_signed_baseline(self) -> None:
        for event in ("pull_request", "push"):
            with self.subTest(event=event), tempfile.TemporaryDirectory() as directory:
                self.assertEqual((self.PREVIOUS, 8, Path(directory) / "trusted-owner-catalog.json"),
                                 self.select(Path(directory), event=event, previous_event="push"))

    def test_expired_latest_never_falls_back_to_full_archive_or_older_release(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaisesRegex(ValueError, "previous release 8 catalog unavailable"):
                self.select(Path(directory), expired=True)


class ActionMatrixTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.source_rows, source_errors = ledger.candidates()
        cls.phases, phase_errors = ledger.legacy_phases()
        if source_errors or phase_errors:
            raise AssertionError(source_errors + phase_errors)
        cls.original = json.loads(MATRIX.read_text(encoding="utf-8"))

    @property
    def action_count(self) -> int:
        return len({op for row in self.original["candidates"] for op in row["operations"]})

    def check(self, manifest: dict) -> list[str]:
        return validate(manifest, self.source_rows, self.phases)

    def check_mutated_rust_declaration(
        self, operation: str, old: str, new: str,
    ) -> list[str]:
        """Source-only mutation, without changing even a temporary repository file."""
        source = ROOT / self.original["declared_rust_contracts"][operation]
        actual_read_text = Path.read_text
        original = actual_read_text(source, encoding="utf-8")
        self.assertIn(old, original)

        def read_text(path: Path, *args: object, **kwargs: object) -> str:
            result = actual_read_text(path, *args, **kwargs)
            if path == source:
                return original.replace(old, new, 1)
            return result

        with patch.object(Path, "read_text", read_text):
            return self.check(self.original)

    def test_canonical_52_by_source_and_22_legacy_phases(self) -> None:
        self.assertEqual([], self.check(self.original))
        self.assertEqual(len(self.original["candidates"]),
                         len({row["id"] for row in self.original["candidates"]}))
        self.assertTrue({row["id"] for row in self.source_rows}
                        <= {row["id"] for row in self.original["candidates"]})
        self.assertEqual(22, len(self.original["legacy_phase_mapping"]))

    def test_coverage_distinguishes_rust_declaration_from_v3_evidence(self) -> None:
        report = coverage(self.original, {"acquisition.classify_source_page@1"})
        rows = {row["operation"]: row for row in report["operations"]}
        self.assertEqual(3, report["schema_revision"])
        self.assertEqual("planning_and_structural_evidence_only", report["status"])
        self.assertEqual({"proposed_actions": self.action_count, "rust_source_declared": len(self.original["declared_rust_contracts"]),
                          "v3_reported_for_source_declared": 1,
                          "owner_route_declared_in_structural_audit": 0,
                          "runtime_ready": 0}, report["summary"])
        self.assertEqual(self.action_count, len(rows))
        self.assertTrue(rows["acquisition.classify_source_page@1"]["v3_catalog_evidence"])
        self.assertFalse(rows["acquisition.classify_source_page@1"]["owner_route_declared"])
        self.assertEqual("v3_structural_report_only", rows["acquisition.classify_source_page@1"]["evidence_stage"])
        self.assertEqual("rust_source_declaration_only", rows["truth.judge_completeness@1"]["evidence_stage"])
        self.assertEqual("rust_source_declaration_only", rows["publishing.rebuild_impact.detect@1"]["evidence_stage"])
        self.assertEqual(self.action_count, len(self.original["declared_rust_contracts"]) + len(self.original["proposed_ports"]))
        for operation in self.original["proposed_ports"]:
            self.assertEqual("proposed_port_only", rows[operation]["evidence_stage"])
            self.assertFalse(rows[operation]["rust_declaration"])
        self.assertTrue(rows["truth.judge_completeness@1"]["rust_declaration"])
        self.assertFalse(rows["truth.judge_completeness@1"]["v3_catalog_evidence"])
        self.assertTrue(all(row["readiness"] == "not_ready" for row in rows.values()))
        self.assertTrue(all("independent_runtime_admission_and_execution_receipt" in row["missing_evidence"]
                            for row in rows.values()))

    def test_exact_source_dto_evidence_is_derived_for_all_55_actions(self) -> None:
        details: dict[str, dict] = {}
        self.assertEqual([], validate(self.original, self.source_rows, self.phases,
                                      source_details=details))
        self.assertEqual(set(self.original["declared_rust_contracts"]), set(details))
        report = coverage(self.original, set(), source_details=details)
        for row in report["operations"]:
            with self.subTest(operation=row["operation"]):
                detail = row["source_contract"]
                if not row["rust_declaration"]:
                    self.assertIsNone(detail)
                    continue
                self.assertEqual(self.original["declared_rust_contracts"][row["operation"]],
                                 detail["path"])
                self.assertRegex(detail["source_text_sha256"], r"^[0-9a-f]{64}$")
                for direction in ("input", "output", "failure"):
                    self.assertTrue(detail[direction])
                self.assertEqual("not_ready", row["readiness"])
        self.assertEqual("ClassifySourcePageInput", details["acquisition.classify_source_page@1"]["input"])
        self.assertEqual("Infallible", details["acquisition.classify_source_page@1"]["failure"])

    def test_every_action_reports_individual_diagnostic_evidence_gaps(self) -> None:
        report = coverage(self.original, set(self.original["declared_rust_contracts"]),
                          set(self.original["declared_rust_contracts"]))
        required = {
            "owner_validate_only_positive_and_invalid_input",
            "one_node_temporal_start_and_typed_output",
            "typed_failure_wire_and_owner_error_code",
            "independent_server_history_and_receipt_readback",
            "history_replay",
            "operation_specific_negative_and_effect_fence_checks",
        }
        self.assertEqual(self.action_count, len(report["operations"]))
        for row in report["operations"]:
            with self.subTest(operation=row["operation"]):
                self.assertTrue(required.issubset(row["missing_evidence"]))
                self.assertEqual("not_ready", row["readiness"])
        self.assertEqual(0, report["summary"]["runtime_ready"])

    @staticmethod
    def structural_audit() -> dict:
        dto = {"schema_id": "acquisition.example_v1", "revision": 1, "format": "json_schema2020_12"}
        return {
            "schema_revision": 1,
            "status": "structurally_valid_only",
            "operations": [{
                "operation": {"id": "acquisition.classify_source_page", "revision": 1},
                "owner": "acquisition",
                "build_id": "0123456789abcdef0123456789abcdef01234567",
                "contract_hash": "contract-hash",
                "schema_hash": "schema-hash",
                "route_declared": False,
                "inputs": {"source": dto},
                "outputs": {"classification": dto},
                "failure": dto,
            }],
        }

    def test_complete_v3_audit_report_is_structural_only(self) -> None:
        self.assertEqual({"acquisition.classify_source_page@1"}, audit_operations(self.structural_audit()))

    def test_declared_route_is_not_live_execution_or_user_readiness(self) -> None:
        report = self.structural_audit()
        report["operations"][0]["route_declared"] = True
        audited = audit_operations(report)
        routes = declared_catalog_routes(report)
        coverage_report = coverage(self.original, audited, routes)
        self.assertEqual({"acquisition.classify_source_page@1"}, routes)
        self.assertEqual(1, coverage_report["summary"]["owner_route_declared_in_structural_audit"])
        self.assertEqual(0, coverage_report["summary"]["runtime_ready"])
        row = next(row for row in coverage_report["operations"]
                   if row["operation"] == "acquisition.classify_source_page@1")
        self.assertTrue(row["owner_route_declared"])
        self.assertEqual("not_ready", row["readiness"])
        self.assertIn("installed_owner_route_and_build_attestation", row["missing_evidence"])
        self.assertIn("independent_runtime_admission_and_execution_receipt", row["missing_evidence"])
        self.assertIn("authenticated_user_start_and_readback", row["missing_evidence"])

    def test_caller_claimed_runtime_attestation_is_not_structural_evidence(self) -> None:
        for changed_field, value in (
            ("runtime_ready", True),
            ("owner_receipt_verified", "provider_verified"),
            ("installed_build_attested", True),
        ):
            with self.subTest(changed_field=changed_field):
                report = self.structural_audit()
                report["operations"][0]["route_declared"] = True
                report["operations"][0][changed_field] = value
                with self.assertRaisesRegex(ValueError, "incomplete or unrecognized"):
                    audit_operations(report)

        report = self.structural_audit()
        report["status"] = "runtime_verified"
        with self.assertRaisesRegex(ValueError, "expected a V1 structural"):
            audit_operations(report)

    def test_caller_audit_cannot_turn_a_proposed_only_port_into_rust_contract(self) -> None:
        report = self.structural_audit()
        report["operations"][0]["operation"]["id"] = "publishing.rebuild_impact.detect"
        report["operations"][0]["route_declared"] = True
        audited = audit_operations(report)
        # Exercise the historical proposed-only state with a synthetic
        # manifest; the canonical matrix now has all 55 declarations.
        proposed = copy.deepcopy(self.original)
        proposed["declared_rust_contracts"].pop("publishing.rebuild_impact.detect@1")
        result = coverage(proposed, audited, declared_catalog_routes(report))
        row = next(row for row in result["operations"]
                   if row["operation"] == "publishing.rebuild_impact.detect@1")
        self.assertFalse(row["rust_declaration"])
        self.assertFalse(row["v3_catalog_evidence"])
        self.assertFalse(row["owner_route_declared"])
        self.assertIn("rust_contract_declaration", row["missing_evidence"])

    def test_missing_v3_failure_descriptor_cannot_count_as_evidence(self) -> None:
        report = self.structural_audit()
        del report["operations"][0]["failure"]
        with self.assertRaisesRegex(ValueError, "incomplete or unrecognized"):
            audit_operations(report)

    def test_malformed_v3_port_and_build_are_rejected(self) -> None:
        for field, value in (("route_declared", "false"), ("build_id", "caller-selected"),
                             ("inputs", []), ("outputs", []),
                             ("inputs", {"source": {"schema_id": "x", "revision": 0,
                                                    "format": "json_schema2020_12"}})):
            with self.subTest(field=field):
                report = self.structural_audit()
                report["operations"][0][field] = value
                with self.assertRaises(ValueError):
                    audit_operations(report)

    def test_zero_port_operations_are_valid_structural_shapes(self) -> None:
        # The native owner V3 verifier must compare exact V2 port identities;
        # a generic audit must not ban legitimate zero-input or zero-output tools.
        for direction in ("inputs", "outputs"):
            with self.subTest(direction=direction):
                report = self.structural_audit()
                report["operations"][0][direction] = {}
                self.assertEqual(
                    {"acquisition.classify_source_page@1"}, audit_operations(report)
                )

    def test_duplicate_audited_operation_is_rejected(self) -> None:
        report = self.structural_audit()
        report["operations"].append(copy.deepcopy(report["operations"][0]))
        with self.assertRaisesRegex(ValueError, "duplicate audited operation"):
            audit_operations(report)

    def test_per_operation_v3_gate_fails_closed_but_does_not_block_planned_ports(self) -> None:
        script = Path(__file__).with_name("check_site_architect_action_matrix.py")
        with tempfile.TemporaryDirectory() as folder:
            audit_file = Path(folder) / "audit.json"
            audit_file.write_text(json.dumps(self.structural_audit()), encoding="utf-8")
            base = [sys.executable, str(script), "--catalog-audit", str(audit_file)]
            passing = subprocess.run(base + ["--require-v3-for", "acquisition.classify_source_page@1"],
                                     capture_output=True, text=True, check=False)
            self.assertEqual(0, passing.returncode, passing.stderr)
            missing = subprocess.run(base + ["--require-v3-for", "truth.judge_completeness@1"],
                                     capture_output=True, text=True, check=False)
            self.assertNotEqual(0, missing.returncode)
            self.assertIn("missing Rust declaration or structural V3 evidence", missing.stderr)
            proposed = subprocess.run(base + ["--require-v3-for", "publishing.rebuild_impact.detect@1"],
                                      capture_output=True, text=True, check=False)
            self.assertNotEqual(0, proposed.returncode)
            unselected = subprocess.run(base + ["--require-v3-for", "unknown.action@1"],
                                        capture_output=True, text=True, check=False)
            self.assertNotEqual(0, unselected.returncode)
            self.assertIn("not a selected action", unselected.stderr)
            ordinary = subprocess.run(base, capture_output=True, text=True, check=False)
            self.assertEqual(0, ordinary.returncode, ordinary.stderr)

    def test_per_operation_route_gate_requires_explicit_structural_declaration(self) -> None:
        script = Path(__file__).with_name("check_site_architect_action_matrix.py")
        with tempfile.TemporaryDirectory() as folder:
            audit_file = Path(folder) / "audit.json"
            operation = "acquisition.classify_source_page@1"
            report = self.structural_audit()
            audit_file.write_text(json.dumps(report), encoding="utf-8")
            command = [sys.executable, str(script), "--catalog-audit", str(audit_file),
                       "--require-route-for", operation]
            absent = subprocess.run(command, capture_output=True, text=True, check=False)
            self.assertNotEqual(0, absent.returncode)
            self.assertIn("missing source-declared structural V3 owner route", absent.stderr)
            report["operations"][0]["route_declared"] = True
            audit_file.write_text(json.dumps(report), encoding="utf-8")
            present = subprocess.run(command, capture_output=True, text=True, check=False)
            self.assertEqual(0, present.returncode, present.stderr)
            unknown = subprocess.run(command[:-1] + ["unknown.action@1"],
                                     capture_output=True, text=True, check=False)
            self.assertNotEqual(0, unknown.returncode)
            self.assertIn("not a selected action", unknown.stderr)

    def test_required_route_gate_does_not_emit_success_shaped_coverage_on_failure(self) -> None:
        script = Path(__file__).with_name("check_site_architect_action_matrix.py")
        with tempfile.TemporaryDirectory() as folder:
            audit_file = Path(folder) / "audit.json"
            report = self.structural_audit()
            audit_file.write_text(json.dumps(report), encoding="utf-8")
            command = [sys.executable, str(script), "--catalog-audit", str(audit_file),
                       "--coverage-json", "--require-route-for", "acquisition.classify_source_page@1"]
            failed = subprocess.run(command, capture_output=True, text=True, check=False)
            self.assertNotEqual(0, failed.returncode)
            self.assertEqual("", failed.stdout)
            self.assertIn("missing source-declared structural V3 owner route", failed.stderr)

            report["operations"][0]["route_declared"] = True
            audit_file.write_text(json.dumps(report), encoding="utf-8")
            passed = subprocess.run(command, capture_output=True, text=True, check=False)
            self.assertEqual(0, passed.returncode, passed.stderr)
            output = json.loads(passed.stdout)
            self.assertEqual(1, output["summary"]["owner_route_declared_in_structural_audit"])
            self.assertEqual(0, output["summary"]["runtime_ready"])

    def test_duplicate_candidate_identity_rejected(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["candidates"][1]["id"] = manifest["candidates"][0]["id"]
        self.assertIn("unique candidate IDs", " ".join(self.check(manifest)))

    def test_lifecycle_missing_port_and_duplicate_action_fail_closed(self) -> None:
        manifest = copy.deepcopy(self.original)
        operation = "monitoring.observations.query@1"
        manifest["declared_rust_contracts"].pop(operation)
        manifest["proposed_ports"][operation] = {
            "inputs": {"input": {"id": "monitoring.observations.query_request", "revision": 1}},
            "outputs": {"output": {"id": "monitoring.observations.page", "revision": 0}},
        }
        self.assertIn("invalid proposed outputs schema", " ".join(self.check(manifest)))
        manifest = copy.deepcopy(self.original)
        manifest["candidates"][-1]["operations"] = manifest["candidates"][-2]["operations"]
        self.assertIn("lifecycle action must be independently unique", " ".join(self.check(manifest)))

    def test_source_decision_drift_rejected(self) -> None:
        manifest = copy.deepcopy(self.original)
        next(row for row in manifest["candidates"] if row["id"] == "ACQ-01")["decision"] = "SPLIT"
        self.assertIn("classification differs", " ".join(self.check(manifest)))

    def test_internal_cannot_become_user_step(self) -> None:
        manifest = copy.deepcopy(self.original)
        next(row for row in manifest["candidates"] if row["id"] == "ACQ-03")["operations"] = [
            "acquisition.internal_gate@1"
        ]
        self.assertIn("INTERNAL cannot expose", " ".join(self.check(manifest)))

    def test_split_must_keep_independent_contracts(self) -> None:
        manifest = copy.deepcopy(self.original)
        next(row for row in manifest["candidates"] if row["id"] == "PL-01")["operations"] = [
            "dataforseo.google_organic.search@2"
        ]
        self.assertIn("SPLIT must identify", " ".join(self.check(manifest)))

    def test_cross_row_alias_must_be_declared(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["shared_operation_ids"] = {}
        self.assertIn("shared action aliases drift", " ".join(self.check(manifest)))

    def test_invented_source_declaration_rejected(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["declared_rust_contracts"]["cms.review.request@1"] = (
            "app/rust/crates/acquisition/src/operations.rs"
        )
        self.assertIn("no literal v1 contract ID", " ".join(self.check(manifest)))

    def test_declared_operation_requires_all_three_concrete_rust_dtos(self) -> None:
        operation = "acquisition.classify_source_page@1"
        cases = (
            ("type Input = ClassifySourcePageInput;", ""),
            ("type Output = PageUtilityClassifierOutput;", "type Output = serde_json::Value;"),
            ("type Failure = Infallible;", ""),
        )
        for old, new in cases:
            with self.subTest(changed=old):
                errors = self.check_mutated_rust_declaration(operation, old, new)
                self.assertIn("concrete Operation<Input, Output, Failure>", " ".join(errors))

    def test_declared_id_must_belong_to_same_operation_implementation(self) -> None:
        operation = "acquisition.classify_source_page@1"
        errors = self.check_mutated_rust_declaration(
            operation,
            '"acquisition.classify_source_page",',
            '"acquisition.some_other_action",',
        )
        self.assertIn("no literal v1 contract ID", " ".join(errors))

    def test_provider_id_must_be_used_by_its_operation_implementation(self) -> None:
        operation = "dataforseo.google_organic.search@2"
        errors = self.check_mutated_rust_declaration(
            operation,
            'id: "dataforseo.google_organic.search".into(),',
            'id: "unrelated.provider.action".into(),',
        )
        self.assertIn("concrete Operation<Input, Output, Failure>", " ".join(errors))

    def test_comment_only_id_or_impl_cannot_make_source_typed(self) -> None:
        operation = "web.public_page.fetch@1"
        errors = self.check_mutated_rust_declaration(
            operation,
            "type Input = WebFetchRequestV1;",
            "// type Input = WebFetchRequestV1;",
        )
        self.assertIn("concrete Operation<Input, Output, Failure>", " ".join(errors))

    def test_legacy_phase_disappearance_rejected(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["legacy_phase_mapping"].pop("raw_knowledge_ingestion")
        self.assertIn("22 legacy phases not fully reconciled", " ".join(self.check(manifest)))

    def test_reviewed_legacy_macro_cannot_be_collapsed_into_one_action(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["legacy_phase_mapping"]["raw_knowledge_ingestion"] = ["ACQ-07"]
        self.assertIn("source-reviewed legacy phase mapping drift", " ".join(self.check(manifest)))

    def test_reviewed_support_refresh_reuses_exact_action(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["legacy_phase_dispositions"]["load_verified_support_bundle.refresh"]["action"] = (
            "truth.verified.commit@1"
        )
        self.assertIn("source-reviewed disposition kind/action drift", " ".join(self.check(manifest)))

    def test_reviewed_legacy_source_evidence_cannot_be_invented(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["legacy_phase_dispositions"]["raw_knowledge_ingestion"]["evidence"] = [
            "docs/source-not-present.rs"
        ]
        self.assertIn("invalid source evidence path", " ".join(self.check(manifest)))

    def test_reviewed_legacy_phase_cannot_remain_open(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["open_source_gaps"].append("Decide raw_knowledge_ingestion.")
        self.assertIn("reviewed legacy phase cannot remain", " ".join(self.check(manifest)))

    def test_external_inventory_gap_cannot_disappear_by_relabeling(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["open_source_gaps"] = []
        self.assertIn("pending external provider inventory gap disappeared", " ".join(self.check(manifest)))

    def test_proposed_contract_cannot_claim_runtime_readiness(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["candidate_readiness"] = "ready"
        self.assertIn("must not claim deployed readiness", " ".join(self.check(manifest)))

    def test_silent_extra_ready_claim_is_rejected(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["ready_operations"] = ["acquisition.classify_source_page@1"]
        self.assertIn("unexpected planning manifest fields", " ".join(self.check(manifest)))

    def test_canonical_authority_cannot_be_replaced(self) -> None:
        manifest = copy.deepcopy(self.original)
        manifest["authority"] = "https://other.example/issues/94"
        self.assertIn("canonical action decision authority", " ".join(self.check(manifest)))


if __name__ == "__main__":
    unittest.main()
