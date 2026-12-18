#!/usr/bin/env python3
"""Negative tests for source-derived #94 planning matrix drift detection."""

from __future__ import annotations

import copy
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import audit_operation_inventory as ledger
from assemble_site_architect_release_catalog import (
    MAX_CATALOG_BYTES, check_catalog_bytes, export_commands, export_specs, validate_complete_audit,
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


class CurrentReleaseAuditTests(unittest.TestCase):
    SOURCE = "b" * 40

    @staticmethod
    def report(source: str) -> dict:
        matrix = json.loads(MATRIX.read_text(encoding="utf-8"))
        operations = sorted(set(matrix["declared_rust_contracts"]) | {
            "acquisition.prepare_entity_span_input@1",
            "seo_steps.prepare_opportunity_input@1",
            "pg.truth_source.observe@1",
        })
        dto = {"schema_id": "example.schema", "revision": 1, "format": "json_schema2020_12"}
        rows = []
        for operation in operations:
            name, revision = operation.rsplit("@", 1)
            rows.append({
                "operation": {"id": name, "revision": int(revision)},
                "owner": "example", "build_id": source, "route_declared": True,
                "contract_hash": "1" * 64, "schema_hash": "2" * 64,
                "inputs": {"input": dto}, "outputs": {"output": dto}, "failure": dto,
            })
        return {"schema_revision": 1, "status": "structurally_valid_only", "operations": rows}

    def test_editorial_exports_share_build_and_keep_distinct_files(self) -> None:
        specs = export_specs()
        self.assertEqual(len(specs), len({row[1] for row in specs}))
        provider = [(group, binary, args) for group, _, owner, binary, _, args in specs
                    if owner == "editorial-provider"]
        flags = ["--export-trusted-catalog-v3", "--export-suggestion-catalog-v3"]
        self.assertCountEqual(provider, [("effect", "temporal_editorial_provider", [flag]) for flag in flags])
        commands = dict(export_commands(self.SOURCE))
        generation = commands["editorial-provider"]
        suggestion = commands["editorial-suggestion"]
        self.assertEqual(generation[:-1], suggestion[:-1])
        self.assertEqual([generation[-1], suggestion[-1]], flags)

    def test_exact_current_inventory_without_historical_release(self) -> None:
        report = self.report(self.SOURCE)
        product, planned = validate_complete_audit(report, self.SOURCE)
        self.assertEqual(len(report["operations"]), product + 3)
        self.assertGreaterEqual(planned, product)
        # A fresh, self-consistent build is not required to retain the schema
        # fingerprints of a retired experimental release.
        report["operations"][0]["schema_hash"] = "3" * 64
        self.assertEqual((product, planned), validate_complete_audit(report, self.SOURCE))

    def test_wrong_source_route_fingerprints_and_duplicate_fail(self) -> None:
        for field, value in (("build_id", "a" * 40), ("route_declared", False),
                             ("schema_hash", "invalid"), ("contract_hash", "invalid"),
                             ("inputs", {"input": {"schema_id": "bad"}})):
            with self.subTest(field=field):
                report = self.report(self.SOURCE)
                report["operations"][0][field] = value
                with self.assertRaises(ValueError):
                    validate_complete_audit(report, self.SOURCE)
        report = self.report(self.SOURCE)
        report["operations"].append(copy.deepcopy(report["operations"][0]))
        with self.assertRaisesRegex(ValueError, "duplicate audited operation"):
            validate_complete_audit(report, self.SOURCE)

    def test_missing_and_replaced_public_operation_fail(self) -> None:
        report = self.report(self.SOURCE)
        report["operations"].pop()
        with self.assertRaisesRegex(ValueError, "incorrect build or inventory"):
            validate_complete_audit(report, self.SOURCE)
        report = self.report(self.SOURCE)
        declared = set(json.loads(MATRIX.read_text(encoding="utf-8"))["declared_rust_contracts"])
        row = next(row for row in report["operations"]
                   if f'{row["operation"]["id"]}@{row["operation"]["revision"]}' in declared)
        row["operation"]["id"] = "example.unexpected"
        with self.assertRaisesRegex(ValueError, "incorrect build or inventory"):
            validate_complete_audit(report, self.SOURCE)

    def test_size_bound_is_not_removed(self) -> None:
        check_catalog_bytes(b"x" * (4 * 1024 * 1024 + 1), "catalog")
        check_catalog_bytes(b"x" * MAX_CATALOG_BYTES, "catalog")
        for size in (0, MAX_CATALOG_BYTES + 1):
            with self.assertRaisesRegex(ValueError, "outside catalog budget"):
                check_catalog_bytes(b"x" * size, "catalog")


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

    def test_scoped_product_review_matches_research_and_current_contracts(self) -> None:
        # Snapshot of the cited research, not a quota for future runtime IDs.
        from collections import Counter
        review = self.original["product_review"]
        self.assertEqual(76, len(review["baseline"]))
        self.assertEqual({f"U{i:02}" for i in range(1, 23)}, set(review["tasks"]))
        self.assertEqual(92, len(review["actions"]))
        self.assertEqual({f"A{i}" for i in range(1, 15)} | {f"B{i}" for i in range(1, 12)},
                         set(review["proposals"]))
        contracts = review["contracts"]
        self.assertEqual(set(range(1, 172)), {item["number"] for item in contracts.values()})
        self.assertEqual(Counter(KEEP=63, REVISE=73, CONSOLIDATE=16, INTERNAL=19),
                         Counter(item["decision"] for item in contracts.values()))
        self.assertEqual({"P01", "P02", "P03", "P08", "P11", "P12", "Q05", "M12", "M13"},
                         {k for k, action in review["actions"].items() if action.get("gap")})
        self.assertEqual(["P10"], contracts["publishing.release.verify_astro@1"]["actions"])
        self.assertEqual(["C07"], contracts["editorial.draft.generate@1"]["actions"])
        self.assertEqual("INTERNAL", contracts["editorial.draft.generate@1"]["decision"])

    def test_edition_decision_keeps_expert_authority_and_original_evidence(self) -> None:
        review = self.original["product_review"]
        source = "knowledge.expert_decision.record@1"
        self.assertEqual("KEEP", review["contracts"][source]["decision"])
        [(key, spec)] = review["actions"]["K09"]["operations"].items()
        self.assertEqual("knowledge.expert_decision.record@2", key)
        self.assertEqual("revise", spec["mode"])
        self.assertIn(source, spec["sources"])
        self.assertEqual("knowledge.expert_decide", spec["authority"])
        self.assertEqual("SaveExpertDecisionRequest", spec["ports"]["input"])
        self.assertIn("K13", spec["readback"])

    def test_independent_inputs_and_compatible_sources_are_explicit(self) -> None:
        review = self.original["product_review"]
        actions = review["actions"]
        for code, required in [
            ("P07", {"P05", "P08"}),
            ("P11", {"P09", "P10"}),
            ("G06", {"G02"}),
            ("M11", {"M10"}),
            ("Q05", {"Q01", "Q03", "Q04"}),
        ]:
            self.assertTrue(required <= set(actions[code]["input_basis"]["from_actions"]))
        self.assertNotIn("C07", actions["C02"]["input_basis"]["from_actions"])
        self.assertFalse(actions["S01"]["input_basis"]["from_actions"])

    def test_final_scope_reconciles_every_reference_without_enabling_plans(self) -> None:
        from collections import Counter
        review = self.original["product_review"]
        specs = {k: v for row in review["actions"].values() for k, v in row["operations"].items()}
        self.assertEqual(len(specs), review["final_count"])
        self.assertEqual(Counter(retain=57, revise=64, split=6, expose=4, add=9),
                         Counter(row["mode"] for row in specs.values()))
        self.assertEqual({source for v in specs.values() for source in v["sources"]},
                         review["contracts"].keys())
        self.assertEqual({k for k, v in specs.items() if v["mode"] == "retain"},
                         specs.keys() & review["contracts"].keys())
        self.assertLessEqual(self.original["declared_rust_contracts"].keys() - review["contracts"].keys(), specs.keys())
        self.assertTrue(specs.keys().isdisjoint(self.original["proposed_ports"]))
        self.assertEqual(0, coverage(self.original, set())["summary"]["runtime_ready"])

    def test_missing_actions_have_distinct_authority_and_no_accidental_route(self) -> None:
        review = self.original["product_review"]
        actions = review["actions"]
        for code, mode, owner, effect in [
            ("P01", "add", "publication_runtime", "M"),
            ("P02", "add", "seo_steps", "P"),
            ("P03", "add", "publication_runtime", "X"),
            ("P08", "add", "postgres_store", "W"),
            ("P11", "split", "postgres_store", "W"),
            ("P12", "add", "postgres_store", "R"),
            ("Q05", "add", "seo_steps", "P"),
            ("M12", "expose", "temporal_schedule", "W"),
            ("M13", "expose", "temporal_schedule", "R"),
        ]:
            with self.subTest(code=code):
                [(reference, spec)] = actions[code]["operations"].items()
                self.assertEqual((mode, owner, effect), (spec["mode"], spec["owner"], spec["effect"]))
                self.assertNotIn(reference, review["contracts"])
                self.assertTrue(actions[code]["resolution"]["negative"])
        for group in [("P01", "P02", "P03"), ("P07", "P08", "P09", "P10", "P11", "P12"),
                      ("M12", "M13")]:
            rights = {next(iter(actions[k]["operations"].values()))["authority"] for k in group}
            self.assertEqual(len(group), len(rights))
        old = "publishing.release.verify_astro@1"
        self.assertEqual({"P10", "P11"}, {code for code, row in actions.items()
                                         for spec in row["operations"].values() if old in spec["sources"]})

    def test_final_scope_rejects_lost_capabilities_or_guessed_authority(self) -> None:
        from site_architect_product_review import validate_review
        for field, value in [("owner", ""), ("mode", "retain"), ("readback", ["P06"]),
                             ("readback", []), ("sources", []), ("sources", ["publishing.unknown@1"]),
                             ("effect", "P"), ("ports", {}), ("ready", True)]:
            with self.subTest(field=field):
                review = copy.deepcopy(self.original["product_review"])
                review["actions"]["P11"]["operations"]["publishing.release.finalize@1"][field] = value
                self.assertTrue(validate_review(review, set(review["contracts"]), ROOT))
        for change in ("count", "version", "lost", "duplicate", "evidence"):
            with self.subTest(change=change):
                review = copy.deepcopy(self.original["product_review"])
                targets = review["actions"]
                if change == "count":
                    review["final_count"] -= 1
                elif change == "version":
                    specs = targets["P10"]["operations"]
                    specs["publishing.release.verify_astro@1"] = specs.pop("publishing.release.verify_astro@2")
                elif change == "lost":
                    specs = targets["E03"]["operations"]
                    specs["evidence.authored_source.import@2"]["sources"].remove("evidence.supplied_pdf.import@1")
                elif change == "duplicate":
                    targets["M12"]["operations"].update(targets["M13"]["operations"])
                else:
                    targets["M13"]["resolution"]["evidence"] = ["app/rust/unknown.rs#read"]
                self.assertTrue(validate_review(review, set(review["contracts"]), ROOT))

    def test_retained_owner_and_schema_are_independently_pinned(self) -> None:
        import csv
        from site_architect_product_review import verify_retained_interfaces
        review = self.original["product_review"]
        with (ROOT / "docs/SITE_ARCHITECT_PRODUCT_EVIDENCE.csv").open(encoding="utf-8") as source:
            evidence = {r["operation"]: r for r in csv.DictReader(source)}
        owners = {
            k: {"owner": v["owner"], "contract_hash": evidence[k]["contract_hash"],
                "schema_hash": evidence[k]["owner_schema_hash"]}
            for action in review["actions"].values() for k, v in action["operations"].items()
            if v["mode"] == "retain"
        }
        verify_retained_interfaces(review, owners, ROOT)
        for field in ("owner", "contract_hash", "schema_hash"):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "without revising"):
                changed = copy.deepcopy(owners)
                next(iter(changed.values()))[field] = "changed"
                verify_retained_interfaces(review, changed, ROOT)

    def test_review_cannot_claim_readiness_or_lose_lineage(self) -> None:
        from site_architect_product_review import validate_review, unique_object
        with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
            json.loads('{"stage": 2, "stage": 3}', object_pairs_hook=unique_object)
        original = self.original["product_review"]
        for group, key, field, value in [
            ("actions", "P11", "gap", False),
            ("actions", "P11", "input_basis", {"example": "delivery", "from_actions": ["P99"]}),
            ("actions", "M12", "input_basis", {"example": "", "from_actions": []}),
            ("actions", "K02", "input_basis", {"example": "schema", "from_actions": ["K02"]}),
            ("actions", "P10", "gap", True),
            ("actions", "S01", "tasks", ["U99"]),
            ("actions", "S01", "effect", "approved"),
            ("contracts", "semantic.entity_spans@1", "number", 8),
            ("contracts", "semantic.entity_spans@1", "ready", True),
            ("contracts", "semantic.entity_spans@1", "check", ""),
            ("contracts", "truth.verified.commit@1", "successors", ["truth.verified.commit@1"]),
            ("contracts", "truth.verified.commit@1", "successors", ["knowledge.verified.commit@99"]),
            ("proposals", "A8", "actions", ["P99"]),
            ("baseline", "publishing.release.verify@1", "related", ["publishing.release.verify@1"]),
        ]:
            with self.subTest(key=key, field=field):
                review = copy.deepcopy(original)
                review[group][key][field] = value
                self.assertTrue(validate_review(review, set(original["contracts"]), ROOT))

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

            linked = [row for row in output["operations"] if row["structural_owner_report"]]
            self.assertEqual(len(linked), 1)
            row = linked[0]
            self.assertEqual(row["structural_owner_report"], report["operations"][0])
            self.assertEqual(row["operation"], "acquisition.classify_source_page@1")
            self.assertEqual(row["review"]["number"], 3)
            for key in row["review"]["actions"]:
                self.assertTrue(set(output["target_actions"][key]["tasks"]) <= output["user_tasks"].keys())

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
