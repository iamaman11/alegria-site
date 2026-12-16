#!/usr/bin/env python3
"""Warm reusable Rust library objects after a fully accepted PR.

The mandatory PR CI already compiled and ran the actual unit/integration
tests. Main must not spend minutes relinking those tests and worker binaries:
sccache cannot cache targets that invoke the system linker. A trusted-main
writer therefore warms only cacheable rlib dependency objects for the exact
impact graph, including each selected physical E2E library feature graph.
This does not claim to warm test-only dev-dependencies or linked binaries.
"""

from __future__ import annotations

import argparse
import json
import os
import shlex
import subprocess
import sys
from pathlib import Path

from cargo_feedback import run_cargo
from ci_impact import (
    ROOT, WORKSPACE, load_cargo_metadata, suite_commands_for_report,
    main_cache_prime_required, workspace_graph,
)
from check_worker_dependency_skeleton import graph_signature
from prepare_worker_build_context import SKELETON_ROOT, write_dependency_skeleton
from scoped_ci_artifacts import FULL_RELEASE_COMMANDS


def prime_commands_for_report(report: dict, metadata: dict) -> list[list[str]]:
    """Compile affected library objects, not non-cacheable test/bin targets.

    Cargo's own metadata is authoritative for target kinds: do not infer a
    package is a library from its path/name, or silently skip an unknown crate.
    """
    selected_suites = suite_commands_for_report(report)
    affected = report.get("affected_crates")
    if not isinstance(affected, list) or len(set(affected)) != len(affected):
        raise ValueError("invalid affected crate selection for cache priming")
    members = set(metadata["workspace_members"])
    packages = [pkg for pkg in metadata["packages"] if pkg["id"] in members]
    if len(packages) != len(members):
        raise ValueError("incomplete Cargo metadata for cache priming")
    by_name = {pkg["name"]: pkg for pkg in packages}
    if len(by_name) != len(packages) or not set(affected).issubset(by_name):
        raise ValueError("unknown or ambiguous Cargo package in accepted-main impact")

    libraries = sorted(
        name for name in affected
        if any("lib" in target["kind"] or "rlib" in target["kind"]
               for target in by_name[name]["targets"])
    )
    commands: list[list[str]] = []
    if libraries:
        command = ["cargo", "build", "--locked", "--lib"]
        for name in libraries:
            command.extend(["--package", name])
        commands.append(command)

    # The physical suite registry is authoritative for the package and
    # features. Compile one library graph per distinct selected package.
    # Joining them into one Cargo invocation would unify features across
    # owners and populate different compiler cache keys than the PR readers.
    # Fail closed if a new suite changes the supported command shape.
    e2e_packages: set[str] = set()
    for suite, command in selected_suites:
        if (len(command) != 11 or command[:3] != ["cargo", "test", "-p"]
                or command[4:7] != ["--features", "e2e", "--lib"]
                or not command[7] or command[8:] != ["--locked", "--", "--nocapture"]):
            raise ValueError(f"unsupported cache-prime E2E command for {suite}")
        package = command[3]
        if package not in by_name or not any(
            "lib" in target["kind"] or "rlib" in target["kind"]
            for target in by_name[package]["targets"]
        ):
            raise ValueError(f"E2E suite {suite} selected without {package} library")
        e2e_packages.add(package)
    for package in sorted(e2e_packages):
        commands.append([
            "cargo", "build", "--locked", "--package", package,
            "--features", "e2e", "--lib",
        ])
    return commands


def release_dependency_commands_for_report(report: dict) -> list[tuple[str, tuple[str, ...]]]:
    """Reuse the accepted impact and exact full-PR release compiler graphs."""
    suite_commands_for_report(report)
    if not main_cache_prime_required(report["changed_paths"]):
        return []
    affected = report["affected_crates"]
    if not isinstance(affected, list) or len(set(affected)) != len(affected):
        raise ValueError("invalid native release cache selection")
    commands: list[tuple[str, tuple[str, ...]]] = []
    for owner, command in FULL_RELEASE_COMMANDS.items():
        packages = {command[index + 1] for index, token in enumerate(command) if token == "-p"}
        if report["analysis"] == "full" or packages.intersection(affected):
            commands.append((owner, command))
    return commands


def prepare_release_dependencies(report: dict, destination: Path) -> int:
    commands = release_dependency_commands_for_report(report)
    if not commands:
        print("MAIN_NATIVE_RELEASE_DEPENDENCIES=SKIPPED no changed dependency graph", flush=True)
        return 0
    if destination.exists():
        raise ValueError("refuse existing native release dependency scratch directory")
    destination.mkdir(parents=True)
    metadata = load_cargo_metadata()
    owners, _ = workspace_graph(metadata)
    # Reuse the existing Docker dependency skeleton. No real application
    # source or linked product executable is built in this scratch tree.
    write_dependency_skeleton(destination, metadata=metadata, owners=owners,
                              release=set(owners.values()), root=ROOT, source_root=ROOT)
    skeleton = destination / SKELETON_ROOT
    if graph_signature(metadata) != graph_signature(
        load_cargo_metadata(workspace=skeleton / "app/rust")
    ):
        raise ValueError("MAIN_NATIVE_RELEASE_DEPENDENCIES=FAIL Cargo graph mismatch")
    lines = ["#!/usr/bin/env bash", "set -euo pipefail"]
    for owner, command in commands:
        lines.extend((
            f"echo MAIN_NATIVE_RELEASE_DEPENDENCY_GRAPH={owner}",
            shlex.join(command),
            'python3 /cache-reporter.py --log "$SCCACHE_ERROR_LOG" --require-writer',
        ))
    (skeleton / "prime-release-deps.sh").write_text("\n".join(lines) + "\n", encoding="utf-8")
    print("MAIN_NATIVE_RELEASE_DEPENDENCIES=SELECTED graphs="
          + ",".join(owner for owner, _ in commands), flush=True)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--base-sha", required=True)
    parser.add_argument("--source-sha", required=True)
    parser.add_argument("--prepare-release-dependencies", type=Path)
    args = parser.parse_args()
    actual_sha = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True,
    ).strip()
    if actual_sha != args.source_sha:
        raise ValueError("MAIN_CACHE_PRIME=FAIL checked out source differs from accepted main")
    report = json.loads(args.report.read_text(encoding="utf-8"))
    if (report.get("source_sha") != actual_sha or report.get("head_sha") != actual_sha
            or report.get("base_sha") != args.base_sha or report.get("base") != args.base_sha):
        raise ValueError("MAIN_CACHE_PRIME=FAIL impact plan not bound to exact accepted main SHA")

    if not main_cache_prime_required(report["changed_paths"]):
        print("MAIN_CACHE_PRIME=SKIPPED unchanged dependency inputs", flush=True)
        return 0
    if args.prepare_release_dependencies is not None:
        return prepare_release_dependencies(report, args.prepare_release_dependencies)

    commands = prime_commands_for_report(report, load_cargo_metadata())
    if not commands:
        print("MAIN_CACHE_PRIME=SKIPPED no reusable library objects changed", flush=True)
        return 0
    print(
        f"MAIN_CACHE_PRIME=SCOPED analysis={report['analysis']} "
        f"affected={','.join(report['affected_crates']) or '-'} "
        f"suites={','.join(report['selected_suites']) or '-'} commands={len(commands)}",
        flush=True,
    )
    measurements = []
    for command in commands:
        print("MAIN_CACHE_PRIME_COMMAND=" + " ".join(command), flush=True)
        measurements.append(run_cargo(command, cwd=WORKSPACE))
        # Do not continue into another expensive graph after a real backend
        # rejection. The same daemon's counters and classified log are used.
        subprocess.run(
            [sys.executable, str(ROOT / "automation/report_sccache_failures.py"),
             "--log", os.environ["SCCACHE_ERROR_LOG"], "--require-writer"],
            check=True,
        )
    # Compiler-object telemetry only; the PR gate owns all test acceptance.
    print("MAIN_CACHE_PRIME=COMPILED measurements=" + str(len(measurements)), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
