#!/usr/bin/env python3
"""Run the complete package-selected default test graph for one workspace layer."""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import subprocess

from ci_impact import WORKSPACE, load_cargo_metadata


def workspace_test_groups(metadata: dict, workspace: Path) -> dict[str, list[str]]:
    """Every Cargo workspace member belongs to exactly one physical test owner."""
    groups: dict[str, list[str]] = {"crates": [], "services": []}
    members = metadata["workspace_members"]
    if not isinstance(members, list) or not members or len(members) != len(set(members)):
        raise ValueError("invalid or duplicate Cargo workspace members")
    seen_ids: set[str] = set()
    seen_names: set[str] = set()
    for package in metadata["packages"]:
        if package["id"] not in members:
            continue
        name = package["name"]
        manifest = Path(package["manifest_path"]).resolve().relative_to(workspace.resolve())
        if (len(manifest.parts) != 3 or manifest.parts[0] not in groups
                or manifest.name != "Cargo.toml"
                or package["id"] in seen_ids or name in seen_names
                or not isinstance(name, str) or not name or name.startswith("-")):
            raise ValueError(f"unreviewed or duplicate workspace test owner: {name}")
        seen_ids.add(package["id"])
        seen_names.add(name)
        groups[manifest.parts[0]].append(name)
    if seen_ids != set(members) or any(not names for names in groups.values()):
        raise ValueError("workspace test partition incomplete")
    return {group: sorted(names) for group, names in groups.items()}


def test_command(groups: dict[str, list[str]], group: str) -> list[str]:
    if group not in groups or not groups[group]:
        raise ValueError("empty or unknown workspace test group")
    command = ["cargo", "test", "--locked", "--timings"]
    for package in groups[group]:
        command.extend(("--package", package))
    return command


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--group", choices=("crates", "services"), required=True)
    parser.add_argument("--browser-artifact-dir", type=Path,
                        help="Package the exact infrastructure lib test from this crate run")
    args = parser.parse_args()
    if args.browser_artifact_dir is not None and args.group != "crates":
        parser.error("browser test artifact must come from the complete crate test group")
    groups = workspace_test_groups(load_cargo_metadata(), WORKSPACE)
    print("CI_WORKSPACE_TEST_PARTITION "
          + " ".join(f"{key}={','.join(values)}" for key, values in groups.items()), flush=True)
    command = test_command(groups, args.group)
    print("CI_WORKSPACE_TEST_COMMAND=" + " ".join(command), flush=True)
    if args.browser_artifact_dir is not None:
        from cargo_feedback import run_cargo
        from run_scoped_cargo_feedback import precompiled_verify_executable
        from rust_ci_artifacts import package

        measurement = run_cargo(command, cwd=WORKSPACE)
        executable = precompiled_verify_executable(measurement, package="infrastructure")
        package("browser_adapter_test", os.environ["GITHUB_SHA"],
                args.browser_artifact_dir, harness=executable)
        print("CI_BROWSER_TEST_ARTIFACT=PASS reused_workspace_compiler_output", flush=True)
    else:
        subprocess.run(command, cwd=WORKSPACE, check=True)
    print(f"CI_WORKSPACE_TEST=PASS group={args.group} packages={len(groups[args.group])}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
