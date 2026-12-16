#!/usr/bin/env python3
"""Build and install selected, SHA-attested Rust binaries for scoped native E2E.

Both compiler owners derive their bundles from the *same* canonical impact
report. They are independent GitHub jobs; the physical E2E consumers cannot
compile, select a different suite, or silently omit a required executable.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import tomllib

from cargo_feedback import run_cargo
from ci_impact import (
    SUITE_OWNERS, WORKSPACE, scoped_native_e2e_suites_for_report,
    suite_commands_by_ci_job,
)
from rust_ci_artifacts import (
    KINDS, TARGET, assert_source_sha, install as install_ci_artifact,
    package as package_ci_artifact,
)


FORMAT = "alegria-rust-scoped-ci-plan@1"
HARNESS_KIND_BY_PACKAGE = {
    "integration_harness": "harness",
    "integration_pg_v3_e2e": "pg_harness",
    "integration_outbox_e2e": "outbox_harness",
    "integration_graph_e2e": "graph_harness",
    "integration_qdrant_e2e": "qdrant_harness",
    "integration_qdrant_temporal_e2e": "qdrant_temporal_harness",
    "integration_temporal_e2e": "temporal_harness",
    "integration_pg_app_e2e": "pg_app_harness",
}
RUNTIME_KIND_ORDER = (
    "v3", "acquisition_pure", "acquisition_source_issuer", "seo_steps_pure", "truth_pure",
    "semantic_pure", "one_step_request_issuer", "qdrant_effects",
    "dataforseo_effects", "editorial_provider", "knowledge_vector", "graph_owner", "web_owner", "google_owner", "legacy", "legacy_qdrant_parent",
)
# Full PR catalog preflight has its own existing compiler producer.
# It must not be added to the scoped runtime selection or compile plan.
FULL_ONLY_KINDS = frozenset({"catalog_cli", "release_starter", "release_access_approver"})
AUXILIARY_TEST_PACKAGES = {"browser_adapter_test": "infrastructure"}
HARNESS_KIND_ORDER = (*HARNESS_KIND_BY_PACKAGE.values(), *AUXILIARY_TEST_PACKAGES)
RUNTIME_KIND_BY_BINARY = {
    binary: kind for kind in RUNTIME_KIND_ORDER for binary in KINDS[kind]
}
# Scoped native batches retain the existing reviewed featureless V3/PG
# resolution; unlike full CI, this is not a pure-only compiler graph.
# Each SQL issuer now has its own exact runtime kind and is selected only
# when the source-owned suite declares that executable.
PURE_KIND_PACKAGES = {
    "acquisition_pure": ("temporal_acquisition_pure",),
    "acquisition_source_issuer": ("acquisition_source_issuer",),
    "seo_steps_pure": ("temporal_seo_steps_pure",),
    "truth_pure": ("temporal_truth_pure",),
    "semantic_pure": ("temporal_semantic_pure",),
    "one_step_request_issuer": ("one_step_request_issuer",),
}
COMBINABLE_FEATURELESS_PACKAGES = frozenset({
    "temporal_pg_effects",
    *(package for packages in PURE_KIND_PACKAGES.values() for package in packages),
})
# These independent provider binaries are featureless Cargo packages. They
# may share one Cargo resolution, but never join the generic parent or the
# explicitly feature-enabled historical parent build.
EFFECT_KIND_PACKAGES = {
    "qdrant_effects": "temporal_qdrant_effects",
    "dataforseo_effects": "temporal_dataforseo",
    "editorial_provider": "temporal_editorial_provider",
    "knowledge_vector": "temporal_knowledge_vector",
    "graph_owner": "temporal_graph_owner",
    "web_owner": "temporal_web_fetch",
    "google_owner": "gsc_sync",
}
RUNTIME_COMMANDS = {
    "v3": (
        "cargo", "build", "--locked", "--release", "--no-default-features",
        "-p", "temporal_orchestrator", "-p", "temporal_pg_effects",
        "--bin", "temporal_orchestrator", "--bin", "temporal_pg_effects",
    ),
    "qdrant_effects": (
        "cargo", "build", "--locked", "--release", "-p", "temporal_qdrant_effects",
        "--bin", "temporal_qdrant_effects",
    ),
    "dataforseo_effects": (
        "cargo", "build", "--locked", "--release", "-p", "temporal_dataforseo",
        "--bin", "temporal_dataforseo",
    ),
    "editorial_provider": (
        "cargo", "build", "--locked", "--release", "-p", "temporal_editorial_provider",
        "--bin", "temporal_editorial_provider",
    ),
    "knowledge_vector": (
        "cargo", "build", "--locked", "--release", "-p", "temporal_knowledge_vector",
        "--bin", "temporal_knowledge_vector",
    ),
    "graph_owner": (
        "cargo", "build", "--locked", "--release", "-p", "temporal_graph_owner",
        "--bin", "temporal_graph_owner",
    ),
    "web_owner": (
        "cargo", "build", "--locked", "--release", "-p", "temporal_web_fetch",
        "--bin", "temporal_web_fetch",
    ),
    "google_owner": (
        "cargo", "build", "--locked", "--release", "-p", "gsc_sync",
        "--bin", "gsc_sync",
    ),
    "legacy": (
        "cargo", "build", "--locked", "--release", "-p", "temporal_worker", "-p", "outbox_worker",
        "--bin", "temporal_worker", "--bin", "outbox_worker",
    ),
    "legacy_qdrant_parent": (
        "cargo", "build", "--locked", "--release", "-p", "temporal_orchestrator",
        "--bin", "temporal_orchestrator",
        "--features", "legacy-qdrant-v1,legacy-workflows",
    ),
}


def release_bins(*packages: str) -> tuple[str, ...]:
    return ("cargo", "build", "--locked", "--release",
            *(token for package in packages for token in ("-p", package)), "--bins")


# The full runtime producers and trusted dependency-cache preparation use
# these exact same Cargo commands. This is a build recipe, not an impact
# registry or an alternative runtime owner catalog.
FULL_RELEASE_COMMANDS: dict[str, tuple[str, ...]] = {
    "pure": release_bins(*(package
                           for kind in ("acquisition_pure", "seo_steps_pure", "truth_pure", "semantic_pure")
                           for package in PURE_KIND_PACKAGES[kind])),
    "effect": release_bins(
        EFFECT_KIND_PACKAGES["dataforseo_effects"], EFFECT_KIND_PACKAGES["editorial_provider"],
        EFFECT_KIND_PACKAGES["web_owner"], EFFECT_KIND_PACKAGES["knowledge_vector"],
        EFFECT_KIND_PACKAGES["graph_owner"], *PURE_KIND_PACKAGES["acquisition_source_issuer"],
        *PURE_KIND_PACKAGES["one_step_request_issuer"], EFFECT_KIND_PACKAGES["google_owner"],
    ),
    "legacy": (
        "cargo", "build", "--locked", "--release",
        "-p", "temporal_worker", "-p", "outbox_worker", "-p", "temporal_orchestrator", "-p", "cli_tools",
        "--bin", "temporal_worker", "--bin", "outbox_worker", "--bin", "temporal_orchestrator",
        "--bin", "cli_tools", "--bin", "temporal_starter",
        "--features", "temporal_orchestrator/legacy-qdrant-v1,temporal_orchestrator/legacy-workflows",
    ),
    "v3": RUNTIME_COMMANDS["v3"],
    "native-policy": (
        "cargo", "build", "--locked", "--release", "--no-default-features",
        "-p", "temporal_orchestrator", "--bin", "temporal_orchestrator",
        "--features", "native-policy",
    ),
    "qdrant-effects": RUNTIME_COMMANDS["qdrant_effects"],
}


def planned_artifacts_for_report(report: dict) -> dict[str, list[str]]:
    """Fail closed if an exact selected suite has no immutable binary mapping."""
    suites = scoped_native_e2e_suites_for_report(report)
    if suites == ["not_applicable"] or not suites:
        raise ValueError("unselected scoped E2E cannot publish arbitrary compiler bundles")
    assignments = suite_commands_by_ci_job(report)["architecture-and-rust"]
    if suites != [name for name, _ in assignments]:
        raise ValueError("scoped artifact plan diverged from the source-owned suite selection")
    runtime_kinds = set(RUNTIME_KIND_ORDER)
    harness_kinds = set(HARNESS_KIND_ORDER)
    if (runtime_kinds & harness_kinds
            or FULL_ONLY_KINDS & (runtime_kinds | harness_kinds)
            or runtime_kinds | harness_kinds | FULL_ONLY_KINDS != set(KINDS)):
        raise ValueError("new Rust runtime artifact kind requires an explicit build recipe")
    if len(RUNTIME_KIND_BY_BINARY) != sum(len(KINDS[kind]) for kind in RUNTIME_KIND_ORDER):
        raise ValueError("runtime executable belongs to more than one artifact kind")

    harnesses: set[str] = set()
    runtimes: set[str] = set()
    for name, command in assignments:
        canonical = SUITE_OWNERS[name]
        if (len(command) != 11 or tuple(command) != canonical["command"]
                or tuple(command[:3]) != ("cargo", "test", "-p")
                or tuple(command[4:7]) != ("--features", "e2e", "--lib")
                or tuple(command[8:]) != ("--locked", "--", "--nocapture")
                or not isinstance(command[7], str) or not command[7]
                or command[7].startswith("-")):
            raise ValueError(f"suite {name} has an unrecognized canonical E2E command")
        kind = HARNESS_KIND_BY_PACKAGE.get(command[3])
        if kind is None:
            raise ValueError(f"no verified E2E harness for suite {name}")
        harnesses.add(kind)
        if name == "pg_effect_v3":
            # The site-plan scenario requires the actual physical browser test.
            harnesses.add("browser_adapter_test")
        binaries = canonical.get("runtime_binaries", {})
        aliases = canonical.get("stage_binaries", {})
        if (not isinstance(binaries, dict) or not isinstance(aliases, dict)
                or any(alias not in binaries.values()
                       or alias != "temporal_orchestrator_legacy_qdrant_v1"
                       or original != "temporal_orchestrator"
                       for alias, original in aliases.items())):
            raise ValueError(f"suite {name} has invalid feature-distinct runtime aliases")
        for binary in binaries.values():
            runtime_kind = RUNTIME_KIND_BY_BINARY.get(binary)
            if runtime_kind is None:
                raise ValueError(f"suite {name} has no exact-source Rust runtime for {binary}")
            runtimes.add(runtime_kind)

    return {
        "suites": suites,
        "runtime": [kind for kind in RUNTIME_KIND_ORDER if kind in runtimes],
        "harness": [kind for kind in HARNESS_KIND_ORDER if kind in harnesses],
    }


def role_manifest(role: str, report: dict) -> dict:
    if role not in ("runtime", "harness"):
        raise ValueError("unknown selected compiler role")
    plan = planned_artifacts_for_report(report)
    return {
        "format": FORMAT,
        "source_sha": report["source_sha"],
        "role": role,
        "suites": plan["suites"],
        "kinds": plan[role],
    }


def pure_packages_for_kinds(kinds: list[str]) -> list[str]:
    packages: list[str] = []
    for kind in kinds:
        for package in PURE_KIND_PACKAGES.get(kind, ()):
            if package not in packages:
                packages.append(package)
    return packages


def assert_safe_combined_features(selected_pure_packages: list[str]) -> None:
    """A single Cargo graph may not silently enable historical parent modes.

    `--no-default-features` is intentionally shared by every selected -p in a
    combined command. The independent pure owners and PG effects must have no
    package features at all; the generic Temporal parent must default to no
    legacy features. New features require an explicit review of the graph.
    """
    if not selected_pure_packages or len(selected_pure_packages) != len(set(selected_pure_packages)):
        raise ValueError("combined Cargo feature proof requires distinct selected pure packages")
    if not set(selected_pure_packages) <= COMBINABLE_FEATURELESS_PACKAGES - {"temporal_pg_effects"}:
        raise ValueError("unreviewed package cannot join provider-free Cargo feature graph")
    temporal_manifest = tomllib.loads(
        (WORKSPACE / "services/temporal_orchestrator/Cargo.toml").read_text(encoding="utf-8")
    )
    features = temporal_manifest.get("features")
    if (temporal_manifest.get("package", {}).get("name") != "temporal_orchestrator"
            or not isinstance(features, dict) or features.get("default") != []
            or "legacy-qdrant-v1" not in features or "legacy-workflows" not in features):
        raise ValueError("generic Temporal may no longer be combined with pure owners")
    for package in ["temporal_pg_effects", *selected_pure_packages]:
        manifest = tomllib.loads(
            (WORKSPACE / "services" / package / "Cargo.toml").read_text(encoding="utf-8")
        )
        if (manifest.get("package", {}).get("name") != package
                or manifest.get("features") not in (None, {})):
            raise ValueError(f"Rust package {package} gained unreviewed Cargo features")


def provider_free_combined_command(pure_packages: list[str]) -> list[str]:
    """Build generic parent and selected pure bins once without feature union."""
    assert_safe_combined_features(pure_packages)
    command = ["cargo", "build", "--locked", "--release", "--no-default-features"]
    for package in ["temporal_orchestrator", "temporal_pg_effects", *pure_packages]:
        command.extend(("-p", package))
    command.append("--bins")
    return command


def combined_effect_command(kinds: list[str]) -> list[str]:
    """Compile selected external owner binaries once, not once per SDK."""
    if (len(kinds) < 2 or len(set(kinds)) != len(kinds)
            or not set(kinds) <= EFFECT_KIND_PACKAGES.keys()):
        raise ValueError("combined provider build requires distinct reviewed effect kinds")
    packages = [EFFECT_KIND_PACKAGES[kind] for kind in kinds]
    command = ["cargo", "build", "--locked", "--release"]
    for package in packages:
        manifest = tomllib.loads(
            (WORKSPACE / "services" / package / "Cargo.toml").read_text(encoding="utf-8")
        )
        if (manifest.get("package", {}).get("name") != package
                or manifest.get("features") not in (None, {})):
            raise ValueError(f"provider package {package} gained unreviewed Cargo features")
        command.extend(("-p", package))
    for package in packages:
        command.extend(("--bin", package))
    return command


def combined_historical_command() -> list[str]:
    """Same feature-isolated historical build as the existing full CI job."""
    return [
        "cargo", "build", "--locked", "--release",
        "-p", "temporal_worker", "-p", "outbox_worker", "-p", "temporal_orchestrator",
        "--bin", "temporal_worker", "--bin", "outbox_worker", "--bin", "temporal_orchestrator",
        "--features", "temporal_orchestrator/legacy-qdrant-v1,temporal_orchestrator/legacy-workflows",
    ]


def scoped_harness_compile_command(package: str) -> list[str]:
    if package in AUXILIARY_TEST_PACKAGES.values():
        return ["cargo", "test", "--locked", "-p", package, "--lib", "--no-run"]
    if package not in HARNESS_KIND_BY_PACKAGE:
        raise ValueError("unrecognized native E2E harness package")
    return ["cargo", "test", "-p", package, "--features", "e2e", "--lib", "--locked", "--no-run"]


def build_native_policy_client(target: Path = TARGET.with_name("release")) -> None:
    """Compile the required client without contaminating the default parent.

    Both feature modes have the same Cargo executable name. Preserve the
    already compiled featureless worker while the explicit client build runs.
    Only a successful compilation can populate the policy alias.
    """
    default = target / "temporal_orchestrator"
    policy = target / "temporal_orchestrator_native_policy"
    if not default.is_file() or default.is_symlink() or not os.access(default, os.X_OK):
        raise ValueError("missing default Temporal executable before policy build")
    if policy.is_symlink() or (policy.exists() and not policy.is_file()):
        raise ValueError("invalid native policy executable destination")
    policy.unlink(missing_ok=True)
    with tempfile.TemporaryDirectory(dir=target) as directory:
        saved = Path(directory) / default.name
        shutil.copy2(default, saved)
        try:
            run_cargo(list(FULL_RELEASE_COMMANDS["native-policy"]), cwd=WORKSPACE)
            if not default.is_file() or default.is_symlink() or not os.access(default, os.X_OK):
                raise ValueError("missing compiled native policy executable")
            shutil.copy2(default, policy)
        finally:
            saved.replace(default)


def produce(role: str, report: dict, output: Path) -> dict:
    """Compile only required artifacts; never mix legacy features with V3."""
    manifest = role_manifest(role, report)
    source_sha = manifest["source_sha"]
    assert_source_sha(source_sha)
    if output.exists() or output.is_symlink():
        raise ValueError("refuse to overwrite a pre-existing scoped compiler artifact")
    output.mkdir(parents=True, exist_ok=False)
    kinds = manifest["kinds"]
    if role == "runtime":
        pure_packages = pure_packages_for_kinds(kinds)
        combined = "v3" in kinds and bool(pure_packages)
        # Default provider-free and legacy feature modes share Cargo's binary
        # filename. Pack V3 *before* compiling historical mode in this job.
        if combined:
            command = provider_free_combined_command(pure_packages)
            print("CI_SCOPED_RUNTIME_BUILD kinds=v3+pure COMMAND=" + " ".join(command), flush=True)
            run_cargo(command, cwd=WORKSPACE)
            # Pack the provider-free Temporal executable first, before a later
            # explicitly featured legacy-Qdrant parent could overwrite it.
            build_native_policy_client()
            package_ci_artifact("v3", source_sha, output / "v3", build_profile="release")
            for kind in kinds:
                if kind in PURE_KIND_PACKAGES:
                    package_ci_artifact(kind, source_sha, output / kind, build_profile="release")
        effects = [kind for kind in kinds if kind in EFFECT_KIND_PACKAGES]
        combined_effects = len(effects) > 1
        combined_historical = {"legacy", "legacy_qdrant_parent"} <= set(kinds)
        for kind in RUNTIME_KIND_ORDER:
            if (kind in kinds and kind in RUNTIME_COMMANDS
                    and kind != "legacy_qdrant_parent" and not (combined and kind == "v3")
                    and not (combined_effects and kind in effects)
                    and not (combined_historical and kind == "legacy")):
                command = list(RUNTIME_COMMANDS[kind])
                print("CI_SCOPED_RUNTIME_BUILD kind=" + kind + " COMMAND=" + " ".join(command), flush=True)
                run_cargo(command, cwd=WORKSPACE)
                if kind == "v3":
                    build_native_policy_client()
                package_ci_artifact(kind, source_sha, output / kind, build_profile="release")
        if combined_effects:
            command = combined_effect_command(effects)
            print("CI_SCOPED_RUNTIME_BUILD kinds=" + "+".join(effects) + " COMMAND="
                  + " ".join(command), flush=True)
            run_cargo(command, cwd=WORKSPACE)
            for kind in effects:
                package_ci_artifact(kind, source_sha, output / kind, build_profile="release")
        if pure_packages and not combined:
            command = ["cargo", "build", "--locked", "--release"]
            for package in pure_packages:
                command.extend(("-p", package))
            command.append("--bins")
            print("CI_SCOPED_RUNTIME_BUILD kinds=pure COMMAND=" + " ".join(command), flush=True)
            run_cargo(command, cwd=WORKSPACE)
            for kind in kinds:
                if kind in PURE_KIND_PACKAGES:
                    package_ci_artifact(kind, source_sha, output / kind, build_profile="release")
        if "legacy_qdrant_parent" in kinds:
            command = (combined_historical_command() if combined_historical
                       else list(RUNTIME_COMMANDS["legacy_qdrant_parent"]))
            label = "legacy+legacy_qdrant_parent" if combined_historical else "legacy_qdrant_parent"
            print("CI_SCOPED_RUNTIME_BUILD kinds=" + label + " COMMAND="
                  + " ".join(command), flush=True)
            run_cargo(command, cwd=WORKSPACE)
            if combined_historical:
                package_ci_artifact("legacy", source_sha, output / "legacy", build_profile="release")
            package_ci_artifact("legacy_qdrant_parent", source_sha,
                                output / "legacy_qdrant_parent", build_profile="release")
    else:
        # Different package kinds compile once each, independent of worker
        # feature builds; shared Cargo target caches unmodified dependencies.
        from run_scoped_cargo_feedback import precompiled_verify_executable

        for kind in kinds:
            package = AUXILIARY_TEST_PACKAGES.get(kind)
            if package is None:
                package = next(package for package, value in HARNESS_KIND_BY_PACKAGE.items()
                               if value == kind)
            command = scoped_harness_compile_command(package)
            print("CI_SCOPED_HARNESS_BUILD kind=" + kind + " COMMAND=" + " ".join(command), flush=True)
            measurement = run_cargo(command, cwd=WORKSPACE)
            binary = precompiled_verify_executable(measurement, package=package)
            package_ci_artifact(kind, source_sha, output / kind, harness=binary)
    (output / "plan.json").write_text(json.dumps(manifest, sort_keys=True) + "\n", encoding="utf-8")
    print(f"CI_SCOPED_ARTIFACT_PRODUCE=PASS role={role} kinds={len(kinds)}"
          f" suites={len(manifest['suites'])} source_sha={source_sha}", flush=True)
    return manifest


def verify_role_bundle(role: str, report: dict, directory: Path) -> dict:
    """Plan itself is not trusted; compare every field to checked-out source."""
    expected = role_manifest(role, report)
    if not directory.is_dir() or directory.is_symlink():
        raise ValueError(f"missing real scoped {role} compiler directory")
    plan_file = directory / "plan.json"
    if not plan_file.is_file() or plan_file.is_symlink():
        raise ValueError(f"missing scoped {role} artifact plan")
    actual = json.loads(plan_file.read_text(encoding="utf-8"))
    if actual != expected:
        raise ValueError(f"scoped {role} artifact plan differs from source-owned required kinds")
    if set(path.name for path in directory.iterdir()) != {"plan.json", *expected["kinds"]}:
        raise ValueError(f"scoped {role} artifact includes missing or unselected kinds")
    for kind in expected["kinds"]:
        if (directory / kind).is_symlink() or not (directory / kind).is_dir():
            raise ValueError(f"invalid scoped {role} artifact directory for {kind}")
    return expected


def install_selected(report: dict, runtime_dir: Path, harness_dir: Path) -> dict:
    source_sha = report["source_sha"]
    assert_source_sha(source_sha)
    runtimes = verify_role_bundle("runtime", report, runtime_dir)
    harnesses = verify_role_bundle("harness", report, harness_dir)
    for kind in runtimes["kinds"]:
        install_ci_artifact(kind, source_sha, runtime_dir / kind, expected_profile="release")
    for kind in harnesses["kinds"]:
        install_ci_artifact(kind, source_sha, harness_dir / kind, expected_profile="dev")
    print(f"CI_SCOPED_ARTIFACT_INSTALL=PASS runtime={len(runtimes['kinds'])} "
          f"harness={len(harnesses['kinds'])} suites={len(runtimes['suites'])}", flush=True)
    return {"runtime": runtimes["kinds"], "harness": harnesses["kinds"]}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--full-release-build", choices=tuple(FULL_RELEASE_COMMANDS))
    parser.add_argument("--role", choices=("runtime", "harness"))
    parser.add_argument("--output", type=Path)
    parser.add_argument("--install", action="store_true")
    parser.add_argument("--runtime-dir", type=Path)
    parser.add_argument("--harness-dir", type=Path)
    args = parser.parse_args(argv)
    if args.full_release_build is not None:
        if any((args.report, args.role, args.output, args.install, args.runtime_dir, args.harness_dir)):
            raise ValueError("full release compiler requires only its canonical build owner")
        assert_source_sha(os.environ["GITHUB_SHA"])
        if args.full_release_build == "native-policy":
            build_native_policy_client()
        else:
            run_cargo(list(FULL_RELEASE_COMMANDS[args.full_release_build]), cwd=WORKSPACE)
        return 0
    if args.report is None:
        parser.error("scoped mode requires --report")
    report = json.loads(args.report.read_text(encoding="utf-8"))
    if args.install:
        if args.role is not None or args.output is not None or not args.runtime_dir or not args.harness_dir:
            raise ValueError("install mode requires only both exact-source artifact directories")
        install_selected(report, args.runtime_dir, args.harness_dir)
    else:
        if args.role is None or args.output is None or args.runtime_dir or args.harness_dir:
            raise ValueError("compiler mode requires one role and a fresh output directory")
        produce(args.role, report, args.output)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (ValueError, OSError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f"CI_SCOPED_ARTIFACT=FAIL {error}", file=sys.stderr)
        raise SystemExit(1) from error
