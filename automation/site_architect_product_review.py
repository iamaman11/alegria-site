"""Cross-check the #94 / #235 review inside the existing action matrix.

Related operations are evidence to inspect, never an executable alias.
"""
from __future__ import annotations

import csv
import re
from collections import defaultdict
from pathlib import Path


def unique_object(pairs: list[tuple[str, object]]) -> dict:
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def validate_review(review: object, operations: set[str], root: Path) -> list[str]:
    fields = {
        "tasks": {"name", "outcome"},
        "actions": {"name", "tasks", "intent", "effect", "acceptance", "stage"},
        "contracts": {"number", "stage", "decision", "actions", "user", "check"},
        "baseline": {"decision", "actions", "reason", "related"},
        "proposals": {"name", "actions", "change", "scope"},
    }
    if not isinstance(review, dict) or review.keys() != fields.keys():
        return ["invalid product_review sections"]
    errors = []
    for group, required in fields.items():
        rows = review[group]
        if not isinstance(rows, dict) or not rows:
            return [f"invalid product_review.{group}"]
        for key, row in rows.items():
            expected = required.copy()
            if group == "contracts" and isinstance(row, dict) and row.get("decision") == "CONSOLIDATE":
                expected.add("successors")
            if group == "actions" and isinstance(row, dict) and row.get("gap") is True:
                expected.add("gap")
            if not isinstance(row, dict) or row.keys() != expected:
                return [f"{key}: invalid product_review.{group} fields"]
            for field, value in row.items():
                if field in {"actions", "tasks", "successors", "related"}:
                    if not (isinstance(value, list) and value and all(isinstance(s, str) for s in value)
                            and len(set(value)) == len(value)):
                        return [f"{key}: invalid or duplicate {field}"]
                elif field in {"stage", "number"}:
                    if type(value) is not int or (field == "stage" and not 2 <= value <= 9):
                        return [f"{key}: invalid {field}"]
                elif field != "gap" and (not isinstance(value, str) or not value.strip()):
                    return [f"{key}: empty or invalid {field}"]

    tasks, actions, contracts = review["tasks"], review["actions"], review["contracts"]
    if contracts.keys() != operations:
        errors.append("product_review must cover the exact selected operation revisions")
    # Numbers are stable citations to the original experiment. Never infer them
    # from JSON order or silently attach an old experiment to a newer revision.
    with (root / "docs/SITE_ARCHITECT_PRODUCT_EVIDENCE.csv").open(encoding="utf-8") as source:
        evidence = {row["operation"]: int(row["number"]) for row in csv.DictReader(source)}
    for group in ("baseline", "contracts", "proposals"):
        for key, row in review[group].items():
            if not set(row["actions"]) <= actions.keys():
                errors.append(f"{key}: unknown target action")
            if group == "proposals":
                if not re.fullmatch(r"[AB][1-9][0-9]*", key) or row["change"] not in (
                    "extend", "internal", "new_source"
                ):
                    errors.append(f"{key}: invalid proposal")
                continue
            if row["decision"] not in {"KEEP", "REVISE", "INTERNAL", "CONSOLIDATE"}:
                errors.append(f"{key}: unknown review decision")
            if group == "baseline":
                if not re.fullmatch(r"[a-z][a-z0-9_.]+@[1-9][0-9]*", key) or not set(row["related"]) <= contracts.keys():
                    errors.append(f"{key}: missing versioned migration link")
                continue
            if evidence.get(key) != row["number"]:
                errors.append(f"{key}: wrong #235 evidence number or revision")
            for successor in row.get("successors", []):
                if contracts.get(successor, {}).get("decision") not in {"KEEP", "REVISE"}:
                    errors.append(f"{key}: unknown or retiring successor {successor}")

    by_action = defaultdict(list)
    for key, row in contracts.items():
        for action in row["actions"]:
            by_action[action].append(key)
    linked_tasks = set()
    for key, action in actions.items():
        if not re.fullmatch(r"[A-Z][0-9]{2}", key) or action["effect"] not in {"P", "R", "W", "M", "X"}:
            errors.append(f"{key}: invalid target or effect")
        if action.get("gap", False) != (key not in by_action):
            errors.append(f"{key}: expected explicit gap exactly when no related operation exists")
        linked_tasks.update(action["tasks"])
    if linked_tasks != tasks.keys() or any(not re.fullmatch(r"U[0-9]{2}", key) for key in tasks):
        errors.append("task references do not cover the user map exactly")
    return errors
