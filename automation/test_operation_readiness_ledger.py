#!/usr/bin/env python3
"""Fail-closed tests of the read-only 52-candidate / 55-action ledger."""

from __future__ import annotations

import copy
import json
import subprocess
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import audit_operation_inventory as inventory  # noqa: E402


class ActionReadinessLedgerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.source = inventory.audit()
        cls.manifest = json.loads(inventory.ACTION_MATRIX.read_text(encoding="utf-8"))
        cls.report = inventory.action_readiness_ledger(cls.source, cls.manifest)

    def test_exact_reviewed_counts_and_no_runtime_claims(self) -> None:
        summary = self.report["summary"]
        self.assertEqual(self.report["schema_revision"], 1)
        self.assertEqual(summary["candidate_decisions"], 52)
        self.assertEqual(summary["independent_user_actions"], 55)
        self.assertEqual(summary["rust_source_declared"], 17)
        self.assertEqual(summary["proposed_ports_only"], 38)
        for gate in (
            "installed_owner_verified", "direct_executable_verified",
            "independent_temporal_history_verified", "owner_receipt_verified",
            "effect_receipt_verified", "authenticated_user_start_verified",
            "candidate_user_accepted",
        ):
            self.assertEqual(summary[gate], 0, gate)
        self.assertEqual(len(self.report["operations"]), 55)
        self.assertEqual(len(self.report["candidates"]), 52)

    def test_source_registration_is_not_live_evidence(self) -> None:
        by_id = {row["operation"]: row for row in self.report["operations"]}
        ex02 = by_id["semantic.entity_spans@1"]
        self.assertEqual(ex02["contract"]["stage"], "rust_source_declared")
        self.assertEqual(
            ex02["contract"]["parsed_owner_rust_dto_types"]["input_rust_type"],
            "entity_spans::EntitySpanInput",
        )
        self.assertEqual(ex02["runtime_gates"]["owner_installed"], "not_verified")
        self.assertEqual(ex02["runtime_gates"]["owner_polling"], "not_verified")
        self.assertEqual(ex02["runtime_gates"]["direct_executable"], "not_verified")
        self.assertEqual(ex02["runtime_gates"]["temporal_server_history"], "not_verified")
        self.assertEqual(ex02["runtime_gates"]["owner_receipt"], "not_verified")
        self.assertEqual(ex02["runtime_gates"]["effect_receipt"], "not_verified")
        self.assertEqual(ex02["runtime_gates"]["user_accepted"], "not_accepted")
        self.assertIn("trusted_owner_validate_and_direct_execute", ex02["missing_gates"])
        pdf = by_id["acquisition.pdf.parse@1"]
        self.assertEqual(pdf["contract"]["stage"], "proposed_ports_only")
        self.assertIsNone(pdf["contract"]["rust_source"])
        self.assertIn("concrete_rust_input_output_failure_contract", pdf["missing_gates"])

    def test_split_shared_operation_and_internal_dispositions(self) -> None:
        by_id = {row["operation"]: row for row in self.report["operations"]}
        self.assertEqual(
            by_id["knowledge.vector_candidates.search@1"]["candidate_ids"],
            ["EX-03", "KN-02a"],
        )
        by_candidate = {row["id"]: row for row in self.report["candidates"]}
        self.assertEqual(by_candidate["EX-03"]["disposition"], "requires_multiple_action_acceptances")
        self.assertEqual(by_candidate["ACQ-03"]["disposition"], "not_independent_user_operation")
        self.assertEqual(by_candidate["ACQ-03"]["operation_ids"], [])
        self.assertEqual(by_candidate["EX-02"]["complete_candidate_acceptance"], "not_accepted")

    def test_invalid_source_inventory_fails_without_emitting_a_ledger(self) -> None:
        broken = copy.deepcopy(self.source)
        broken["validation_errors"] = ["owner fingerprint drift"]
        with self.assertRaisesRegex(ValueError, "source audit failed"):
            inventory.action_readiness_ledger(broken, self.manifest)

    def test_untyped_planning_port_fails_closed(self) -> None:
        broken = copy.deepcopy(self.manifest)
        broken["proposed_ports"]["acquisition.pdf.parse@1"]["inputs"]["source"] = {
            "id": "Value", "revision": 0,
        }
        with self.assertRaisesRegex(ValueError, "malformed proposed inputs.source schema"):
            inventory.action_readiness_ledger(self.source, broken)

    def test_untrusted_structural_report_does_not_promote_live_readiness(self) -> None:
        descriptor = {"schema_id": "semantic.entity_spans.input", "revision": 1,
                      "format": "json_schema2020_12"}
        catalog = {
            "schema_revision": 1,
            "status": "structurally_valid_only",
            "operations": [{
                "operation": {"id": "semantic.entity_spans", "revision": 1},
                "owner": "semantic", "build_id": "a" * 40,
                "contract_hash": "declared_contract_hash",
                "schema_hash": "declared_schema_hash", "route_declared": True,
                "inputs": {"input": descriptor},
                "outputs": {"output": {**descriptor, "schema_id": "semantic.entity_spans.output"}},
                "failure": {**descriptor, "schema_id": "semantic.entity_spans.failure"},
            }],
        }
        report = inventory.action_readiness_ledger(self.source, self.manifest, catalog)
        summary = report["summary"]
        self.assertEqual(summary["externally_reported_structural_descriptors"], 1)
        self.assertEqual(summary["source_declared_routes_in_external_report"], 1)
        self.assertEqual(summary["installed_owner_verified"], 0)
        self.assertEqual(summary["independent_temporal_history_verified"], 0)
        ex02 = next(row for row in report["operations"] if row["operation"] == "semantic.entity_spans@1")
        self.assertEqual(ex02["structural_owner"]["stage"], "externally_reported_unverified")
        self.assertEqual(
            ex02["structural_owner"]["input_schemas"]["input"]["revision"], 1
        )
        self.assertEqual(ex02["runtime_gates"]["owner_installed"], "not_verified")
        self.assertEqual(ex02["runtime_gates"]["temporal_server_history"], "not_verified")
        self.assertEqual(ex02["runtime_gates"]["owner_receipt"], "not_verified")
        self.assertEqual(ex02["runtime_gates"]["effect_receipt"], "not_verified")
        self.assertIn("authenticated_installed_owner_build", ex02["missing_gates"])

    def test_source_evidence_kind_cannot_claim_runtime_attestation(self) -> None:
        for operation in self.report["operations"]:
            evidences = operation["evidence"]
            self.assertTrue(evidences)
            self.assertTrue(all(item["verification"] in (
                "reviewed_source_only", "planning_only", "untrusted_external_report"
            ) for item in evidences))
            self.assertNotIn("runtime_verified", [item["verification"] for item in evidences])
            self.assertEqual(operation["runtime_gates"]["temporal_server_history"], "not_verified")
            self.assertEqual(operation["runtime_gates"]["owner_receipt"], "not_verified")
            self.assertEqual(operation["runtime_gates"]["user_accepted"], "not_accepted")

    def test_malformed_external_catalog_fails_closed(self) -> None:
        with self.assertRaisesRegex(ValueError, "structural catalog audit"):
            inventory.action_readiness_ledger(
                self.source, self.manifest,
                {"schema_revision": 1, "status": "runtime_ready", "operations": []},
            )

    def test_cli_emits_json_without_implicit_acceptance(self) -> None:
        result = subprocess.run(
            [sys.executable, str(HERE / "audit_operation_inventory.py"),
             "--format", "readiness-json"],
            check=True, capture_output=True, text=True,
        )
        report = json.loads(result.stdout)
        self.assertEqual(report["summary"]["independent_user_actions"], 55)
        self.assertEqual(report["summary"]["direct_executable_verified"], 0)
        self.assertEqual(result.stderr, "")


if __name__ == "__main__":
    unittest.main()
