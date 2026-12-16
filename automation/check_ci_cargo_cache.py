#!/usr/bin/env python3
"""Offline smoke for caching only when CI actually runs Cargo."""
from __future__ import annotations

import io
import json
import re
import tempfile
import tomllib
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

from report_ci_cargo_cache import directory_bytes, record
import report_sccache_failures as sccache_reporter

ROOT = Path(__file__).resolve().parents[1]
SOURCE = "a" * 40
OWNERS = (
    "architecture-and-rust", "rust-e2e-pure-owners", "rust-e2e-effect-owners", "rust-workspace-services", "rust-scoped-cargo-tests",
    "rust-scoped-runtime-compiler", "rust-scoped-harness-compiler", "verify",
    "rust-e2e-graph-harness", "rust-e2e-qdrant-harness", "rust-e2e-qdrant-temporal-harness",
    "rust-e2e-pg-app-harness", "rust-e2e-temporal-harness",
    "rust-e2e-pg-harness", "rust-e2e-outbox-harness",
    "rust-e2e-truth-harness",
    "rust-e2e-legacy-binaries", "rust-e2e-v3-binaries", "rust-e2e-qdrant-effects-binaries",
)
# V6.1's single PR compiler writer demonstrably regressed the mandatory
# Temporal cold build by 100 seconds despite zero cache write errors. Restore
# the prior invariant: every PR runner reads trusted-main objects only.
READERS = OWNERS[1:]
SOURCE_BOUND_COMPILERS = frozenset({
    "rust-scoped-runtime-compiler", "rust-scoped-harness-compiler",
    "rust-e2e-graph-harness", "rust-e2e-qdrant-harness", "rust-e2e-qdrant-temporal-harness",
    "rust-e2e-pg-app-harness", "rust-e2e-temporal-harness",
    "rust-e2e-pg-harness", "rust-e2e-outbox-harness",
    "rust-e2e-truth-harness",
})
SCOPED_OWNERS = ("rust-scoped-cargo-tests", "rust-scoped-runtime-compiler",
                 "rust-scoped-harness-compiler")
SCOPED_PHYSICAL_E2E = "rust-scoped-native-e2e"


def validate_cache_policy(workflow: str, workspace_manifest: str | None = None) -> None:
    # Split job blocks by YAML's two-space job indentation, not by nested steps.
    blocks: dict[str, str] = {}
    for owner in OWNERS:
        marker = f"  {owner}:\n"
        if workflow.count(marker) != 1:
            raise ValueError(f"missing or duplicate {owner}")
        lines = workflow.split(marker, 1)[1].splitlines()
        body: list[str] = []
        for line in lines:
            if line.startswith("  ") and not line.startswith("    ") and line.rstrip().endswith(":"):
                break
            body.append(line)
        blocks[owner] = "\n".join(body)
    physical_marker = f"  {SCOPED_PHYSICAL_E2E}:\n"
    if workflow.count(physical_marker) != 1:
        raise ValueError("missing unique physical scoped E2E runner")
    physical_lines = workflow.split(physical_marker, 1)[1].splitlines()
    physical_body: list[str] = []
    for line in physical_lines:
        if line.startswith("  ") and not line.startswith("    ") and line.rstrip().endswith(":"):
            break
        physical_body.append(line)
    physical = "\n".join(physical_body)
    # The physical consumer may restore only exact Playwright downloads.
    # The accepted-main job is the sole browser download cache writer.
    cache_steps = [step for step in re.split(r"\n      - ", physical)
                   if "uses: actions/cache" in step]
    cache_paths = (
        "          path: |\n"
        "            ${{ runner.temp }}/qa-chromium\n"
        "            ${{ runner.temp }}/qa-playwright-npm/_cacache\n"
    )
    cache_key = "          key: qa-playwright-v2-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('infra/cloudflare/seo-static/package.json', 'automation/provision_ci_browser.sh') }}"
    expected_cache_steps = [
        "name: Restore exact Playwright downloads\n"
        "        if: matrix.suite == 'pg_effect_cms_planning' || matrix.suite == 'pg_effect_site_plan' || matrix.suite == 'pg_effect_site_workspace'\n"
        "        id: qa_browser_cache\n"
        "        uses: actions/cache/restore@v4\n"
        "        with:\n" + cache_paths + cache_key,
    ]
    if [step.strip() for step in cache_steps] != expected_cache_steps:
        raise ValueError("scoped physical E2E browser cache must contain only exact Playwright downloads")
    for step in cache_steps:
        physical = physical.replace(step, "", 1)
    # The physical job intentionally has NO Rust compiler, Cargo registry,
    # or sccache environment. Only the two exact-source producers may compile.
    if any(marker in physical for marker in (
        "RUSTC_WRAPPER", "SCCACHE_GHA_ENABLED", "CARGO_PROFILE_",
        "actions/cache", "rust-toolchain", "cargo build", "cargo test",
        "--scoped-suite ",
    )) or any(marker not in physical for marker in (
        "needs: [impact, rust-scoped-runtime-compiler, rust-scoped-harness-compiler]",
        "needs.rust-scoped-runtime-compiler.result == 'success'",
        "needs.rust-scoped-harness-compiler.result == 'success'",
        "--scoped-precompiled-suite",
        "--runtime-dir", "--harness-dir", "--install",
        'test "${CI_PLAN_SHA}" = "${GITHUB_SHA}"',
        "name: ci-owner-impact",
    )):
        raise ValueError("scoped physical E2E must execute only verified precompiled binaries")
    saver, verify = blocks["architecture-and-rust"], blocks["verify"]
    # Cargo.toml is the sole profile authority, including the trusted main
    # writer. No job can silently set a different compiler-object profile.
    manifest = workspace_manifest if workspace_manifest is not None else (
        ROOT / "app/rust/Cargo.toml"
    ).read_text(encoding="utf-8")
    profiles = tomllib.loads(manifest).get("profile", {})
    if any(profiles.get(name) != {"debug": 0, "incremental": False}
           for name in ("dev", "test")):
        raise ValueError("workspace must define the same symbol-free Rust test/dev settings")
    if profiles.get("release") != {
        "opt-level": 0, "codegen-units": 256, "debug": 0,
        "strip": "symbols", "incremental": False,
    }:
        raise ValueError("workspace must define the canonical native release profile")
    if re.search(r"(?m)^\s+(?:CARGO_PROFILE_[A-Z_]+|CARGO_INCREMENTAL):", workflow):
        raise ValueError("compiler profiles must be owned by workspace Cargo.toml")
    if ("SCCACHE_GHA_ENABLED: \"on\"" not in saver
            or "uses: actions/github-script@v8" not in saver
            or "core.exportVariable('ACTIONS_RESULTS_URL', url)" not in saver
            or "core.exportVariable('ACTIONS_RUNTIME_TOKEN', token)" not in saver):
        raise ValueError("sccache must receive authenticated GitHub cache service environment")
    if saver.count("uses: actions/cache@v4") != 1:
        raise ValueError("architecture must be the sole registry cache writer")
    for owner, block in blocks.items():
        if owner == "architecture-and-rust":
            continue
        if "uses: actions/cache@v4" in block or "uses: actions/cache/save" in block:
            raise ValueError(f"{owner} must not initialize a second Cargo registry writer")
        if block.count("uses: actions/cache/restore@v4") != 1:
            raise ValueError(f"{owner} must restore Cargo sources without writing cache")
        if "SCCACHE_GHA_RW_MODE: READ_ONLY" not in block:
            raise ValueError(f"{owner} must use READ_ONLY compiler object cache")
        if owner == "rust-e2e-temporal-harness" and (
            "CARGO_BUILD_JOBS:" in block
            or "SCCACHE_ERROR_LOG:" in block
            or "SCCACHE_LOG:" in block
            or "Report native exact-source PR Temporal cache hits" in block
        ):
            raise ValueError("Temporal PR compiler must not repeat V6.1 cache write-pressure experiment")
        if ("SCCACHE_GHA_ENABLED: \"on\"" not in block
                or "uses: actions/github-script@v8" not in block
                or "core.exportVariable('ACTIONS_RESULTS_URL'," not in block
                or "core.exportVariable('ACTIONS_RUNTIME_TOKEN'," not in block):
            raise ValueError(f"{owner} must authenticate the read-only sccache backend")
        if owner in SOURCE_BOUND_COMPILERS and (
            "ref: ${{ github.sha }}" not in block
            or "--report automation/reports/ci_impact.json" not in block
            or "uses: actions/upload-artifact@v7" not in block
            or "name: ci-owner-impact" not in block
            or f"contains(fromJSON(needs.impact.outputs.selected_ci_jobs), '{owner}')" not in block
        ):
            raise ValueError(f"{owner} must compile and publish only exact-source evidence")
        if owner in SCOPED_OWNERS:
            scope_condition = (
                "needs.impact.outputs.cargo_scope == 'scoped'"
                if owner == "rust-scoped-cargo-tests"
                else "needs.impact.outputs.cargo_scope != 'full'"
            )
            exact_sha_check = (
                'test "${CI_PLAN_SHA}" = "${GITHUB_SHA}"'
                if owner == "rust-scoped-cargo-tests" else
                'test "$CI_PLAN_SHA" = "$GITHUB_SHA"'
            )
            expected = (
                "needs: impact",
                scope_condition,
                f"contains(fromJSON(needs.impact.outputs.selected_ci_jobs), '{owner}')",
                "CI_PLAN_SHA: ${{ needs.impact.outputs.source_sha }}",
                exact_sha_check,
                "name: ci-owner-impact",
                "--report automation/reports/ci_impact.json",
            )
            if (any(value not in block for value in expected)
                    or "continue-on-error: true" in block
                    or (owner == "rust-scoped-cargo-tests" and
                        ("ref: ${{ github.sha }}" not in block or "--scoped-test-only" not in block))
                    or (owner in {"rust-scoped-runtime-compiler", "rust-scoped-harness-compiler"}
                        and ("ref: ${{ github.sha }}" not in block
                             or f"--role {'runtime' if owner.endswith('runtime-compiler') else 'harness'}" not in block))):
                raise ValueError(f"{owner} must use the exact selected scoped source and fail closed")
    if ("--compile-harness-only" not in blocks["rust-e2e-truth-harness"]
            or any("--compile-harness-only" in block for name, block in blocks.items()
                   if name != "rust-e2e-truth-harness")
            or "rust-e2e-truth-harness" not in blocks["rust-e2e-truth-harness"]):
        raise ValueError("optional Truth certification is the only allowed broad test compiler")
    if "SCCACHE_GHA_RW_MODE: READ_ONLY" not in verify:
        raise ValueError("verify Cargo compilation must use read-only compiler cache")
    for step_name in (
        "Pin Rust for full workspace tests",
        "Reuse trusted main Rust compiler objects for full workspace tests",
        "Authorize full-scope Rust cache reads",
        "Restore shared Cargo dependency sources without a second writer",
        "Workspace crate tests and both mandatory policy phases",
    ):
        step = verify.split(f"      - name: {step_name}\n", 1)[1].split("\n      - name:", 1)[0]
        if "        if: needs.impact.outputs.cargo_scope == 'full'" not in step:
            raise ValueError(f"verify Cargo step {step_name} must be full-only")
    services = blocks["rust-workspace-services"]
    if ("needs.impact.outputs.cargo_scope == 'full'" not in services
            or "python3 automation/run_workspace_tests.py --group services" not in services):
        raise ValueError("workspace service tests must be full-only")
    for block in blocks.values():
        # Reject target *cache payloads*, not valid references to a job-local
        # build directory in an unrelated environment variable or test step.
        for step in re.split(r"(?m)^      - ", block):
            if "uses: actions/cache" not in step:
                continue
            paths = re.findall(
                r"(?m)^          path: ([^\n]*)(?:\n((?:            [^\n]*\n)*))?", step
            )
            if any("app/rust/target" in "".join(parts) for parts in paths):
                raise ValueError("unbounded target transfer in registry-only A/B")
        if "~/.cargo/registry" not in block or "~/.cargo/git" not in block:
            raise ValueError("Cargo source dependency cache missing")
        if "key: cargo-registry-${{ runner.os }}-${{ hashFiles('app/rust/Cargo.lock') }}" not in block:
            raise ValueError("owners must use the same Cargo.lock source cache")
        if "CI_CARGO_CACHE_METRIC" in block:
            raise ValueError("metric marker belongs to reporting code, not workflow")
    product = workflow.split("  product-truth:\n", 1)[1].split("  rust-security:\n", 1)[0]
    if "uses: actions/cache" in product or "RUSTC_WRAPPER" in product or "cargo tree" in product:
        raise ValueError("Product's Python-only fast path must not set up or inspect Cargo")


class CargoCachePolicy(unittest.TestCase):
    def test_writer_requires_actual_write_and_readback(self) -> None:
        def stats(writes, errors, hits):
            return {"stats": {"cache_writes": writes, "cache_write_errors": errors,
                              "cache_hits": {"counts": {"Rust": hits}}}}
        before, written, read = stats(0, 0, 0), stats(1, 0, 0), stats(1, 0, 1)
        sccache_reporter.require_writer_probe(before, written, read)
        for bad in (before, stats(1, 1, 0)):
            with self.assertRaisesRegex(ValueError, "cache write"):
                sccache_reporter.require_writer_probe(before, bad, read)
        with self.assertRaisesRegex(ValueError, "cache readback"):
            sccache_reporter.require_writer_probe(before, written, written)

    def test_writer_report_rejects_empty_or_degraded_daemon(self) -> None:
        report = {"cache_mode": "READ_WRITE", "health": "OK", "log_available": True,
                  "cache_writes": 1, "rust_cache_hits": 1}
        sccache_reporter.require_writer_report(report)
        for key, value in (("health", "DEGRADED"), ("cache_writes", 0),
                           ("rust_cache_hits", 0), ("log_available", False),
                           ("cache_mode", "READ_ONLY")):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "not proven"):
                sccache_reporter.require_writer_report(dict(report, **{key: value}))

    def test_actual_ci_has_one_registry_writer_and_no_target_archive(self) -> None:
        validate_cache_policy((ROOT / ".github/workflows/ci.yml").read_text())

    def test_a_second_saver_in_any_parallel_rust_reader_is_rejected(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        for owner in OWNERS[1:]:
            with self.subTest(owner=owner):
                start = original.index(f"  {owner}:\n")
                changed = original[:start] + original[start:].replace(
                    "uses: actions/cache/restore@v4", "uses: actions/cache@v4", 1,
                )
                with self.assertRaisesRegex(ValueError, "second Cargo registry writer"):
                    validate_cache_policy(changed)

    def test_no_pr_compiler_can_repeat_the_measured_write_pressure_regression(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertEqual(len(READERS), len(OWNERS) - 1)
        self.assertEqual(original.count("SCCACHE_GHA_RW_MODE: READ_WRITE"), 1)
        reader_start = original.index("  rust-e2e-graph-harness:\n")
        changed = original[:reader_start] + original[reader_start:].replace(
            "SCCACHE_GHA_RW_MODE: READ_ONLY", "SCCACHE_GHA_RW_MODE: READ_WRITE", 1,
        )
        with self.assertRaisesRegex(ValueError, "READ_ONLY compiler object cache"):
            validate_cache_policy(changed)
        temporal_start = original.index("  rust-e2e-temporal-harness:\n")
        changed = original[:temporal_start] + original[temporal_start:].replace(
            "SCCACHE_GHA_RW_MODE: READ_ONLY", "SCCACHE_GHA_RW_MODE: READ_WRITE", 1,
        )
        with self.assertRaisesRegex(ValueError, "READ_ONLY compiler object cache"):
            validate_cache_policy(changed)
        changed = original[:temporal_start] + original[temporal_start:].replace(
            '      SCCACHE_GHA_RW_MODE: READ_ONLY',
            '      CARGO_BUILD_JOBS: "3"\n      SCCACHE_GHA_RW_MODE: READ_ONLY', 1,
        )
        with self.assertRaisesRegex(ValueError, "write-pressure experiment"):
            validate_cache_policy(changed)

    def test_verify_cargo_setup_cannot_run_for_scoped_or_non_rust_changes(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        changed = original.replace(
            "      - name: Workspace crate tests and both mandatory policy phases\n"
            "        if: needs.impact.outputs.cargo_scope == 'full'",
            "      - name: Workspace crate tests and both mandatory policy phases\n"
            "        if: needs.impact.outputs.cargo_scope != 'none'",
            1,
        )
        with self.assertRaisesRegex(ValueError, "must be full-only"):
            validate_cache_policy(changed)

    def test_physical_browser_cache_rejects_compiler_paths_and_fallback_keys(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        for old, new in (
            ("${{ runner.temp }}/qa-chromium", "~/.cargo/registry"),
            ("${{ runner.temp }}/qa-playwright-npm/_cacache", "app/rust/target"),
            ("qa-playwright-v2-${{ runner.os }}", "cargo-registry-${{ runner.os }}"),
        ):
            with self.subTest(path=new):
                changed = original.replace(old, new, 1)
                self.assertNotEqual(original, changed)
                with self.assertRaisesRegex(ValueError, "exact Playwright downloads"):
                    validate_cache_policy(changed)
        start = original.index(f"  {SCOPED_PHYSICAL_E2E}:\n")
        for old, new in (
            ("uses: actions/cache/restore@v4", "uses: actions/cache/save@v4"),
            ("          key: qa-playwright-v2-", "          restore-keys: qa-playwright-v2-"),
        ):
            changed = original[:start] + original[start:].replace(old, new, 1)
            self.assertNotEqual(original, changed)
            with self.assertRaisesRegex(ValueError, "exact Playwright downloads"):
                validate_cache_policy(changed)

    def test_unbounded_target_regression_is_rejected(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        # Mutate the Cargo cache step, not an earlier unrelated artifact path.
        cache_start = original.index("uses: actions/cache@v4")
        prefix, cache = original[:cache_start], original[cache_start:]
        changed = prefix + cache.replace(
            "            ~/.cargo/git\n", "            ~/.cargo/git\n            app/rust/target\n", 1,
        )
        self.assertNotEqual(original, changed, "negative fixture must actually mutate the cache")
        with self.assertRaisesRegex(ValueError, "unbounded target"):
            validate_cache_policy(changed)
        single_path = prefix + cache.replace(
            "          path: |\n", "          path: app/rust/target\n", 1,
        )
        self.assertNotEqual(original, single_path, "negative fixture must actually mutate the cache")
        with self.assertRaisesRegex(ValueError, "unbounded target"):
            validate_cache_policy(single_path)

    def test_noncompiling_product_has_no_registry_restore(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        product = original.split("  product-truth:\n", 1)[1].split("  rust-security:\n", 1)[0]
        self.assertNotIn("cargo-registry-", product)
        validate_cache_policy(original)

    def test_ci_compiler_profiles_have_one_workspace_authority(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        manifest = (ROOT / "app/rust/Cargo.toml").read_text()
        validate_cache_policy(original, manifest)
        for owner in (*OWNERS, "rust-cache-prime"):
            position = original.index("    env:\n", original.index(f"  {owner}:\n"))
            for override in ('CARGO_PROFILE_DEV_DEBUG: "2"', 'CARGO_PROFILE_RELEASE_OPT_LEVEL: "3"',
                             'CARGO_INCREMENTAL: "1"'):
                with self.subTest(owner=owner, override=override):
                    changed = original[:position] + original[position:].replace(
                        "    env:\n", "    env:\n      " + override + "\n", 1,
                    )
                    with self.assertRaisesRegex(ValueError, "owned by workspace"):
                        validate_cache_policy(changed, manifest)
        with self.assertRaisesRegex(ValueError, "canonical native release"):
            validate_cache_policy(original, manifest.replace("opt-level = 0", "opt-level = 3"))
        with self.assertRaisesRegex(ValueError, "symbol-free Rust"):
            validate_cache_policy(original, manifest.replace("[profile.dev]\ndebug = 0", "[profile.dev]\ndebug = 2"))

    def test_missing_authenticated_sccache_backend_is_rejected(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        changed = original.replace("core.exportVariable('ACTIONS_RUNTIME_TOKEN', token);", "// missing token export")
        with self.assertRaisesRegex(ValueError, "authenticated"):
            validate_cache_policy(changed)

    def test_every_cargo_reader_must_authenticate_independent_sccache(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        for owner in READERS:
            with self.subTest(owner=owner):
                start = original.index(f"  {owner}:\n")
                changed_section, count = re.subn(
                    r"core\.exportVariable\('ACTIONS_RUNTIME_TOKEN', [^\n]*\);",
                    "// removed signed cache token", original[start:], count=1,
                )
                self.assertEqual(count, 1)
                with self.assertRaisesRegex(ValueError, "authenticate|authenticated"):
                    validate_cache_policy(original[:start] + changed_section)

    def test_independent_compilers_must_checkout_selected_exact_source(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        for owner in SOURCE_BOUND_COMPILERS:
            with self.subTest(owner=owner):
                start = original.index(f"  {owner}:\n")
                changed = original[:start] + original[start:].replace(
                    "ref: ${{ github.sha }}", "ref: main", 1,
                )
                with self.assertRaisesRegex(ValueError, "exact-source evidence"):
                    validate_cache_policy(changed)

    def test_scoped_parallel_owners_reject_unverified_source_or_missing_selected_suite(self) -> None:
        original = (ROOT / ".github/workflows/ci.yml").read_text()
        for owner, marker in (
            ("rust-scoped-cargo-tests", "--scoped-test-only"),
            ("rust-scoped-runtime-compiler", "--role runtime"),
            ("rust-scoped-harness-compiler", "--role harness"),
        ):
            with self.subTest(owner=owner):
                start = original.index(f"  {owner}:\n")
                prefix, rest = original[:start], original[start:]
                changed = prefix + rest.replace(marker, "--skip-tests", 1)
                with self.assertRaisesRegex(ValueError, "exact selected scoped source"):
                    validate_cache_policy(changed)
                changed = prefix + rest.replace(
                    'test "${CI_PLAN_SHA}" = "${GITHUB_SHA}"' if owner == "rust-scoped-cargo-tests"
                    else 'test "$CI_PLAN_SHA" = "$GITHUB_SHA"',
                    'echo unchecked-CI-plan-SHA', 1,
                )
                with self.assertRaisesRegex(ValueError, "exact selected scoped source"):
                    validate_cache_policy(changed)
        physical_start = original.index(f"  {SCOPED_PHYSICAL_E2E}:\n")
        for marker in ("--scoped-precompiled-suite", "--runtime-dir", "--harness-dir"):
            with self.subTest(physical=marker):
                changed = original[:physical_start] + original[physical_start:].replace(
                    marker, "--skip-tests", 1,
                )
                with self.assertRaisesRegex(ValueError, "only verified precompiled binaries"):
                    validate_cache_policy(changed)

    def test_metrics_distinguish_uncached_target_and_missing_registry(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "registry").mkdir()
            (root / "registry" / "a").write_bytes(b"x" * 123)
            target = root / "target"
            target.mkdir()
            (target / "b").write_bytes(b"y" * 234)
            report = record("architecture-and-rust", "false", SOURCE, root, target)
            self.assertEqual(report["source_sha"], SOURCE)
            self.assertFalse(report["registry_cache_hit"])
            self.assertGreaterEqual(report["registry_bytes"], 123)
            self.assertGreaterEqual(report["target_bytes_uncached"], 234)
            self.assertEqual(report["git_bytes"], 0)

    def test_architecture_owner_has_a_valid_cache_report(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            report = record("architecture-and-rust", "true", SOURCE, root, root / "target")
            self.assertEqual(report["owner"], "architecture-and-rust")
            self.assertTrue(report["registry_cache_hit"])

    def test_rejects_invalid_cache_signal_and_source(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with self.assertRaises(ValueError):
                record("architecture-and-rust", "unknown", SOURCE, root, root)
            with self.assertRaises(ValueError):
                record("architecture-and-rust", "true", "not-sha", root, root)
            with self.assertRaises(ValueError):
                record("unrecognized", "true", SOURCE, root, root)

    def test_missing_directory_is_zero(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(directory_bytes(Path(tmp) / "absent"), 0)


def sccache_stats(writes: int, errors: int, hits: int = 0, misses: int = 0) -> dict:
    """Match the real sccache 0.16 JSON ServerInfo.stats shape."""
    return {"stats": {
        "cache_writes": writes, "cache_write_errors": errors,
        "cache_hits": {"counts": {"Rust": hits}},
        "cache_misses": {"counts": {"Rust": misses}},
    }}


class LiveSccacheDiagnosticContract(unittest.TestCase):
    """Guard the reporter actually executed by the PR and trusted-main jobs.

    The previous standalone diagnostic reporter was not called anywhere in CI.
    Keeping these checks in this existing CI verify command makes the native
    cache accounting, error categories and secret handling real contracts.
    """

    def test_main_429_pressure_is_degraded_despite_1055_successful_writes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "main-debug.log"
            log.write_text(
                "DEBUG Error executing cache write: HTTP 429 Too Many Requests\n" * 40
                + "DEBUG Error executing cache write: storage unavailable\n" * 2,
                encoding="utf-8",
            )
            report = sccache_reporter.make_report(
                sccache_stats(1055, 42, 0, 1120), log, SOURCE, "READ_WRITE"
            )
            self.assertEqual(report["health"], "DEGRADED")
            self.assertEqual(report["source_sha"], SOURCE)
            self.assertEqual(report["cache_writes"], 1055)
            self.assertEqual(report["cache_write_errors"], 42)
            self.assertEqual(report["successful_write_percent"], 96.2)
            self.assertEqual(report["rust_hit_percent"], 0.0)
            self.assertEqual(report["classes"]["rate_limited_429"], 40)
            self.assertEqual(report["unexpected_write_errors"], 42)
            self.assertEqual(report["unattributed_write_errors"], 0)
            summary = sccache_reporter.format_summary(report)
            self.assertIn("health=DEGRADED", summary)
            self.assertIn("cache_writes=1055 cache_write_errors=42 http_429=40", summary)
            self.assertIn("source_sha=" + SOURCE, summary)

    def test_all_failure_families_count_only_cache_write_events(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "debug.log"
            log.write_text(
                "DEBUG Error executing cache write: HTTP 429 Too Many Requests\n"
                "DEBUG Error executing cache write: status=401 Unauthorized\n"
                "DEBUG Error executing cache write: status=403 Forbidden\n"
                "DEBUG Error executing cache write: status 503 unavailable\n"
                "DEBUG Error executing cache write: storage quota exceeded\n"
                "DEBUG Error executing cache write: deadline exceeded\n"
                "DEBUG Error executing cache write: backend storage failed\n"
                "DEBUG successful cache read HTTP 429\n",
                encoding="utf-8",
            )
            report = sccache_reporter.make_report(
                sccache_stats(10, 7, 3, 7), log, SOURCE, "READ_WRITE"
            )
            self.assertEqual(report["write_failure_log_lines"], 7)
            self.assertEqual(report["unattributed_write_errors"], 0)
            self.assertEqual(report["rust_hit_percent"], 30.0)
            self.assertEqual(report["classes"], {
                "rate_limited_429": 1, "unauthorized_401": 1, "forbidden_403": 1,
                "server_5xx": 1, "quota_or_capacity": 1, "timeout": 1,
                "unclassified": 1,
            })

    def test_missing_debug_log_retains_native_error_count_and_degraded_status(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            report = sccache_reporter.make_report(
                sccache_stats(0, 449), Path(tmp) / "missing.log", SOURCE, "READ_WRITE"
            )
            self.assertFalse(report["log_available"])
            self.assertEqual(report["unattributed_write_errors"], 449)
            self.assertEqual(report["health"], "DEGRADED")
            self.assertEqual(report["successful_write_percent"], 0.0)

    def test_partial_debug_log_reports_unattributed_errors(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "partial.log"
            log.write_text("DEBUG Error executing cache write: status=429\n", encoding="utf-8")
            report = sccache_reporter.make_report(
                sccache_stats(2, 7), log, SOURCE, "READ_WRITE"
            )
            self.assertEqual(report["classes"]["rate_limited_429"], 1)
            self.assertEqual(report["unattributed_write_errors"], 6)
            self.assertEqual(report["health"], "DEGRADED")

    def test_excess_debug_events_are_explicitly_inconsistent(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "extra.log"
            log.write_text("DEBUG Error executing cache write: unknown\n" * 2, encoding="utf-8")
            report = sccache_reporter.make_report(
                sccache_stats(2, 1), log, SOURCE, "READ_WRITE"
            )
            self.assertTrue(report["logged_events_exceed_stats"])
            self.assertEqual(report["health"], "DEGRADED")

    def test_pr_read_only_skips_are_expected_but_real_429_is_not(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "pr.log"
            log.write_text(
                "DEBUG Error executing cache write: Cannot write to read-only storage\n" * 3,
                encoding="utf-8",
            )
            report = sccache_reporter.make_report(
                sccache_stats(0, 3, 25, 75), log, SOURCE, "READ_ONLY"
            )
            self.assertEqual(report["health"], "EXPECTED_READ_ONLY")
            self.assertEqual(report["expected_read_only_skips"], 3)
            self.assertEqual(report["unexpected_write_errors"], 0)
            self.assertEqual(report["rust_hit_percent"], 25.0)
            log.write_text(
                "DEBUG Error executing cache write: Cannot write to read-only storage\n" * 3
                + "DEBUG Error executing cache write: HTTP 429 Too Many Requests\n",
                encoding="utf-8",
            )
            report = sccache_reporter.make_report(
                sccache_stats(0, 4), log, SOURCE, "READ_ONLY"
            )
            self.assertEqual(report["health"], "DEGRADED")
            self.assertEqual(report["unexpected_write_errors"], 1)

    def test_read_only_skips_not_counted_as_native_errors_are_still_expected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "pr.log"
            log.write_text(
                "DEBUG Error executing cache write: Cannot write to read-only storage\n" * 3,
                encoding="utf-8",
            )
            report = sccache_reporter.make_report(
                sccache_stats(0, 0, 9, 1), log, SOURCE, "READ_ONLY"
            )
            self.assertEqual(report["health"], "EXPECTED_READ_ONLY")
            self.assertEqual(report["read_only_skip_log_lines"], 3)
            self.assertEqual(report["expected_read_only_skips"], 0)
            self.assertFalse(report["logged_events_exceed_stats"])
            self.assertEqual(report["unexpected_write_failure_log_lines"], 0)
            # An HTTP 429 in the same read-only job must never be excused,
            # even if the native statistics have not counted the error yet.
            log.write_text(log.read_text(encoding="utf-8")
                           + "DEBUG Error executing cache write: HTTP 429 Too Many Requests\n",
                           encoding="utf-8")
            report = sccache_reporter.make_report(
                sccache_stats(0, 0), log, SOURCE, "READ_ONLY"
            )
            self.assertEqual(report["health"], "DEGRADED")
            self.assertEqual(report["classes"]["rate_limited_429"], 1)
            self.assertEqual(report["unexpected_write_failure_log_lines"], 1)
            self.assertTrue(report["logged_events_exceed_stats"])

    def test_missing_read_only_log_is_not_mistaken_for_expected_skips(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            report = sccache_reporter.make_report(
                sccache_stats(0, 3), Path(tmp) / "missing", SOURCE, "READ_ONLY"
            )
            self.assertEqual(report["health"], "DEGRADED")
            self.assertEqual(report["expected_read_only_skips"], 0)

    def test_logs_and_tokens_never_leave_safe_aggregate(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "private-secrets.log"
            log.write_text(
                "DEBUG Error executing cache write: 429 token=private-secret "
                "URL=https://private.invalid/path\n",
                encoding="utf-8",
            )
            report = sccache_reporter.make_report(
                sccache_stats(0, 1), log, SOURCE, "READ_WRITE"
            )
            safe = json.dumps(report, sort_keys=True)
            self.assertNotIn("private-secret", safe)
            self.assertNotIn("private.invalid", safe)
            self.assertNotIn(str(log), safe)
            self.assertEqual(report["classes"], {"rate_limited_429": 1})
            summary = sccache_reporter.format_summary(report)
            self.assertNotIn("private-secret", summary)
            self.assertNotIn("private.invalid", summary)
            self.assertNotIn(str(log), summary)

    def test_invalid_source_mode_or_counter_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "missing.log"
            for source in ("main", "A" * 40, "", "f" * 39):
                with self.subTest(source=source), self.assertRaisesRegex(ValueError, "source SHA"):
                    sccache_reporter.make_report(sccache_stats(0, 0), missing, source, "READ_WRITE")
            with self.assertRaisesRegex(ValueError, "storage mode"):
                sccache_reporter.make_report(sccache_stats(0, 0), missing, SOURCE, "INVALID")
            for stats in (
                {"stats": {"cache_writes": 0}},
                sccache_stats(-1, 0), sccache_stats(0, -1),
                sccache_stats(True, 0), sccache_stats(0, True),
                {"stats": {"cache_writes": 0, "cache_write_errors": 0,
                            "cache_hits": {"counts": {"Rust": -1}},
                            "cache_misses": {"counts": {}}}},
            ):
                with self.subTest(stats=stats), self.assertRaisesRegex(ValueError, "sccache"):
                    sccache_reporter.make_report(stats, missing, SOURCE, "READ_WRITE")

    def test_empty_successful_writes_and_zero_errors_is_healthy(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            report = sccache_reporter.make_report(
                sccache_stats(0, 0, 0, 0), Path(tmp) / "missing", SOURCE, "READ_WRITE"
            )
            self.assertEqual(report["health"], "OK")
            self.assertIsNone(report["successful_write_percent"])
            self.assertIsNone(report["rust_hit_percent"])

    def test_cli_uses_native_json_and_prints_safe_status_only(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "private-debug.log"
            log.write_text(
                "DEBUG Error executing cache write: 429 token=private-secret\n",
                encoding="utf-8",
            )
            completed = type("FakeResult", (), {"stdout": json.dumps(sccache_stats(8, 1, 1, 3))})()
            stdout = io.StringIO()
            with (patch.object(sccache_reporter.subprocess, "run", return_value=completed) as run,
                  patch.object(sccache_reporter.os, "environ", {
                      "CI_SOURCE_SHA": SOURCE, "SCCACHE_GHA_RW_MODE": "READ_WRITE",
                  }),
                  patch.object(sccache_reporter.argparse.ArgumentParser, "parse_args",
                               return_value=sccache_reporter.argparse.Namespace(
                                   log=log, stats=None, probe=False, require_writer=False,
                               )),
                  redirect_stdout(stdout)):
                sccache_reporter.main()
            run.assert_called_once_with(
                ["sccache", "--show-stats", "--stats-format=json"],
                capture_output=True, text=True, check=True,
            )
            output = stdout.getvalue()
            self.assertIn('"health": "DEGRADED"', output)
            self.assertIn('"source_sha": "' + SOURCE + '"', output)
            self.assertIn("SCCACHE_CACHE_STATUS=DEGRADED", output)
            self.assertIn("SCCACHE_CACHE_SUMMARY=health=DEGRADED", output)
            self.assertIn("cache_writes=8 cache_write_errors=1 http_429=1", output)
            self.assertNotIn("private-secret", output)
            self.assertNotIn(str(log), output)

    def test_python_only_product_does_not_launch_rust_cache_diagnostics(self) -> None:
        source = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        architecture = source.split("  architecture-and-rust:\n", 1)[1].split("  product-truth:\n", 1)[0]
        product = source.split("  product-truth:\n", 1)[1].split("  rust-security:\n", 1)[0]
        verify = source.split("  verify:\n", 1)[1].split("  windows-operator-smoke:\n", 1)[0]
        self.assertIn("bash automation/ci_fast_verify.sh product", product)
        self.assertNotIn("RUSTC_WRAPPER", product)
        self.assertNotIn("cargo test", product)
        self.assertNotIn("SCCACHE_LOG:", product)
        for block in (product, architecture, verify):
            self.assertNotIn("report_ci_sccache_write_errors.py", block)
        self.assertIn("run_ci_rust_container.sh", architecture)


if __name__ == "__main__":
    unittest.main()
