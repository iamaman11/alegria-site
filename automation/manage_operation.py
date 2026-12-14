#!/usr/bin/env python3
"""Find, bind or revise an operation in the single #94 source matrix.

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
from check_site_architect_action_matrix import ACTION_ID, MATRIX, ROOT, LIFECYCLE_GROUPS, validate


def propose(current: dict, operation: str, source: str, *, candidate: str | None = None,
            previous: str | None = None) -> dict:
    if not ACTION_ID.fullmatch(operation):
        raise ValueError("use the exact operation.id@revision")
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


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    find = commands.add_parser("find", help="search IDs, candidate groups, Rust operations, types and paths")
    find.add_argument("query", nargs="?", default="")
    bind = commands.add_parser("bind", help="check a proposed source change and print its diff")
    bind.add_argument("operation")
    bind.add_argument("source")
    destination = bind.add_mutually_exclusive_group()
    destination.add_argument("--candidate", help="new approved lifecycle candidate ID")
    destination.add_argument("--previous", help="exact operation@revision being superseded")
    bind.add_argument("--write", action="store_true", help="atomically apply the validated change")
    args = parser.parse_args()
    original = MATRIX.read_bytes()
    current = json.loads(original)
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
