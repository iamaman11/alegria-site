#!/usr/bin/env python3
"""Prepare an exact-SHA dependency-scoped Docker context for a known owner.

Cargo still resolves the original workspace manifests and Cargo.lock. A crate
outside the actual Worker/CLI dependency closure gets a metadata-only inert
target, so editing that crate's Rust source cannot invalidate the release
compilation layer. The accepted legacy image owner comes from ci_impact.py;
Additional owner package names are explicitly allowed only for opt-in isolated
image evaluation and never become accepted Worker release selectors.
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import tomllib
from collections import deque
from pathlib import Path

from ci_impact import (
    IMAGE_OWNERS, ROOT, WORKER_NONDELIVERY_FILES, WORKER_PACKAGING_FILES,
    load_cargo_metadata, workspace_graph,
)


SKELETON_ROOT = "dependency-skeleton"
V3_DOCKERFILE = "infra/temporal/Dockerfile.v3"
V7_PURE_DOCKERFILE = "infra/temporal/Dockerfile.v7-pure"
IMAGE_CONTEXT_ROOTS = {
    "temporal-worker": frozenset(IMAGE_OWNERS["temporal-worker"]["crates"]),
    "temporal-orchestrator-v3": frozenset({"temporal_orchestrator"}),
    "temporal-pg-effects-v3": frozenset({"temporal_pg_effects"}),
    "temporal-acquisition-pure-v1": frozenset({"temporal_acquisition_pure"}),
    "acquisition-source-issuer-v1": frozenset({"acquisition_source_issuer"}),
    "one-step-request-issuer-v1": frozenset({"one_step_request_issuer"}),
}


def dependency_skeleton_targets(
    metadata: dict, owners: dict[str, str], release: set[str], *, root: Path,
) -> dict[str, str]:
    """Map actual Cargo library/binary entrypoints to inert dependency stubs.

    Cargo metadata, not a second hand-maintained package list, owns target
    discovery. The first Docker layer retains the original locked manifests,
    but has neither production Rust bodies nor active workspace build scripts.
    """
    packages = {package["name"]: package for package in metadata["packages"]}
    if not release <= packages.keys():
        raise ValueError("dependency skeleton is missing release packages")
    targets: dict[str, str] = {}
    for directory, package_name in sorted(owners.items()):
        if package_name not in release:
            continue
        found = False
        for target in packages[package_name]["targets"]:
            kind = set(target["kind"])
            if kind & {"lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"}:
                content = "// Cargo dependency skeleton: real implementation copied in the next layer.\n"
            elif kind & {"bin", "custom-build"}:
                content = "fn main() {}\n"
            else:
                # Examples, benches and tests are not part of cargo build.
                continue
            target_source = Path(target["src_path"]).resolve()
            try:
                relpath = target_source.relative_to(root.resolve()).as_posix()
            except ValueError as exc:
                raise ValueError(f"Cargo target escaped the repository: {target_source}") from exc
            if not relpath.startswith(directory + "/"):
                raise ValueError(f"Cargo target escaped its owning crate: {relpath}")
            if relpath in targets:
                raise ValueError(f"duplicate Cargo target: {relpath}")
            targets[relpath] = content
            found = True
        if not found:
            raise ValueError(f"release crate has no buildable lib/bin: {package_name}")
    return targets


def write_dependency_skeleton(
    destination: Path, *, metadata: dict, owners: dict[str, str],
    release: set[str], root: Path, source_root: Path | None = None,
) -> None:
    """Prepare exact dependency-only Cargo inputs, not application binaries.

    BuildKit cache mounts are not included in `cache-to: type=gha`; a native
    Cargo compile against stable stub targets gives real reusable .rlib files
    in the layer instead. It is rebuilt when Cargo manifests/lock change, but
    not when Rust functions, protobuf schemas or workspace build.rs change.
    """
    actual = destination if source_root is None else source_root
    skeleton = destination / SKELETON_ROOT / "app"
    # The canonical workspace inventory already identifies every manifest.
    # Do not recursively scan Rust sources or a populated target directory.
    manifests = {"app/rust/Cargo.toml", "app/rust/Cargo.lock",
                 *(f"{directory}/Cargo.toml" for directory in owners)}
    for relpath in sorted(manifests):
        source = actual / relpath
        if not source.is_file():
            raise ValueError(f"dependency skeleton missing manifest: {relpath}")
        target = destination / SKELETON_ROOT / relpath
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)

    # Cargo clean takes package selectors from the same workspace inventory.
    # No paths, shell syntax or optional targets are accepted in this file.
    packages = sorted(owners.values())
    if not packages or any(not re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_-]*", name) for name in packages):
        raise ValueError("invalid dependency skeleton package inventory")
    (skeleton / "workspace-packages").write_text(
        "".join(f"--package {name}\n" for name in packages), encoding="utf-8",
    )
    stubs = dependency_skeleton_targets(metadata, owners, release, root=root)
    for relpath, content in sorted(stubs.items()):
        if not (actual / relpath).is_file():
            raise ValueError(f"Cargo entrypoint missing from release context: {relpath}")
        target = destination / SKELETON_ROOT / relpath
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")
    for directory, package_name in owners.items():
        if package_name not in release:
            # Preserve the same inert non-consumer placeholder as the actual
            # release context, to maintain workspace resolution parity.
            stub = actual / directory / "src/lib.rs"
            target = destination / SKELETON_ROOT / directory / "src/lib.rs"
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(stub, target)


def release_closure(
    owners: dict[str, str], reverse: dict[str, set[str]], *,
    image_owner: str = "temporal-worker",
) -> set[str]:
    """Follow the same verified Cargo graph in the dependency direction."""
    if image_owner not in IMAGE_CONTEXT_ROOTS:
        raise ValueError(f"unknown Cargo image context owner: {image_owner}")
    direct_dependencies = {name: set() for name in reverse}
    for dependency, consumers in reverse.items():
        for consumer in consumers:
            direct_dependencies[consumer].add(dependency)
    roots = set(IMAGE_CONTEXT_ROOTS[image_owner])
    if not roots <= direct_dependencies.keys() or set(owners.values()) != set(reverse):
        raise ValueError(f"{image_owner} image roots or workspace graph are incomplete")
    result: set[str] = set()
    pending = deque(sorted(roots))
    while pending:
        package = pending.popleft()
        if package not in result:
            result.add(package)
            pending.extend(sorted(direct_dependencies[package] - result))
    return result


def runtime_context_files(tracked: set[str]) -> set[str]:
    """The delivered Publishing assets and Python tools, without Rust inputs."""
    return {
        path for path in tracked
        if path not in WORKER_NONDELIVERY_FILES
        and (path.startswith("infra/cloudflare/seo-static/") or path in WORKER_PACKAGING_FILES)
    }


def context_files(
    tracked: set[str], owners: dict[str, str], release: set[str], *,
    image_owner: str = "temporal-worker",
) -> set[str]:
    """Whitelist Cargo resolution, compiled sources and delivered assets."""
    if image_owner not in IMAGE_CONTEXT_ROOTS:
        raise ValueError(f"unknown Cargo image context owner: {image_owner}")
    mandatory = {"app/rust/Cargo.toml", "app/rust/Cargo.lock"}
    mandatory.update(f"{directory}/Cargo.toml" for directory in owners)
    if not mandatory <= tracked:
        raise ValueError("missing tracked workspace manifest or Cargo.lock")
    paths = set(mandatory)
    if image_owner == "temporal-worker":
        paths.update(runtime_context_files(tracked))
    for path in tracked:
        # The static release directory has one tracked explanation-only file.
        # It is never delivered by the Worker and must not change the image
        # layers or trigger a new attested production artifact on its own.
        if path in WORKER_NONDELIVERY_FILES:
            continue
        if path.startswith(("app/rust/.sqlx/", "app/contracts/proto/", "app/analytics_lab/proto/")):
            paths.add(path)
        for directory, package in owners.items():
            if package in release and path.startswith(directory + "/"):
                # The actual compilation closure owns its non-document inputs.
                # README and Dockerfile edits must not poison the Rust layer.
                if not path.endswith(".md") and "/Dockerfile" not in path:
                    paths.add(path)
                break
    required = {
        "app/contracts/proto/read_api.proto",
        "app/contracts/proto/rules.proto",
        "app/contracts/proto/condition.proto",
        "app/contracts/proto/sync.proto",
        "app/contracts/proto/temporal_payloads.proto",
        "app/analytics_lab/proto/analytics.proto",
    }
    if not required <= paths:
        raise ValueError("missing generated-protobuf input for release compilation")
    if image_owner != "temporal-worker":
        if V3_DOCKERFILE not in tracked:
            raise ValueError("missing tracked V3 Dockerfile for isolated context")
        paths.add(V3_DOCKERFILE)
        # The V7 deploy-only pure candidate uses this *same* exact-SHA Cargo
        # owner closure, but a dedicated Dockerfile that can never choose the
        # PG or legacy executable. It is absent in older historical checkouts.
        if image_owner == "temporal-orchestrator-v3" and V7_PURE_DOCKERFILE in tracked:
            paths.add(V7_PURE_DOCKERFILE)
    return paths


def tracked_files(*, root: Path = ROOT) -> set[str]:
    raw = subprocess.check_output(["git", "ls-files", "-z"], cwd=root)
    return {path for path in raw.decode("utf-8").split("\0") if path}


def copy_context_inputs(destination: Path, paths: set[str], root: Path) -> None:
    if destination.exists():
        raise ValueError("release context destination must not already exist")
    destination.mkdir(parents=True)
    for relpath in sorted(paths):
        source = root / relpath
        if not source.is_file() or source.is_symlink():
            raise ValueError(f"unsafe or missing tracked release input: {relpath}")
        target = destination / relpath
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)


def build_context(
    destination: Path, source_sha: str, *, root: Path = ROOT,
    image_owner: str = "temporal-worker", runtime_only: bool = False,
) -> dict:
    if image_owner not in IMAGE_CONTEXT_ROOTS:
        raise ValueError(f"unknown Cargo image context owner: {image_owner}")
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    if len(source_sha) != 40 or head != source_sha:
        raise ValueError("release context must use the exact accepted source SHA")
    if subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"], cwd=root):
        raise ValueError("release source has uncommitted tracked changes")

    tracked = tracked_files(root=root)
    if runtime_only:
        if image_owner != "temporal-worker":
            raise ValueError("runtime-only context is reserved for prebuilt Publishing")
        paths = runtime_context_files(tracked)
        required = WORKER_PACKAGING_FILES | {
            "infra/cloudflare/seo-static/package.json",
            "infra/cloudflare/seo-static/astro/package.json",
            "infra/cloudflare/seo-static/astro/package-lock.json",
        }
        if not required <= paths:
            raise ValueError("runtime-only Publishing context is missing delivered inputs")
        copy_context_inputs(destination, paths, root)
        result = {"source_sha": source_sha, "context_kind": "prebuilt", "tracked_input_count": len(paths)}
        (destination / "worker-context.json").write_text(
            json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8",
        )
        return result

    metadata = load_cargo_metadata(workspace=root / "app/rust")
    owners, reverse = workspace_graph(metadata, root=root)
    release = release_closure(owners, reverse, image_owner=image_owner)
    paths = context_files(tracked, owners, release, image_owner=image_owner)
    copy_context_inputs(destination, paths, root)

    for directory, package in sorted(owners.items()):
        if package not in release:
            # Preserve every original manifest for exact Cargo.lock resolution,
            # but do not include independent implementation sources.
            manifest = tomllib.loads((root / directory / "Cargo.toml").read_text(encoding="utf-8"))
            if any(key in manifest for key in ("lib", "bin")) or "build" in manifest.get("package", {}):
                raise ValueError(f"unsupported non-consumer target declaration: {package}")
            placeholder = destination / directory / "src/lib.rs"
            placeholder.parent.mkdir(parents=True, exist_ok=True)
            placeholder.write_text("// Cargo workspace metadata placeholder; never compiled.\n", encoding="utf-8")

    write_dependency_skeleton(destination, metadata=metadata, owners=owners, release=release, root=root)

    result = {
        "source_sha": source_sha,
        "context_kind": "compiler",
        "release_crates": sorted(release),
        "other_workspace_members": sorted(set(owners.values()) - release),
        "tracked_input_count": len(paths),
    }
    if image_owner != "temporal-worker":
        result["evaluation_image_owner"] = image_owner
    (destination / "worker-context.json").write_text(
        json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8",
    )
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-sha", required=True)
    parser.add_argument("--destination", type=Path, required=True)
    parser.add_argument("--image-owner", choices=tuple(IMAGE_CONTEXT_ROOTS), default="temporal-worker")
    parser.add_argument("--runtime-only", action="store_true")
    args = parser.parse_args()
    result = build_context(args.destination, args.source_sha, image_owner=args.image_owner,
                           runtime_only=args.runtime_only)
    print("WORKER_RELEASE_CONTEXT=PASS " + json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
