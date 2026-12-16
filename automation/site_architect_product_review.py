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


def _identifiers(values: object, known: dict) -> bool:
    return (isinstance(values, list) and all(isinstance(v, str) and v in known for v in values)
            and len(set(values)) == len(values))


def _resolution(action: str, decision: object, root: Path) -> list[str]:
    if (not isinstance(decision, dict)
            or decision.keys() != {"basis", "decision", "negative", "evidence"}
            or decision["basis"] not in ("missing", "coupled", "control_plane")
            or not all(isinstance(decision[k], str) and decision[k].strip() for k in ("decision", "negative"))
            or not isinstance(decision["evidence"], list) or not decision["evidence"]):
        return [f"{action}: missing resolution, negative case or source evidence"]
    for source in decision["evidence"]:
        if not isinstance(source, str) or not re.fullmatch(r"app/rust/[a-z_0-9/]+\.rs#\w+", source):
            return [f"{action}: invalid evidence reference"]
        name, symbol = source.split("#")
        path = (root / name).resolve()
        if (not path.is_relative_to(root.resolve()) or not path.is_file()
                or not re.search(rf"\b(?:fn|struct|enum)\s+{symbol}\b", path.read_text(encoding="utf-8"))):
            return [f"{action}: missing evidence {source}"]
    return []


def _validate_targets(review: dict, root: Path) -> list[str]:
    actions, contracts = review["actions"], review["contracts"]
    final_ids = set()
    migrated = set()
    errors = []
    for action, target in actions.items():
        basis = target["input_basis"]
        if (not isinstance(basis, dict) or basis.keys() != {"example", "from_actions"}
                or not isinstance(basis["example"], str) or not basis["example"].strip()
                or not _identifiers(basis["from_actions"], actions) or action in basis["from_actions"]):
            return [f"{action}: invalid independent input or evidence producers"]
        if target.get("gap"):
            errors.extend(_resolution(action, target["resolution"], root))
        specs = target["operations"]
        if not isinstance(specs, dict) or not specs:
            return [f"{action}: no final operation"]
        for key, spec in specs.items():
            if not re.fullmatch(r"[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*)+@[1-9][0-9]*", key):
                return [f"{key}: invalid final reference"]
            name, version = key.split("@")
            if name in final_ids:
                errors.append(f"{key}: multiple final versions or owners")
            final_ids.add(name)
            fields = {"mode", "owner", "authority", "effect", "sources", "readback"}
            if not isinstance(spec, dict) or not fields <= spec.keys():
                return [f"{key}: missing owner contract fields"]
            mode, effect = spec["mode"], spec["effect"]
            if mode not in ("retain", "revise", "add", "split", "expose"):
                return [f"{key}: unknown transition"]
            if mode != "retain":
                fields.add("ports")
                ports = spec.get("ports")
                if (not isinstance(ports, dict) or ports.keys() != {"input", "output", "failure"}
                        or not all(isinstance(v, str) and re.fullmatch(r"[A-Z][A-Za-z0-9]+", v)
                                   for v in ports.values())):
                    return [f"{key}: new interface requires named input, output and failure"]
            if (spec.keys() != fields or effect not in ("P", "R", "W", "M", "X")
                    or not all(isinstance(spec[k], str) and re.fullmatch(r"[a-z][a-z0-9_.]*", spec[k])
                               for k in ("owner", "authority"))
                    or (effect == "P") != (spec["authority"] == "pure")):
                return [f"{key}: invalid effect, authority or target fields"]
            origins, reads = spec["sources"], spec["readback"]
            if not _identifiers(origins, contracts) or not _identifiers(reads, actions):
                return [f"{key}: unknown or repeated source/readback reference"]
            if effect in ("W", "X") and not reads:
                errors.append(f"{key}: missing read after mutation")
            for ref in reads:
                related = actions[ref]["operations"]
                if not isinstance(related, dict) or not any(
                    isinstance(o, dict) and o.get("effect") in ("R", "M") for o in related.values()
                ):
                    errors.append(f"{key}: readback must lead to a read or observation")
            migrated.update(origins)
            if mode == "retain":
                if key not in origins or contracts[key]["decision"] != "KEEP":
                    errors.append(f"{key}: retained revision lacks matching evidence")
            else:
                previous = [s for s in contracts if s.split("@")[0] == name]
                if any(s not in origins or int(s.split("@")[1]) >= int(version) for s in previous):
                    errors.append(f"{key}: changed contract must advance its own version")
                if not previous and version != "1":
                    errors.append(f"{key}: a new contract starts at revision 1")
                if mode in ("revise", "split") and not origins or mode == "add" and origins:
                    errors.append(f"{key}: inconsistent transition lineage")
    if migrated != contracts.keys():
        errors.append(f"missing final destinations for {sorted(contracts.keys() - migrated)}")
    if type(review["final_count"]) is not int or len(final_ids) != review["final_count"]:
        errors.append("final operation count differs from unique versioned product decisions")
    return errors


def validate_review(review: object, operations: set[str], root: Path) -> list[str]:
    fields = {
        "tasks": {"name", "outcome"},
        "actions": {"name", "tasks", "intent", "effect", "acceptance", "stage", "operations", "input_basis"},
        "contracts": {"number", "stage", "decision", "actions", "user", "check"},
        "baseline": {"decision", "actions", "reason", "related"},
        "proposals": {"name", "actions", "change", "scope"},
    }
    if not isinstance(review, dict) or review.keys() != fields.keys() | {"final_count"}:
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
                expected.update(("gap", "resolution"))
            if not isinstance(row, dict) or row.keys() != expected:
                return [f"{key}: invalid product_review.{group} fields"]
            for field, value in row.items():
                if field in {"operations", "resolution", "input_basis"}:
                    continue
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
    targets = {key for row in actions.values() if isinstance(row.get("operations"), dict)
               for key in row["operations"]}
    if not contracts.keys() <= operations or not operations <= contracts.keys() | targets:
        errors.append("product_review must cover the exact selected operation revisions")
    # Numbers are stable citations to the original experiment. Never infer them
    # from JSON order or silently attach an old experiment to a newer revision.
    with (root / "docs/SITE_ARCHITECT_PRODUCT_EVIDENCE.csv").open(encoding="utf-8") as source:
        evidence = {row["operation"]: int(row["number"]) for row in csv.DictReader(source)}
    if contracts.keys() != evidence.keys():
        errors.append("product_review must cover the exact selected operation revisions from #235")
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
    errors.extend(_validate_targets(review, root))
    return errors


def verify_retained_interfaces(review: dict, owners: dict, root: Path) -> None:
    """A retained wire needs its real owner and both historical fingerprints."""
    with (root / "docs/SITE_ARCHITECT_PRODUCT_EVIDENCE.csv").open(encoding="utf-8") as source:
        evidence = {row["operation"]: row for row in csv.DictReader(source)}
    for action in review["actions"].values():
        for key, spec in action["operations"].items():
            if spec["mode"] != "retain":
                continue
            actual = owners.get(key, {})
            if (actual.get("owner") != spec["owner"]
                    or actual.get("contract_hash") != evidence[key]["contract_hash"]
                    or actual.get("schema_hash") != evidence[key]["owner_schema_hash"]):
                raise ValueError(f"{key}: owner or interface changed without revising the target")
