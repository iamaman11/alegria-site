#!/usr/bin/env python3
"""Check #94's accepted action plan and lifecycle extension against the source ledger.

This checks a *planning document*, never an installed operation registry. In
particular, source declarations cannot confer Temporal admission or readiness.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from collections import defaultdict
from pathlib import Path

import audit_operation_inventory as ledger
from site_architect_product_review import unique_object, validate_review, verify_retained_interfaces

ROOT = Path(__file__).resolve().parent.parent
MATRIX = ROOT / "app/rust/crates/seo_application/src/site_architect/site_architect_action_matrix_v1.json"
ACTION_ID = re.compile(r"^[a-z][a-z0-9]*(?:[._][a-z][a-z0-9_]*)+@[1-9][0-9]*$")
# The historical ledger and exact matrix references are the authorities.
# Group vocabulary is checked, not the number of actions in each group.
LIFECYCLE_GROUPS = {"ACQ", "EX", "TR", "DEM", "DES", "MED", "QA", "GOO", "MON", "STATE", "KN", "KGEN"}
MATRIX_FIELDS = {
    "revision", "authority", "source_matrix", "purpose", "candidate_readiness",
    "candidates", "declared_rust_contracts", "proposed_ports",
    "shared_operation_ids", "legacy_phase_mapping", "legacy_phase_dispositions",
    "open_source_gaps", "product_review",
}
RESOLVED_LEGACY_PHASES = {
    "load_verified_support_bundle": (["KN-02c"], "reuse_proposed_action", "knowledge.verified_rules.load@1"),
    "raw_knowledge_ingestion": (["ACQ-07", "EX-04", "TR-05", "TR-06", "TR-07"], "decompose_legacy_macro", None),
    "load_verified_support_bundle.refresh": (["KN-02c"], "reuse_proposed_action", "knowledge.verified_rules.load@1"),
}
PENDING_INVENTORY_GAPS = (
    "public PDF download and file import",
    "Expand provider inventory",
)
OPERATION_IMPL = re.compile(
    r"(?ms)^impl[ \t]+Operation[ \t]+for[ \t]+(?P<implementation>[A-Za-z_][A-Za-z_0-9]*)[ \t]*\{"
    r"(?P<body>.*?)^\}[ \t]*$"
)
OPERATION_ID_CONST = re.compile(
    r'\bconst\s+(?P<name>[A-Z][A-Z_0-9]*)\s*:\s*&str\s*=\s*"(?P<value>[a-z][a-z_0-9.]*)"'
)
UNBOUND_DTO = re.compile(r"\b(?:serde_json\s*::\s*)?Value\b|\bdyn\b")


def describe_typed_rust_operation(source: str, operation_id: str, revision: int = 1) -> dict[str, str]:
    """Describe the exact concrete DTO declarations of one source operation.

    This is an early, limited source check, not a Rust parser or evidence of
    owner installation. The mandatory Rust compiler remains authoritative.
    Direct literal contract IDs and dedicated string constants are supported;
    arbitrary macros/indirection must be reviewed before being declared here.
    """
    source = re.sub(r"(?s)/\*.*?\*/", "", source)
    source = re.sub(r"(?m)^\s*//.*$", "", source)
    constants = {
        match["name"]: match["value"]
        for match in OPERATION_ID_CONST.finditer(source)
    }
    matching: list[re.Match[str]] = []
    for match in OPERATION_IMPL.finditer(source):
        body = match["body"]
        direct_id = f'"{operation_id}"' in body
        linked_constants = re.findall(r"\bOperationId\s*\(\s*([A-Z][A-Z_0-9]*)\b", body)
        linked_constants += re.findall(
            r"\breference\s*:\s*OperationRef\s*\{\s*id\s*:\s*([A-Z][A-Z_0-9]*)\.into\(\)",
            body,
        )
        # The exact review operations share the local typed contract helper.
        # Only the first argument of that direct return expression is the ID.
        linked_constants += re.findall(
            r"fn\s+contract\s*\(\s*\)\s*->\s*OperationContract\s*\{\s*contract\(\s*([A-Z][A-Z_0-9]*)\s*,",
            body,
        )
        constant_id = any(constants.get(name) == operation_id for name in linked_constants)
        if direct_id or constant_id:
            matching.append(match)
    # Resolve co-located revisions only when every candidate has an unambiguous
    # literal reference. Never infer a revision from a file or type name.
    versioned_ref = re.compile(
        rf'\bOperationRef\s*\{{\s*id\s*:\s*"{re.escape(operation_id)}"'
        r'\.into\(\)\s*,\s*revision\s*:\s*([1-9][0-9]*)\s*,?\s*\}',
    )
    if len(matching) > 1:
        versions = [versioned_ref.findall(match["body"]) for match in matching]
        if all(len(found) == 1 for found in versions):
            matching = [match for match, found in zip(matching, versions)
                        if found == [str(revision)]]
    if len(matching) != 1:
        raise ValueError(f"expected exactly one matching Operation impl, found {len(matching)}")
    body = matching[0]["body"]
    explicit = versioned_ref.findall(body)
    if explicit and explicit != [str(revision)]:
        raise ValueError(f"explicit OperationRef revision differs from {revision}")
    if revision != 1 and not explicit:
        raise ValueError("non-V1 operation needs an exact literal versioned OperationRef")
    dtos: dict[str, str] = {}
    for association in ("Input", "Output", "Failure"):
        found = re.findall(rf"(?m)^\s*type\s+{association}\s*=\s*([^;]+);", body)
        if len(found) != 1:
            raise ValueError(f"{association}: expected one associated DTO, found {len(found)}")
        if not found[0].strip() or UNBOUND_DTO.search(found[0]):
            raise ValueError(f"{association}: missing or unbound associated DTO")
        dtos[association.lower()] = " ".join(found[0].split())
    if not re.search(r"\bfn\s+contract\s*\(\s*\)\s*->\s*OperationContract\b", body):
        raise ValueError("missing OperationContract declaration")
    dtos["implementation"] = matching[0]["implementation"]
    # A display hint only. The compiler resolves names and the sealed owner
    # schema remains authoritative. Never guess between ambiguous imports.
    if dtos["failure"] == "Failure":
        aliases = {
            name for statement in re.findall(r"(?m)^use\s+([^;]+);", source)
            for name in re.findall(r"\b(\w+)\s+as\s+Failure\b", statement)
        }
        if len(aliases) == 1:
            dtos["failure_import"] = aliases.pop()
    return dtos


def verify_typed_rust_operation(source: str, operation_id: str) -> bool:
    """Retain the boolean source-check interface for audit callers."""
    try:
        describe_typed_rust_operation(source, operation_id)
    except ValueError:
        return False
    return True


def validate(
    manifest: dict,
    source_rows: list[dict],
    legacy_phases: list[dict],
    root: Path = ROOT,
    *, source_details: dict[str, dict] | None = None,
) -> list[str]:
    errors: list[str] = []
    if set(manifest) != MATRIX_FIELDS:
        errors.append("unexpected planning manifest fields (readiness claims require independent runtime evidence)")
    if manifest.get("revision") != "site_architect_action_decisions.v1":
        errors.append("unexpected action decision manifest revision")
    if manifest.get("authority") != "https://github.com/iamaman11/alegria-site/issues/94":
        errors.append("unexpected canonical action decision authority")
    if manifest.get("source_matrix") != "docs/ISSUE94_OPERATION_DECISION_MATRIX.md":
        errors.append("action manifest points to an unexpected source matrix")
    if manifest.get("candidate_readiness") != "not_accepted":
        errors.append("planning manifest must not claim deployed readiness")

    rows = manifest.get("candidates")
    if not isinstance(rows, list):
        return errors + ["candidates must be an array"]
    ids = [row.get("id") if isinstance(row, dict) else None for row in rows]
    if any(not isinstance(cid, str) or not cid for cid in ids):
        return errors + ["candidate IDs must be nonempty strings"]
    if len(set(ids)) != len(rows):
        errors.append("expected unique candidate IDs")
    source_by_id = {row["id"]: row for row in source_rows}
    missing = set(source_by_id) - set(ids)
    if missing:
        errors.append(f"missing historical Rust-source ledger candidates: {sorted(missing)}")
    extension = [row for row in rows if isinstance(row, dict) and row.get("id") not in source_by_id]
    if any(row["id"].split("-", 1)[0] not in LIFECYCLE_GROUPS
           or row.get("decision") != "KEEP" for row in extension):
        errors.append("accepted lifecycle extension group/decision drift")

    referenced: dict[str, list[str]] = defaultdict(list)
    for row in rows:
        if not isinstance(row, dict):
            errors.append("candidate row must be an object")
            continue
        cid, decision, ops = row.get("id"), row.get("decision"), row.get("operations")
        if set(row) != {"id", "decision", "operations"}:
            errors.append(f"{cid}: candidate fields must be id/decision/operations only")
        if decision not in ("KEEP", "SPLIT", "INTERNAL"):
            errors.append(f"{cid}: unknown decision")
        if cid in source_by_id and source_by_id[cid]["decision"] != decision:
            errors.append(f"{cid}: classification differs from source ledger")
        if not isinstance(ops, list) or not all(isinstance(op, str) for op in ops):
            errors.append(f"{cid}: operations must be a string array")
            continue
        if decision == "INTERNAL" and ops:
            errors.append(f"{cid}: INTERNAL cannot expose user operations")
        if decision == "KEEP" and len(ops) != 1:
            errors.append(f"{cid}: KEEP must identify exactly one action")
        if decision == "SPLIT" and len(ops) < 2:
            errors.append(f"{cid}: SPLIT must identify at least two distinct actions")
        if len(ops) != len(set(ops)):
            errors.append(f"{cid}: duplicate operation in one candidate")
        for op in ops:
            if not ACTION_ID.fullmatch(op):
                errors.append(f"{cid}: non-versioned action ID: {op}")
            referenced[op].append(cid)

    for row in extension:
        for op in row.get("operations", []):
            if isinstance(op, str) and len(referenced.get(op, [])) != 1:
                errors.append(f"{op}: lifecycle action must be independently unique")

    shared = manifest.get("shared_operation_ids")
    if not isinstance(shared, dict):
        errors.append("shared_operation_ids must be a map")
        shared = {}
    actual_shared = {op: set(ids) for op, ids in referenced.items() if len(ids) > 1}
    declared_shared: dict[str, set[str]] = {}
    for op, ids in shared.items():
        if not isinstance(ids, list) or not all(isinstance(cid, str) for cid in ids):
            errors.append(f"shared operation {op} must list candidate IDs")
            continue
        if len(ids) != len(set(ids)):
            errors.append(f"shared operation {op} has duplicate candidate IDs")
        declared_shared[op] = set(ids)
    if declared_shared != actual_shared:
        errors.append(f"shared action aliases drift: actual={actual_shared}, declared={declared_shared}")

    declared = manifest.get("declared_rust_contracts")
    if not isinstance(declared, dict):
        errors.append("declared_rust_contracts must be a map")
        declared = {}
    if set(declared) - set(referenced):
        errors.append(f"source contracts not selected: {sorted(set(declared)-set(referenced))}")
    proposed = manifest.get("proposed_ports")
    if not isinstance(proposed, dict) or set(proposed) != set(referenced) - set(declared):
        errors.append("each action awaiting its Rust contract needs its own proposed ports")
    if isinstance(proposed, dict):
        for operation, ports in proposed.items():
            if not isinstance(ports, dict) or set(ports) != {"inputs", "outputs"}:
                errors.append(f"{operation}: invalid proposed typed port map")
                continue
            for direction in ("inputs", "outputs"):
                schemas = ports[direction]
                if not isinstance(schemas, dict) or not schemas:
                    errors.append(f"{operation}: missing proposed {direction}")
                    continue
                for port, schema in schemas.items():
                    if (not isinstance(port, str) or not port
                            or not isinstance(schema, dict) or set(schema) != {"id", "revision"}
                            or not isinstance(schema["id"], str) or not schema["id"]
                            or type(schema["revision"]) is not int or schema["revision"] < 1):
                        errors.append(f"{operation}: invalid proposed {direction} schema")
    # Read each shared Rust declaration source at most once in this audit.
    source_cache: dict[Path, tuple[str, str]] = {}
    for operation_id, source in declared.items():
        if not isinstance(source, str):
            errors.append(f"{operation_id}: declaration source is not a path")
            continue
        full = (root / source).resolve()
        if not full.is_relative_to(root.resolve()) or not full.is_file():
            errors.append(f"{operation_id}: Rust declaration source does not exist: {source}")
            continue
        name, revision = operation_id.rsplit("@", 1)
        try:
            if full not in source_cache:
                code = full.read_text(encoding="utf-8")
                source_cache[full] = (code, hashlib.sha256(code.encode("utf-8")).hexdigest())
            code, digest = source_cache[full]
            dtos = describe_typed_rust_operation(code, name, int(revision))
        except (OSError, ValueError) as error:
            errors.append(
                f"{operation_id}: no literal v{revision} contract ID with concrete "
                f"Operation<Input, Output, Failure> at {source}: {error}"
            )
            continue
        if source_details is not None:
            source_details[operation_id] = {
                "path": source,
                "source_text_sha256": digest,
                **dtos,
            }

    mappings = manifest.get("legacy_phase_mapping")
    if not isinstance(mappings, dict):
        errors.append("legacy_phase_mapping must be a map")
        mappings = {}
    actual_phases = {phase["legacy_stable_id"] for phase in legacy_phases}
    if set(mappings) != actual_phases:
        errors.append(
            f"22 legacy phases not fully reconciled: "
            f"missing={sorted(actual_phases-set(mappings))}, "
            f"extra={sorted(set(mappings)-actual_phases)}"
        )
    for phase, candidate_ids in mappings.items():
        if not isinstance(candidate_ids, list) or not all(isinstance(cid, str) for cid in candidate_ids):
            errors.append(f"{phase}: legacy mapping must list candidate IDs")
            continue
        if len(candidate_ids) != len(set(candidate_ids)):
            errors.append(f"{phase}: duplicate legacy mapping")
        if set(candidate_ids) - set(source_by_id):
            errors.append(f"{phase}: mapped to unknown candidates")
        if set(candidate_ids) & {r.get("id") for r in rows if isinstance(r, dict) and r.get("decision") == "INTERNAL"}:
            errors.append(f"{phase}: mapped to user-invisible INTERNAL candidate")
        if not candidate_ids:
            errors.append(f"{phase}: unexplained legacy phase gap")
        if phase in RESOLVED_LEGACY_PHASES and candidate_ids != RESOLVED_LEGACY_PHASES[phase][0]:
            errors.append(f"{phase}: source-reviewed legacy phase mapping drift")

    dispositions = manifest.get("legacy_phase_dispositions")
    if not isinstance(dispositions, dict) or set(dispositions) != set(RESOLVED_LEGACY_PHASES):
        errors.append("three source-reviewed legacy phase dispositions must be complete")
    else:
        for phase, (_, expected_kind, expected_action) in RESOLVED_LEGACY_PHASES.items():
            detail = dispositions[phase]
            if not isinstance(detail, dict):
                errors.append(f"{phase}: legacy phase disposition must be an object")
                continue
            if detail.get("kind") != expected_kind or detail.get("action") != expected_action:
                errors.append(f"{phase}: source-reviewed disposition kind/action drift")
            if not isinstance(detail.get("reason"), str) or len(detail["reason"].strip()) < 32:
                errors.append(f"{phase}: source-reviewed disposition requires a concrete reason")
            evidence = detail.get("evidence")
            if not isinstance(evidence, list) or not evidence or not all(isinstance(path, str) for path in evidence):
                errors.append(f"{phase}: missing exact Rust source evidence")
            else:
                for path in evidence:
                    full = (root / path).resolve()
                    if not full.is_relative_to(root.resolve()) or not full.is_file():
                        errors.append(f"{phase}: invalid source evidence path: {path}")
    gaps = manifest.get("open_source_gaps")
    if not isinstance(gaps, list) or not all(isinstance(gap, str) for gap in gaps):
        errors.append("open_source_gaps must be a list of pending external inventories")
    elif any(phase in gap for phase in RESOLVED_LEGACY_PHASES for gap in gaps):
        errors.append("reviewed legacy phase cannot remain an unresolved source gap")
    elif any(not any(marker in gap for gap in gaps) for marker in PENDING_INVENTORY_GAPS):
        errors.append("pending external provider inventory gap disappeared without source review")

    errors.extend(validate_review(manifest.get("product_review"), set(referenced), root))
    return errors


def audit_operations(report: dict) -> set[str]:
    """Read the *report* shape, without treating its JSON as runtime proof.

    Only the Rust owner-catalog loader can check pinned descriptor bytes. Even
    a well-shaped external audit report is structural evidence, not a signed
    owner installation, Temporal admission, or executable readiness.
    """
    if not isinstance(report, dict) or type(report.get("schema_revision")) is not int \
            or report["schema_revision"] != 1 or report.get("status") != "structurally_valid_only":
        raise ValueError("expected a V1 structural catalog audit")
    rows = report.get("operations")
    if not isinstance(rows, list) or not rows:
        raise ValueError("structural catalog audit needs at least one operation")
    audited: set[str] = set()
    for row in rows:
        if not isinstance(row, dict) or set(row) != {
            "operation", "owner", "build_id", "contract_hash", "schema_hash",
            "route_declared", "inputs", "outputs", "failure",
        }:
            raise ValueError("incomplete or unrecognized V3 operation audit fields")
        ref = row["operation"]
        if not isinstance(ref, dict) or set(ref) != {"id", "revision"} \
                or not isinstance(ref["id"], str) or type(ref["revision"]) is not int:
            raise ValueError("audited operation must have a string ID and integer revision")
        operation = f'{ref["id"]}@{ref["revision"]}'
        if not ACTION_ID.fullmatch(operation) or operation in audited:
            raise ValueError(f"invalid or duplicate audited operation: {operation}")
        for field in ("owner", "contract_hash", "schema_hash"):
            if not isinstance(row[field], str) or not row[field]:
                raise ValueError(f"{operation}: missing V3 {field}")
        if not isinstance(row["build_id"], str) or not re.fullmatch(r"(?!0{40})[0-9a-fA-F]{40}", row["build_id"]):
            raise ValueError(f"{operation}: invalid owner build ID")
        if type(row["route_declared"]) is not bool:
            raise ValueError(f"{operation}: route_declared must be boolean")
        for direction in ("inputs", "outputs"):
            ports = row[direction]
            # A valid owner operation can have zero input or output ports.
            # Exact port cardinality belongs to the trusted V2/V3 contract
            # verifier, not this source-agnostic structural report checker.
            if not isinstance(ports, dict):
                raise ValueError(f"{operation}: {direction} must be a port map")
            for port, descriptor in ports.items():
                if not isinstance(port, str) or not port:
                    raise ValueError(f"{operation}: invalid {direction} port")
                _check_descriptor(operation, f"{direction}.{port}", descriptor)
        _check_descriptor(operation, "failure", row["failure"])
        audited.add(operation)
    return audited


def declared_catalog_routes(report: dict) -> set[str]:
    """Return only source-reported routes, never execution/readiness evidence.

    Call after ``audit_operations`` validates the complete report. A route
    declaration does not prove installation, authorization or a live Child.
    """
    return {
        f'{row["operation"]["id"]}@{row["operation"]["revision"]}'
        for row in report["operations"] if row["route_declared"]
    }


def _check_descriptor(operation: str, label: str, descriptor: object) -> None:
    if not isinstance(descriptor, dict) or set(descriptor) != {"schema_id", "revision", "format"} \
            or not isinstance(descriptor["schema_id"], str) or not descriptor["schema_id"] \
            or type(descriptor["revision"]) is not int or descriptor["revision"] < 1 \
            or descriptor["format"] not in ("json_schema2020_12", "protobuf_file_descriptor_set"):
        raise ValueError(f"{operation}: missing or malformed {label} DTO descriptor")


def coverage(
    manifest: dict, audited: set[str], catalog_routes: set[str] | None = None,
    *, source_details: dict[str, dict] | None = None, owner_details: dict[str, dict] | None = None,
) -> dict:
    declared = set(manifest["declared_rust_contracts"])
    # Keep the source boundary explicit: an unimplemented planning port cannot
    # become a real Rust contract just by appearing in a caller-supplied audit.
    audited = audited & declared
    route_declarations = (catalog_routes or set()) & audited
    candidates: dict[str, list[str]] = defaultdict(list)
    for row in manifest["candidates"]:
        for operation in row["operations"]:
            candidates[operation].append(row["id"])
    review = manifest["product_review"]
    return {
        "schema_revision": 3,
        "user_tasks": review["tasks"],
        "target_actions": review["actions"],
        "final_count": review["final_count"],
        "proposals": review["proposals"],
        "status": "planning_and_structural_evidence_only",
        "summary": {
            "proposed_actions": len(candidates),
            "rust_source_declared": len(declared),
            "v3_reported_for_source_declared": len(declared & audited),
            "owner_route_declared_in_structural_audit": len(route_declarations),
            "runtime_ready": 0,
        },
        "operations": [
            {
                "operation": operation,
                "candidates": sorted(candidates[operation]),
                "review": review["contracts"].get(operation),
                "target_actions": [key for key, row in review["actions"].items()
                                   if operation in row["operations"]],
                "structural_owner_report": (
                    (owner_details or {}).get(operation) if operation in audited else None
                ),
                "rust_declaration": operation in declared,
                "source_contract": (
                    (source_details or {}).get(operation) if operation in declared else None
                ),
                "v3_catalog_evidence": operation in audited,
                "owner_route_declared": operation in route_declarations,
                "evidence_stage": (
                    "v3_structural_report_only" if operation in declared and operation in audited
                    else "rust_source_declaration_only" if operation in declared
                    else "proposed_port_only"
                ),
                "readiness": "not_ready",
                "missing_evidence": (
                    ([] if operation in declared else ["rust_contract_declaration"])
                    + ([] if operation in audited else ["v3_structural_catalog_audit"])
                    + ([] if operation in route_declarations else ["owner_route_declaration"])
                    + ["installed_owner_route_and_build_attestation"]
                    + [
                        "independent_runtime_admission_and_execution_receipt",
                        "owner_validate_only_positive_and_invalid_input",
                        "one_node_temporal_start_and_typed_output",
                        "typed_failure_wire_and_owner_error_code",
                        "independent_server_history_and_receipt_readback",
                        "history_replay",
                        "operation_specific_negative_and_effect_fence_checks",
                        "authenticated_user_start_and_readback",
                    ]
                ),
            }
            for operation in sorted(candidates)
        ],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--coverage-json", action="store_true", help="report each selected action")
    parser.add_argument("--catalog-audit", type=Path, help="JSON emitted by site-architect catalog-audit")
    parser.add_argument("--require-complete-v3", action="store_true", help="fail if any selected action lacks V3 evidence")
    parser.add_argument("--require-v3-for", action="append", default=[], metavar="OPERATION@REVISION",
                        help="require source declaration and V3 structural audit for this specific operation; repeatable")
    parser.add_argument("--require-route-for", action="append", default=[], metavar="OPERATION@REVISION",
                        help="require source declaration, V3, and a reported owner route; structural evidence only")
    args = parser.parse_args()
    if (args.require_complete_v3 or args.require_v3_for or args.require_route_for) and not args.catalog_audit:
        parser.error("--require-complete-v3, --require-v3-for and --require-route-for require --catalog-audit")
    source_rows, source_errors = ledger.candidates()
    phases, phase_errors = ledger.legacy_phases()
    try:
        manifest = json.loads(MATRIX.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
    except ValueError as exc:
        print(f"FAIL invalid action matrix: {exc}", file=sys.stderr)
        return 1
    source_details: dict[str, dict] = {}
    errors = source_errors + phase_errors + validate(
        manifest, source_rows, phases, source_details=source_details,
    )
    if errors:
        for error in errors:
            print(f"FAIL {error}", file=sys.stderr)
        return 1
    declared = set(manifest["declared_rust_contracts"])
    selected = {action for row in manifest["candidates"] for action in row["operations"]}
    audited: set[str] = set()
    catalog_routes: set[str] = set()
    owner_details = {}
    if args.catalog_audit:
        try:
            report = json.loads(args.catalog_audit.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
            audited = audit_operations(report)
            catalog_routes = declared_catalog_routes(report)
            owner_details = {
                f'{row["operation"]["id"]}@{row["operation"]["revision"]}': row
                for row in report["operations"]
            }
        except (OSError, ValueError, TypeError, KeyError) as error:
            print(f"FAIL catalog audit: {error}", file=sys.stderr)
            return 1
    incomplete = selected - (declared & audited)
    if args.require_complete_v3 and incomplete:
        print(f"FAIL missing Rust declaration or structural V3 evidence: {', '.join(sorted(incomplete))}", file=sys.stderr)
        return 1
    if args.require_complete_v3:
        try:
            verify_retained_interfaces(manifest["product_review"], owner_details, ROOT)
        except ValueError as error:
            print(f"FAIL retained interfaces: {error}", file=sys.stderr)
            return 1
    required = set(args.require_v3_for) | set(args.require_route_for)
    unknown = required - selected
    if unknown:
        print(f"FAIL not a selected action: {', '.join(sorted(unknown))}", file=sys.stderr)
        return 1
    missing_required = required - (declared & audited)
    if missing_required:
        print(f"FAIL missing Rust declaration or structural V3 evidence: {', '.join(sorted(missing_required))}", file=sys.stderr)
        return 1
    missing_routes = set(args.require_route_for) - (declared & audited & catalog_routes)
    if missing_routes:
        print(f"FAIL missing source-declared structural V3 owner route: {', '.join(sorted(missing_routes))}", file=sys.stderr)
        return 1
    # A required evidence gate must fail *before* producing a complete-looking
    # machine-readable report. Otherwise a downstream reader can accidentally
    # consume the JSON body while ignoring the non-zero process exit code.
    if args.coverage_json:
        print(json.dumps(coverage(
            manifest, audited, catalog_routes, source_details=source_details, owner_details=owner_details,
        ), indent=2, ensure_ascii=False))
        return 0
    print(
        "SITE_ARCHITECT_ACTION_MATRIX PASS "
        f"{len(manifest['candidates'])} candidates; "
        f"{manifest['product_review']['final_count']} final target operations; "
        f"{len(selected)} inventory entries, {len(declared)} source-declared "
        f"contracts, {len(selected - declared)} proposed-only, 22 legacy phases "
        f"({len(RESOLVED_LEGACY_PHASES)} source-reviewed dispositions, 0 unresolved legacy phases); 0 readiness claims"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
