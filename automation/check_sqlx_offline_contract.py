#!/usr/bin/env python3
"""Require SQLx offline cache and offline mode at the actual Cargo CI owner."""
from __future__ import annotations

from pathlib import Path
import re


ROOT = Path(__file__).resolve().parents[1]
WORKSPACE = ROOT / "app" / "rust"
WORKSPACE_CARGO = WORKSPACE / "Cargo.toml"
SQLX_CACHE = WORKSPACE / ".sqlx"
CI_WORKFLOW = ROOT / ".github" / "workflows" / "ci.yml"
TEMPORAL_DOCKERFILE = ROOT / "app" / "rust" / "services" / "temporal" / "Dockerfile"


def must_contain(path: Path, needle: str) -> str | None:
    text = path.read_text(encoding="utf-8")
    if needle not in text:
        return f"missing `{needle}` in {path.relative_to(ROOT)}"
    return None


def cargo_step_failures(workflow: str) -> list[str]:
    """Require offline SQLx at the exact compiler step of each physical owner."""
    failures: list[str] = []
    expected = (
        ("architecture-and-rust", "Changed Rust crates and dependent consumers",
         "python3 automation/run_scoped_cargo_feedback.py", "scoped", False),
        ("verify", "Workspace crate tests and both mandatory policy phases",
         "python3 automation/run_workspace_tests.py --group crates", "full", False),
        ("rust-workspace-services", "Run exact selected workspace service tests",
         "python3 automation/run_workspace_tests.py --group services", "full", True),
    )
    for owner, name, command, scope, job_scope in expected:
        owner_marker = f"  {owner}:\n"
        if workflow.count(owner_marker) != 1:
            failures.append(f"missing or duplicate Rust owner: {owner}")
            continue
        rust = re.split(r"(?m)^  [a-z][a-z0-9_-]*:\s*$",
                        workflow.split(owner_marker, 1)[1], maxsplit=1)[0]
        marker = f"      - name: {name}\n"
        if rust.count(marker) != 1:
            failures.append(f"missing or duplicate Rust owner step: {name}")
            continue
        step = re.split(r"(?m)^      - ", rust.split(marker, 1)[1], maxsplit=1)[0]
        if not re.search(r'(?m)^          SQLX_OFFLINE: "true"$', step):
            failures.append(f"SQLX_OFFLINE not enabled in Rust step: {name}")
        if command not in step:
            failures.append(f"missing Cargo command in Rust step: {name}")
        condition = f"needs.impact.outputs.cargo_scope == '{scope}'"
        if job_scope:
            header = rust.split("    steps:\n", 1)[0]
            guards = re.findall(r"(?m)^    if: (.+)$", header)
            selected = f"contains(fromJSON(needs.impact.outputs.selected_ci_jobs), '{owner}')"
            if (len(guards) != 1 or condition not in guards[0] or selected not in guards[0]):
                failures.append(f"incorrect Cargo scope or selection for Rust owner: {owner}")
        elif f"        if: {condition}\n" not in step:
            failures.append(f"incorrect Cargo scope for Rust step: {name}")
    return failures


def main() -> int:
    failures: list[str] = []
    if not SQLX_CACHE.exists():
        failures.append("missing app/rust/.sqlx cache directory")
    elif not list(SQLX_CACHE.glob("query-*.json")):
        failures.append("app/rust/.sqlx has no query cache files")

    for item in (
        must_contain(WORKSPACE_CARGO, '"macros"'),
        must_contain(TEMPORAL_DOCKERFILE, "ENV SQLX_OFFLINE=true"),
    ):
        if item is not None:
            failures.append(item)
    if not CI_WORKFLOW.is_file():
        failures.append("missing canonical .github/workflows/ci.yml")
    else:
        failures.extend(cargo_step_failures(CI_WORKFLOW.read_text(encoding="utf-8")))

    if failures:
        print("SQLX_OFFLINE_CONTRACT: FAILED")
        for failure in failures:
            print(f"- {failure}")
        return 1

    print("SQLX_OFFLINE_CONTRACT: OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
