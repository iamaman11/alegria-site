#!/usr/bin/env python3
"""Find, inspect, compare, bind or revise an operation in the single #94 source matrix.

Changes are validated in memory and previewed by default. This command never
installs an owner, grants permissions, changes a live route or executes a plan.
"""
from __future__ import annotations

import argparse
import copy
import difflib
import json
import os
from pathlib import Path
import re
import sys
import tempfile

import audit_operation_inventory as ledger
from assemble_site_architect_release_catalog import audit_index
from check_site_architect_action_matrix import (
    ACTION_ID, MATRIX, ROOT, LIFECYCLE_GROUPS, audit_operations, describe_typed_rust_operation, validate,
)


def discover_source(operation: str, root: Path = ROOT) -> str:
    """Find one typed source using the matrix checker's exact revision rules."""
    if not ACTION_ID.fullmatch(operation):
        raise ValueError("use the exact operation.id@revision")
    name, revision = operation.rsplit("@", 1)
    matches: list[str] = []
    rust = (root / "app/rust").resolve()
    for group in ("crates", "services"):
        for path in (rust / group).glob("*/src/**/*.rs"):
            if not path.resolve().is_relative_to(rust):
                continue
            code = path.read_text(encoding="utf-8")
            if f'"{name}"' not in code:
                continue
            try:
                describe_typed_rust_operation(code, name, int(revision))
            except ValueError:
                continue
            matches.append(path.relative_to(root).as_posix())
    if not matches:
        raise ValueError(f"{operation}: no matching typed Rust implementation. "
                         "Pass the source path explicitly to diagnose its declaration.")
    if len(matches) > 1:
        raise ValueError(f"{operation}: ambiguous Rust implementation: " + ", ".join(sorted(matches)))
    return matches[0]


def propose(current: dict, operation: str, source: str | None = None, *, candidate: str | None = None,
            previous: str | None = None) -> dict:
    if not ACTION_ID.fullmatch(operation):
        raise ValueError("use the exact operation.id@revision")
    if source is None:
        source = discover_source(operation)
    path = (ROOT / source).resolve()
    if not path.is_relative_to((ROOT / "app/rust").resolve()) or path.suffix != ".rs" or not path.is_file():
        raise ValueError("expected an existing Rust source file under app/rust")
    result = copy.deepcopy(current)
    declared = result["declared_rust_contracts"]
    refs = {op for row in result["candidates"] for op in row["operations"]}
    if candidate is not None and previous is not None:
        raise ValueError("choose a new candidate or a revision change")
    if previous is not None:
        if previous not in declared or operation in refs:
            raise ValueError("expected an existing source revision and unused successor")
        name, revision = operation.rsplit("@", 1)
        old_name, old_revision = previous.rsplit("@", 1)
        if name != old_name or int(revision) <= int(old_revision):
            raise ValueError("replacement must advance the same operation")
        del declared[previous]
        for row in result["candidates"]:
            row["operations"] = [operation if op == previous else op for op in row["operations"]]
        shared = result["shared_operation_ids"]
        if previous in shared:
            shared[operation] = shared.pop(previous)
    elif candidate is not None:
        if (operation in refs or any(row["id"] == candidate for row in result["candidates"])
                or not re.fullmatch(r"[A-Z]+-[0-9]+[a-z]?", candidate)
                or candidate.split("-")[0] not in LIFECYCLE_GROUPS):
            raise ValueError("need a unique operation and approved lifecycle candidate ID")
        result["candidates"].append({"id": candidate, "decision": "KEEP", "operations": [operation]})
    elif operation not in refs:
        raise ValueError("no selection found, specify --candidate or --previous")
    result["proposed_ports"].pop(operation, None)
    declared[operation] = path.relative_to(ROOT).as_posix()
    return result


def validated_details(data: dict) -> dict:
    rows, row_errors = ledger.candidates()
    phases, phase_errors = ledger.legacy_phases()
    details: dict = {}
    errors = row_errors + phase_errors + validate(data, rows, phases, source_details=details)
    if errors:
        raise ValueError("\n".join(errors))
    return details


def save(path: Path, original: bytes, updated: str) -> None:
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as temp:
        tmp = Path(temp.name)
        temp.write(updated.encode("utf-8"))
    try:
        if path.is_symlink() or path.read_bytes() != original:
            raise ValueError("source matrix changed, inspect the new diff")
        tmp.chmod(path.stat().st_mode)
        os.replace(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


def describe_binding(op: str, details: dict, matrix: dict) -> str:
    ids = [row["id"] for row in matrix["candidates"] if op in row["operations"]]
    failure = details["failure"]
    if "failure_import" in details:
        failure = f"{details['failure_import']} (as {failure})"
    return (f"{op} [{', '.join(ids)}] {details['implementation']}  "
            f"{details['input']} -> {details['output']} / {failure}  {details['path']}")


def read_audit(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def operation_key(row: dict) -> str:
    ref = row["operation"]
    return f'{ref["id"]}@{ref["revision"]}'


def inspect_operations(matrix: dict, operation: str | None, audit: dict | None) -> dict:
    """Report source and optional structural evidence without inferring admission."""
    details = validated_details(matrix)
    if operation is not None and operation not in details:
        raise ValueError(f"{operation}: expected an exact source operation@revision")
    selected = {operation} if operation else set(details)
    result = {"source_count": len(selected), "runtime_readiness": "not_checked"}
    if operation:
        result.update(operation=operation, source=details[operation],
                      candidates=sorted(row["id"] for row in matrix["candidates"]
                                        if operation in row["operations"]))
    if audit is None:
        return {**result, "status": "source_only"}
    audited = audit_operations(audit)
    if missing := sorted(selected - audited):
        raise ValueError("absent from structural audit: " + ", ".join(missing))
    result["status"] = "structural_coverage_only"
    rows = {operation_key(row): row for row in audit["operations"]}
    result["declared_routes"] = sum(rows[op]["route_declared"] for op in selected)
    if operation:
        entry = rows[operation]
        result["audit"] = entry
        # Both endpoints must agree on artifact ID, revision and wire format.
        # Provenance and admissibility still require the installed owner.
        result["schema_matches"] = {
            direction: {
                port: sorted(f"{key}.{other_port}"
                             for key, row in rows.items()
                             for other_port, other in row[opposite].items() if other == dto)
                for port, dto in entry[direction].items()
            }
            for direction, opposite in (("inputs", "outputs"), ("outputs", "inputs"))
        }
    return result


def compare_audits(before: dict, after: dict) -> dict:
    """Optional diagnostic diff, never a release gate or a migration recipe."""
    def index(report: dict) -> tuple[str, dict]:
        audit_operations(report)
        builds = {row["build_id"] for row in report["operations"]}
        if len(builds) != 1:
            raise ValueError("expected one build per audit")
        source = builds.pop()
        return source, audit_index(report, source)

    old_source, old = index(before)
    new_source, new = index(after)
    unchanged = []
    changed = {}
    for key in sorted(old.keys() & new.keys()):
        fields = [field for field in ("owner", "contract_hash", "schema_hash",
                                      "inputs", "outputs", "failure")
                  if old[key][field] != new[key][field]]
        if fields:
            changed[key] = fields
        else:
            unchanged.append(key)
    return {
        "status": "diagnostic_only", "previous_source_sha": old_source,
        "candidate_source_sha": new_source, "unchanged": unchanged,
        "changed": changed, "added": sorted(new.keys() - old.keys()),
        "removed": sorted(old.keys() - new.keys()), "runtime_readiness": "not_checked",
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    find = commands.add_parser("find", help="search IDs, candidate groups, Rust operations, types and paths")
    find.add_argument("query", nargs="?", default="")
    explain = commands.add_parser("explain", help="show exact DTOs and optional audit port matches")
    explain.add_argument("operation")
    check = commands.add_parser("check", help="validate all sources or one operation and optional audit coverage")
    check.add_argument("operation", nargs="?")
    for command in (explain, check):
        command.add_argument("--audit", type=Path, help="JSON output from site-architect catalog-audit")
    diff = commands.add_parser("diff", help="report structural differences between two audits; no release admission")
    diff.add_argument("previous", type=Path)
    diff.add_argument("candidate", type=Path)
    bind = commands.add_parser("bind", help="check a proposed source change and print its diff")
    bind.add_argument("operation")
    bind.add_argument("source", nargs="?", help="Rust path, auto-detected by exact ID and revision if omitted")
    destination = bind.add_mutually_exclusive_group()
    destination.add_argument("--candidate", help="new approved lifecycle candidate ID")
    destination.add_argument("--previous", help="exact operation@revision being superseded")
    bind.add_argument("--write", action="store_true", help="atomically apply the validated change")
    args = parser.parse_args()
    if args.command == "diff":
        comparison = compare_audits(read_audit(args.previous), read_audit(args.candidate))
        print(json.dumps(comparison, indent=2))
        return 0
    original = MATRIX.read_bytes()
    current = json.loads(original)
    if args.command in ("explain", "check"):
        report = inspect_operations(current, args.operation, read_audit(args.audit) if args.audit else None)
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return 0
    if args.command == "find":
        details = validated_details(current)
        found = False
        for op, dto in sorted(details.items()):
            line = describe_binding(op, dto, current)
            if all(word in line.lower() for word in args.query.lower().split()):
                print(line)
                found = True
        return 0 if found else 1
    updated = propose(current, args.operation, args.source, candidate=args.candidate, previous=args.previous)
    details = validated_details(updated)
    print(describe_binding(args.operation, details[args.operation], updated))
    if updated == current:
        print("Already bound to this source")
        return 0
    before = original.decode("utf-8")
    after = json.dumps(updated, indent=2, ensure_ascii=False) + "\n"
    if "\r\n" in before:
        after = after.replace("\n", "\r\n")
    print("".join(difflib.unified_diff(before.splitlines(True), after.splitlines(True),
                                       fromfile=MATRIX.name, tofile=MATRIX.name)), end="")
    if args.write:
        save(MATRIX, original, after)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, ValueError, KeyError) as error:
        print(error, file=sys.stderr)
        raise SystemExit(1)
