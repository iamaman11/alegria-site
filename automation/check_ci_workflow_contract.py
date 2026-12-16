#!/usr/bin/env python3
"""Small offline contract for fast PR CI and opt-in comprehensive CI.

The project is experimental: don't lock every test to a CI job forever.
Check actual gates and that expensive integration suites remain executable.
"""
from pathlib import Path
import ast
import re
import textwrap
import tomllib
from ci_impact import (
    CI_PR_OWNERS, E2E_ARCH_SHARDS, E2E_VERIFY_SHARDS, E2E_RUNNER_PARTITIONS,
    E2E_PG_SHARDS, PG_EFFECT_SHARDS, E2E_OUTBOX_SHARDS, NON_WORKER_DELIVERY_INPUTS,
    SCHEMA_VERSION, main_cache_prime_required, worker_release_decision,
)
from report_sccache_failures import summarize
from scoped_ci_artifacts import FULL_RELEASE_COMMANDS
from site_architect_images import IMAGES, bake_plan, receipt, InspectedImage
from check_sqlx_offline_contract import cargo_step_failures
from report_ci_critical_path import COMPILER_STEPS, E2E_PATHS, LIVE_E2E_STEPS

ROOT = Path(__file__).resolve().parents[1]
OWNERS = CI_PR_OWNERS
SCOPED_COMPILER_JOBS = (
    "rust-scoped-runtime-compiler", "rust-scoped-harness-compiler",
)


def check() -> None:
    workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
    toolchain = tomllib.loads((ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]
    version = toolchain["channel"]
    # Cargo's test objects are keyed by rustc version. A moving `stable`
    # invalidated every trusted-main sccache object between CI #450 and #689.
    # Pin the actual compiler in both developer Cargo and every CI job; a
    # deliberate version bump requires a new accepted-main cache prime.
    assert re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version)
    assert toolchain["profile"] == "minimal" and "rustfmt" in toolchain["components"]
    rust_action = "dtolnay/rust-toolchain@df2a88e9fe4098bad09cb42c3dec7187f15861fc"
    action_lines = workflow.splitlines()
    action_indices = [i for i, line in enumerate(action_lines) if "dtolnay/rust-toolchain@" in line]
    # Hosts pin Rust only for metadata, mixed policy jobs and explicit studies.
    assert action_indices
    assert len(action_indices) == 8
    for index in action_indices:
        line = action_lines[index]
        assert rust_action in line
        indent = line[:len(line) - len(line.lstrip())]
        with_indent = indent + ("  " if line.strip().startswith("- uses:") else "")
        assert action_lines[index + 1] == with_indent + "with:"
        assert action_lines[index + 2] == with_indent + f'  toolchain: "{version}"'
    assert "dtolnay/rust-toolchain@stable" not in workflow
    # Cargo, container producers and every Docker builder must agree with the
    # canonical rust-toolchain.toml; no compiler-specific profile overrides.
    image = f"rust:{version}-slim-trixie"
    images = re.findall(r"(?m)^\s+image: (rust:[^\s]+)", workflow)
    assert images and all(value == image for value in images)
    # Independent compiler jobs use the same OS, toolchain and native libraries
    # as release binaries; the host runner is not their compiler environment.
    for owner in ("rust-scoped-harness-compiler", "rust-e2e-graph-harness", "rust-e2e-qdrant-harness", "rust-e2e-qdrant-temporal-harness", "rust-e2e-pg-app-harness", "rust-e2e-temporal-harness", "rust-e2e-truth-harness", "rust-e2e-pg-harness", "rust-e2e-outbox-harness", "rust-workspace-services", "rust-scoped-cargo-tests"):
        body = workflow.split(f"  {owner}:\n", 1)[1]
        body = re.split(r"\n  [\w-]+:\n", body, maxsplit=1)[0]
        assert f"image: {image}" in body, owner
        assert 'test "$VERSION_CODENAME" = trixie' in body, owner
        assert "dtolnay/rust-toolchain@" not in body, owner
        assert "CARGO_HOME: /github/home/.cargo" in body, owner
        checkout = body.index("uses: actions/checkout@v7")
        trust = body.index('git config --global --add safe.directory "$GITHUB_WORKSPACE"')
        exact = body.index('test "$(git rev-parse HEAD)" = "$GITHUB_SHA"', trust)
        assert checkout < trust < exact, owner
        assert "safe.directory '*'" not in body, owner
        assert body.count("safe.directory") == 1, owner
    dockerfiles = [
        *(ROOT / "app" / "rust").rglob("Dockerfile*"),
        *(ROOT / "infra").rglob("Dockerfile*"),
    ]
    builders = []
    for path in dockerfiles:
        if not path.is_file() or path.name.endswith(".dockerignore"):
            continue
        source = path.read_text(encoding="utf-8")
        for value in re.findall(r"(?m)^FROM (rust:[^\s]+)", source):
            assert value == image, path
            builders.append(path)
        assert not re.search(r"(?m)^ENV CARGO_PROFILE_", source), path
    assert builders
    assert not re.search(r"(?m)^\s+CARGO_PROFILE_[A-Z_]+:", workflow)
    fast = (ROOT / "automation/ci_fast_verify.sh").read_text(encoding="utf-8")
    v3_topology_guard = "python3 infra/temporal/check_v3_evaluation_topology.py"
    assert fast.count(v3_topology_guard) == 1
    history_transition_gate = "python3 automation/test_temporal_history_transition.py"
    assert fast.count(history_transition_gate) == 1
    assert fast.index(history_transition_gate) < fast.index("  product)")
    assert fast.index(v3_topology_guard) < fast.index("  product)")
    # The CI-only JSON security checker and its adversarial tests may be
    # classified without Rust rebuilds ONLY while the mandatory fast verify
    # owner continues executing both (including the real policy main()).
    assert fast.count("python3 automation/check_json_boundary_policy_tests.py") == 1
    assert fast.count("--run-json-boundary") == 1
    consistency = (ROOT / "automation/check_expert_consistency.py").read_text(encoding="utf-8")
    assert 'run_check(["python3", "automation/check_json_boundary_policy.py"]' in consistency
    # All acceptance/seed CI jobs live in one workflow: no competing CI runs.
    assert not (ROOT / ".github/workflows/ci-deep.yml").exists()
    assert not (ROOT / ".github/workflows/rust-cache-prime.yml").exists()
    assert sorted(path.name for path in (ROOT / ".github/workflows").glob("*.yml")) == ["ci.yml"]
    deep = workflow.split("  comprehensive:\n", 1)[1].split("  rust-cache-prime:\n", 1)[0]
    prime = workflow.split("  rust-cache-prime:\n", 1)[1].split("  select-image:\n", 1)[0]
    release = workflow.split("  select-image:\n", 1)[1].split("  dependency-refresh:\n", 1)[0]
    refresh = workflow.split("  dependency-refresh:\n", 1)[1]
    legacy = (ROOT / "automation/ci_verify.sh").read_text(encoding="utf-8")
    assert legacy.count(v3_topology_guard) == 1
    assert workflow.startswith("name: ci\n")
    assert "  pull_request:\n" in workflow
    assert "  push:\n    branches: [main]\n" in workflow
    assert "  workflow_dispatch:\n" in workflow
    # Only accepted-main manual releases may join the standard CI gate.
    assert "  gate:\n    name: CI\n    if: always() && (github.event_name == 'pull_request' || github.event_name == 'push' || (github.event_name == 'workflow_dispatch' && inputs.operation == 'worker-image' && github.ref == 'refs/heads/main'))\n" in workflow
    assert "toJSON(needs)" in workflow and "CI_PLAN_SHA" in workflow
    assert "selected = json.loads(os.environ['SELECTED_CI_JOBS'])" in workflow
    gate = workflow.split("  gate:\n", 1)[1]
    assert "  impact:\n" in workflow
    assert "      - impact\n" in gate
    assert "run: python3 automation/check_docs_layout.py" in workflow
    assert "python3 automation/ci_impact.py --base" in workflow
    assert "CI_IMPACT=PASS selected=" in workflow
    impact = workflow.split("  impact:\n", 1)[1].split("  architecture-and-rust:\n", 1)[0]
    lint = impact.split("      - name: Lint Python changes before parallel Rust jobs\n", 1)[1].split(
        "\n      - name:", 1
    )[0]
    assert impact.index('git fetch --no-tags --depth=1 origin "$PR_BASE_SHA"') < impact.index(lint)
    assert "git diff --quiet" in lint and "'automation/*.py' 'infra/analytics_lab/src/*.py'" in lint
    assert 'if [[ "$status" != 1 ]]; then exit "$status"; fi' in lint
    assert 'ruff==0.17.6' in lint
    rules = "check --select E4,E7,E9,F automation infra/analytics_lab/src"
    assert f'"$RUNNER_TEMP/early-ruff/bin/ruff" {rules}' in lint and f"ruff {rules}" in fast
    assert impact.index("id: decide") < impact.index(
        "Reject Rust format and SDK boundary violations before compilation"
    ) < impact.index("Preserve selected and not-applicable evidence")
    assert "if: steps.decide.outputs.cargo_scope != 'none'" in impact
    assert "(cd app/rust && cargo fmt --all -- --check)" in impact
    assert "python3 automation/check_rust_adapter_boundaries.py" in impact
    for checker in (
        "check_ci_impact.py", "check_ci_workflow_contract.py", "check_ci_cargo_cache.py",
        "check_rust_ci_artifacts.py", "check_scoped_ci_artifacts.py", "check_cargo_feedback.py",
        "check_ci_merge_provenance.py", "check_ci_phase_timing.py", "check_dev_rust_feedback.py",
    ):
        command = "python3 automation/" + checker
        assert impact.count(command) == 1
        assert workflow.count(command) == 1
        assert command not in fast
        assert impact.index(command) < impact.index("id: decide")
    # Every costly owner needs impact=success, so these cheap failures stop
    # its compiler from consuming minutes before the first actionable error.
    for owner in OWNERS:
        section = workflow.split(f"  {owner}:\n", 1)[1]
        assert "needs: impact\n" in section or "needs: [impact," in section
    assert "Report measured PR compiler-to-E2E critical paths" in gate
    assert "python3 automation/report_ci_critical_path.py" in gate
    assert "CI_SOURCE_SHA: ${{ github.event.pull_request.head.sha }}" in gate
    assert "CI_CHECKOUT_SHA: ${{ github.sha }}" in gate
    assert "CI_RUN_ATTEMPT: ${{ github.run_attempt }}" in gate
    assert fast.count("python3 automation/test_report_ci_critical_path.py") == 1
    for _, (display_name, prerequisite_jobs) in E2E_PATHS.items():
        owner = display_name.partition(" (")[0]
        section = re.split(r"(?m)^  [a-z][a-z0-9_-]*:$",
                           workflow.split(f"  {owner}:\n", 1)[1], maxsplit=1)[0]
        assert f"    needs: [impact, {', '.join(prerequisite_jobs)}]" in section
    for owner, compiler_step in COMPILER_STEPS.items():
        section = re.split(r"(?m)^  [a-z][a-z0-9_-]*:$",
                           workflow.split(f"  {owner}:\n", 1)[1], maxsplit=1)[0]
        assert f"- name: {compiler_step}" in section
    for route, step in LIVE_E2E_STEPS.items():
        owner = E2E_PATHS[route][0].split(" (")[0]
        section = re.split(r"(?m)^  [a-z][a-z0-9_-]*:$",
                           workflow.split(f"  {owner}:\n", 1)[1], maxsplit=1)[0]
        assert f"- name: {step}" in section
    for owner in OWNERS:
        assert f"  {owner}:\n" in workflow, owner
        assert f"      - {owner}\n" in gate, owner
        assert f"contains(fromJSON(needs.impact.outputs.selected_ci_jobs), '{owner}')" in workflow, owner
    assert len(re.findall(r"(?m)^    if: github.event_name == 'pull_request' && needs\.impact\.result == 'success'", workflow)) == len(OWNERS)
    # The real Outbox quarantine fence must be a required PR architecture
    # regression, not merely an opt-in comprehensive/deep check.
    architecture = workflow.split("  architecture-and-rust:\n", 1)[1].split("  rust-e2e-pure-owners:\n", 1)[0]
    assert "python3 automation/check_reliability_contracts.py" in architecture
    assert '--plan "$RUNNER_TEMP/alegria-worker-context" --publishing-only' in architecture
    assert '--plan "$RUNNER_TEMP/alegria-prebuilt-context" --release-binaries .ci-prebuilt-binaries' in architecture
    assert 'docker buildx bake -f "$RUNNER_TEMP/alegria-prebuilt-context/bake.json" --print' in architecture
    for inventory_gate in (
        "python3 automation/check_temporal_activity_owner_inventory.py",
        "python3 automation/test_temporal_activity_owner_inventory.py",
    ):
        # Both the architecture owner and the existing fast `verify` phase
        # check the exact legacy SDK registration inventory. No new CI job.
        assert architecture.count(inventory_gate) == 1
        assert fast.count(inventory_gate) == 1
    assert "python3 automation/test_causal_revision_contract.py" in architecture
    assert "python3 automation/test_neo4j_schema_contract.py" in architecture
    assert "python3 automation/test_operation_freshness_contract.py" in architecture

    # Main verifies exact source + the accepted PR before release/deployment.
    assert "commits/{merge_sha}/pulls" in workflow
    assert "actions/runs?head_sha={source_sha}" in workflow
    assert "job[\"conclusion\"]" in workflow
    assert "temporal-worker-docker" not in workflow
    assert "  select-image:\n" in workflow
    assert "  package:\n" in workflow
    assert "    needs: gate\n" in release
    assert "!cancelled() && needs.gate.result == 'success'" in release
    assert "!cancelled() && needs.gate.result == 'success' && needs.select-image.result == 'success'" in release
    assert """(github.event_name == 'workflow_dispatch' && inputs.operation == 'worker-image' && github.ref == 'refs/heads/main')""" in release
    assert "python3 automation/ci_impact.py" in release
    assert "--head \"$SOURCE_SHA\"" in release
    assert "worker_release_decision(" in release
    assert "cache_export_required: ${{ steps.select.outputs.cache_export_required }}" in release
    assert "f.write('cache_export_required=' + str(decision['cache_export_required']).lower() + '\\n')" in release
    assert "    needs: [gate, select-image]" in release
    assert "needs.gate.result == 'success' && needs.select-image.result == 'success'" in release
    assert "needs.select-image.outputs.worker_required == 'true' && github.ref == 'refs/heads/main'" in release
    assert "      id-token: write\n      attestations: write\n      artifact-metadata: write\n" in release
    assert "worker-image-impact-${{ env.SOURCE_SHA }}" in release
    assert "SOURCE_SHA: ${{ github.sha }}" in release
    assert "python3 automation/prepare_worker_build_context.py" in release
    assert '--source-sha "$SOURCE_SHA" --destination .native-release' in release
    assert "EXPORT_WORKER_CACHE: ${{ needs.select-image.outputs.cache_export_required }}" in release
    assert "--skip-publishing-cache-export" in release
    assert "test -f /app/worker-context.json" in release
    assert "env -u DATABASE_URL temporal_worker" in release
    assert "DATABASE_URL must be set" in release
    assert 'python3 -c "import json, os; assert json.load' in release
    worker_main = (ROOT / "app/rust/services/temporal/src/main.rs").read_text(encoding="utf-8")
    assert "DATABASE_URL must be set" in worker_main
    dockerfile = (ROOT / "app/rust/services/temporal/Dockerfile").read_text(encoding="utf-8")
    assert dockerfile.index("RUN cargo build --release --locked") < dockerfile.index("FROM node:")
    assert dockerfile.index("FROM node:") < dockerfile.index("COPY infra/cloudflare/seo-static")
    assert "by.alegria.source-head-sha" in release
    assert "uses: actions/attest@v4" in release
    assert "temporal-worker-image-${{ env.SOURCE_SHA }}" in release
    # siteArchitect images are built only by Actions from accepted main;
    # the Windows operator can load attested images but cannot build them.
    assert "  package-site-architect:\n" not in workflow
    site_architect = release.split("  package:\n", 1)[1].split("  package-outbox:\n", 1)[0]
    assert "needs: [gate, select-image]" in site_architect
    assert "needs.gate.result == 'success'" in site_architect
    assert "github.event_name == 'push' && needs.gate.outputs.site_architect_release == 'true'" in site_architect
    assert site_architect.count("uses: docker/bake-action@") == 1
    assert "docker/build-push-action" not in site_architect
    assert "--publishing-only" in site_architect
    native_steps = site_architect.split("      - name: Verify all native labels", 1)[1]
    for step in re.split(r"\n      - name: ", native_steps):
        assert "if: env.COMPLETE_CATALOG_RELEASE == 'true'" in step
    assert "inputs.operation == 'site-architect-images'" not in workflow
    assert "          - site-architect-images\n" not in workflow
    assert "COMPLETE_CATALOG_RELEASE: ${{ needs.gate.outputs.site_architect_release == 'true' }}" in release
    assert "complete_release=os.environ['COMPLETE_CATALOG_RELEASE'] == 'true'" in release
    assert "github.ref == 'refs/heads/main'" in site_architect
    assert "      id-token: write\n      attestations: write\n      artifact-metadata: write\n" in site_architect
    assert "uses: docker/bake-action@" in site_architect
    assert "source: ." in site_architect and "files: .native-release/bake.json" in site_architect
    assert '--plan .native-release' in site_architect and '--verify "$RUNNER_TEMP/native-images.json"' in site_architect
    assert 'cp "$RUNNER_TEMP/native-images.json" "$ARTIFACT_DIR/manifest.json"' in site_architect
    assert "'.images[].tag'" in site_architect and 'docker save "${tags[@]}"' in site_architect
    assert "uses: actions/attest@v4" in site_architect
    assert "site-architect-images-${{ env.SOURCE_SHA }}" in site_architect
    assert """MANUAL_PACKAGE: ${{ github.event_name == 'workflow_dispatch' && inputs.operation == 'worker-image' }}""" in release
    assert "name: temporal-worker-image-${{ env.SOURCE_SHA }}" in site_architect
    assert "Download canonical same-source Worker image" not in site_architect
    package_commands = "\n".join(line for line in site_architect.splitlines()
                                 if not line.lstrip().startswith("#"))
    assert not re.search(r"\bdocker\s+(?:image\s+)?load\b", package_commands)
    assert "uses: actions/download-artifact@" not in site_architect
    assert "ACCEPTED_PR_RUN: ${{ needs.gate.outputs.release_pr_run }}" in site_architect
    assert '--stage-pr-run "$ACCEPTED_PR_RUN"' in site_architect
    assert "--verify-pr-bytes" in site_architect
    assert site_architect.index("Stage immutable executables") < site_architect.index("Build all selected images")
    assert site_architect.index("Verify image executables match accepted PR bytes") < site_architect.index("Sign source-specific archive provenance")
    assert 'test "$(cat "$worker/source-sha.txt")" = "$SOURCE_SHA"' in site_architect
    assert "Verify same-run Publishing image identity before native catalog export" in site_architect
    assert site_architect.index("Sign source-specific archive provenance") < site_architect.index("Verify same-run Publishing image identity")
    assert "automation/assemble_site_architect_release_catalog.py" in site_architect
    catalog_rust = (ROOT / "app/rust/crates/trusted_owner_catalog/src/lib.rs").read_text(encoding="utf-8")
    catalog_python = (ROOT / "automation/assemble_site_architect_release_catalog.py").read_text(encoding="utf-8")
    catalog_windows = (ROOT / "infra/local/windows_site_architect_image_verify.ps1").read_text(encoding="utf-8")
    # Keep one byte budget across the native trust root and both release readers.
    rust_mb = int(re.search(r"MAX_CATALOG_BYTES: u64 = (\d+) \* 1024 \* 1024;", catalog_rust).group(1))
    python_mb = int(re.search(r"MAX_CATALOG_BYTES = (\d+) \* 1024 \* 1024", catalog_python).group(1))
    windows_mb = int(re.search(r"\$length -gt (\d+)MB", catalog_windows).group(1))
    assert rust_mb == python_mb == windows_mb and rust_mb >= 8
    for group, owner in (("pure", "rust-e2e-pure-owners"), ("effect", "rust-e2e-effect-owners"),
                         ("pg", "rust-e2e-v3-binaries"), ("publishing", "rust-e2e-legacy-binaries")):
        job = re.split(r"\n  [a-z][a-z0-9-]+:\n", workflow.split(f"  {owner}:\n", 1)[1], maxsplit=1)[0]
        assert f"--preflight-export {group}" in job
        assert f"name: native-catalog-{group}-${{{{ github.sha }}}}" in job
    catalog_gate = workflow.split("  gate:\n", 1)[1].split("  comprehensive:\n", 1)[0]
    assert "Assemble and audit complete native catalog before release" in catalog_gate
    assert "--preflight-audit" in catalog_gate and "--kind catalog_cli" in catalog_gate
    assert "needs.impact.outputs.cargo_scope == 'full' && success()" in catalog_gate
    assert "complete native catalog preflight" in catalog_gate
    assert "NATIVE_OWNER_CATALOG_PREFLIGHT=PASS" in catalog_python
    assert "previous_release_catalog" not in catalog_python
    assert "compare_release_audits" not in catalog_python
    assert "trusted-owner-catalog-compatibility.json" not in workflow
    assert "fetch-depth: 0" in site_architect
    assert "name: site-architect-catalog-${{ env.SOURCE_SHA }}" in site_architect
    assert site_architect.index("Assemble and audit actual native owner catalog before release") < site_architect.index("Upload signed current release catalog and native audit")
    assert "subject-path: ${{ runner.temp }}/site-architect-image-artifact/trusted-owner-catalog.json" in site_architect
    assert site_architect.index("Assemble and audit actual native owner catalog before release") < site_architect.index("Create exact-SHA multi-image receipt and archive") < site_architect.index("Upload attested siteArchitect runtime images")
    # EX-02 requires a separate signed native owner, not only a CI harness
    # binary. All release lists and the Windows importer must agree exactly.
    native_dockerfile = (ROOT / "infra/site_architect/Dockerfile.images").read_text(encoding="utf-8")
    assert "FROM release-deps" not in native_dockerfile
    assert "RUN cargo" not in native_dockerfile
    assert "FROM rust:" not in native_dockerfile
    assert "FROM publishing-base AS publishing-prebuilt" in dockerfile
    assert "COPY --link --from=release-binaries /temporal_worker" in dockerfile
    assert f"FROM rust:{version}-slim-trixie AS release-deps" in dockerfile
    assert "FROM release-deps AS builder" in dockerfile
    assert dockerfile.index("WORKDIR /deps") < dockerfile.index("xargs cargo clean --locked --offline --release") < dockerfile.index("WORKDIR /app")
    assert "< ./app/workspace-packages" in dockerfile
    orchestrator_stage = native_dockerfile.split("FROM runtime AS orchestrator", 1)[1].split("\nFROM ", 1)[0]
    assert "COPY --from=release-binaries /temporal_orchestrator_native_policy" in orchestrator_stage
    native_ignore = (ROOT / "infra/site_architect/Dockerfile.images.dockerignore").read_text(encoding="utf-8")
    assert "app/rust/crates/integration_pg_v3_e2e/src/tests/" in native_ignore.splitlines()
    assert "COPY --from=release-binaries /temporal_semantic_pure" in native_dockerfile
    assert "FROM runtime AS semantic" in native_dockerfile
    assert 'ENTRYPOINT ["/usr/local/bin/temporal_semantic_pure"]' in native_dockerfile
    image_verify = (ROOT / "infra/local/windows_site_architect_image_verify.ps1").read_text(encoding="utf-8")
    assert "@('pg', 'orchestrator', 'acquisition', 'semantic', 'request-issuer', 'source-issuer', 'seo-steps', 'truth', 'dataforseo', 'web', 'knowledge-vector', 'graph', 'editorial-provider', 'google', 'access-approver')" in image_verify
    owner_compose = (ROOT / "infra/site_architect/compose.pure-owners-pilot.yml").read_text(encoding="utf-8")
    assert "  semantic:\n" in owner_compose
    assert "alegria_site_architect_semantic_pilot_v1" in owner_compose
    assert '["CMD", "/usr/local/bin/temporal_semantic_pure", "--healthcheck"]' in owner_compose
    assert "pwsh -NoProfile -NonInteractive -File automation/smoke_windows_site_architect_image_artifact.ps1" in workflow
    assert "pwsh -NoProfile -NonInteractive -File automation/smoke_windows_stack.ps1" in workflow
    windows = workflow.split("  windows-operator-smoke:\n", 1)[1].split("  gate:\n", 1)[0]
    # Native parser regression must not execute either operator entrypoint
    # (both need B: Docker and authenticated external admission context).
    assert "[System.Management.Automation.Language.Parser]::ParseFile($scriptPath" in windows
    for script in (
        "infra/local/windows_site_architect_control.ps1",
        "infra/local/windows_site_architect_pilot_acceptance.ps1",
    ):
        assert script in windows
        assert f"pwsh -NoProfile -NonInteractive -File {script}" not in windows
    assert windows.index("Parse siteArchitect pilot operator scripts without executing them") < windows.index(
        "Run native Windows-only staging regression"
    )
    windows_installer = (ROOT / "infra/local/windows_site_architect_images.ps1").read_text(encoding="utf-8")
    assert "$_.name -ceq 'package' -and $_.conclusion -ceq 'success'" in windows_installer
    assert "'package-site-architect'" not in windows_installer
    for step in ("Upload attested siteArchitect runtime images", "Upload signed current release catalog and native audit"):
        assert f"$_.name -ceq '{step}' -and $_.conclusion -ceq 'success'" in windows_installer
    assert "docker load" in windows_installer
    assert "gh attestation verify $catalog.Path" in windows_installer
    assert windows_installer.index("gh attestation verify $catalog.Path") < windows_installer.index("$load = Invoke-BoundedImageDocker")
    assert "OWNER_ACTIVATION=NOT_CHECKED" in windows_installer
    assert "Installed release catalog differs from the attested bytes" in windows_installer
    assert "manifest['schema_revision'] = 3" in site_architect
    assert "$manifest.schema_revision -ne 3" in image_verify
    # Packaging must include every independent executable owner used by
    # Gate A, not just the original pure pilot. Keep Publishing on the
    # existing worker-image path that includes the real Cloudflare CLI.
    image_owners = (
        ("pg", "temporal_pg_effects"),
        ("orchestrator", "temporal_orchestrator"),
        ("acquisition", "temporal_acquisition_pure"),
        ("semantic", "temporal_semantic_pure"),
        ("request-issuer", "one_step_request_issuer"),
        ("source-issuer", "acquisition_source_issuer"),
        ("seo-steps", "temporal_seo_steps_pure"),
        ("truth", "temporal_truth_pure"),
        ("dataforseo", "temporal_dataforseo"),
        ("web", "temporal_web_fetch"),
        ("knowledge-vector", "temporal_knowledge_vector"),
        ("graph", "temporal_graph_owner"),
        ("editorial-provider", "temporal_editorial_provider"),
        ("google", "gsc_sync"),
        ("access-approver", "one_step_access_approver"),
    )
    assert tuple((image.owner, image.binary) for image in IMAGES) == image_owners
    for kind, artifact, entrypoint in (
        ("release_starter", "native-release-starter", "temporal_starter --help"),
        ("release_access_approver", "native-release-access-approver", "test \"$status\" -eq 1"),
    ):
        assert f"--kind {kind}" in workflow
        assert f"name: {artifact}-${{{{ github.sha }}}}" in workflow
        assert entrypoint in workflow
    legacy_command = FULL_RELEASE_COMMANDS["legacy"]
    # Inspect the canonical command, not the old inline YAML spelling.
    # Both release executables must be selected as binaries of the CLI package.
    assert "cli_tools" in {legacy_command[index + 1] for index, token in enumerate(legacy_command) if token == "-p"}
    release_bins = {legacy_command[index + 1] for index, token in enumerate(legacy_command) if token == "--bin"}
    assert {"cli_tools", "temporal_starter"} <= release_bins
    source = "e" * 40
    plan = bake_plan(source, ".native-release", release_binaries="/verified/pr-binaries")
    assert plan["group"]["default"]["targets"] == ["publishing", *[owner for owner, _ in image_owners]]
    targets = plan["target"]
    assert len(targets) == 16 and "dependencies" not in targets
    publishing = targets["publishing"]
    assert publishing["context"] == ".native-release"
    assert publishing["dockerfile"] == "Dockerfile.dependencies"
    assert publishing["target"] == "publishing-prebuilt"
    assert publishing["contexts"] == {"release-binaries": "/verified/pr-binaries"}
    assert publishing["tags"] == ["alegria-seo-temporal:ci"] and publishing["output"] == ["type=docker"]
    assert publishing["labels"]["by.alegria.source-head-sha"] == source
    assert "type=gha,scope=alegria-temporal-worker" in publishing["cache-from"]
    assert "scope=alegria-temporal-worker-runtime," in publishing["cache-to"][0]
    assert "type=gha,scope=alegria-temporal-worker-runtime" in publishing["cache-from"]
    assert 'context_flags+=(--runtime-only)' in site_architect
    assert "Pin Rust for exact Cargo dependency metadata\n        if: env.COMPLETE_CATALOG_RELEASE != 'true'" in site_architect
    for cache_export in (True, False):
        scoped = bake_plan(source, ".native-release", complete=False, cache_export=cache_export)
        assert scoped["group"]["default"]["targets"] == ["publishing"]
        assert set(scoped["target"]) == {"dependencies", "publishing"}
        assert ("cache-to" in scoped["target"]["publishing"]) == cache_export
        if cache_export:
            assert "scope=alegria-temporal-worker," in scoped["target"]["publishing"]["cache-to"][0]
        assert scoped["target"]["publishing"]["target"] == "publishing"
        assert "contexts" not in scoped["target"]["publishing"]
        assert scoped["target"]["dependencies"]["target"] == "release-deps"
        assert "output" not in scoped["target"]["dependencies"]
    assert [name for name, row in targets.items() if "cache-to" in row] == ["publishing", "orchestrator"]
    for image in IMAGES:
        owner, binary = image.owner, image.binary
        row = targets[owner]
        assert row["contexts"] == {"release-binaries": "/verified/pr-binaries"}
        assert row["target"] == owner and row["platforms"] == ["linux/amd64"]
        assert row["tags"] == [f"alegria-site-architect-{owner}:{source}"] and row["output"] == ["type=docker"]
        assert row["cache-from"] == ["type=gha,scope=site-architect-native"]
        inspected: InspectedImage = {
            "Config": {"Labels": row["labels"], "Entrypoint": [f"/usr/local/bin/{binary}"]},
            "Id": "sha256:" + "1" * 64,
        }
        assert receipt(image, source, inspected)["tag"] == row["tags"][0]
        for invalid in (
            {**inspected, "Id": "sha256:" + "z" * 64},
            {**inspected, "Config": {**inspected["Config"], "Entrypoint": ["/usr/local/bin/other"]}},
            {**inspected, "Config": {**inspected["Config"], "Labels": {}}},
        ):
            try:
                receipt(image, source, invalid)
            except ValueError as exc:
                assert owner in str(exc)
            else:
                raise AssertionError(f"{owner}: accepted inconsistent image metadata")
        stage = native_dockerfile.split(f"FROM runtime AS {owner}\n", 1)[1].split("\nFROM ", 1)[0]
        assert f"COPY --from=release-binaries /{binary} /usr/local/bin/{binary}" in stage
        assert f'ENTRYPOINT ["/usr/local/bin/{binary}"]' in stage
        assert re.search(rf"(?m)^    '?{re.escape(owner)}'? = '{re.escape(binary)}'$", windows_installer)
    assert "temporal_worker" not in native_dockerfile
    assert "temporal_worker" in dockerfile
    installer_commands = "\n".join(line for line in windows_installer.splitlines() if not line.lstrip().startswith("#"))
    assert not re.search(r"\bdocker\s+(?:build|compose\s+build)\b", installer_commands)
    assert "report['worker_release_decision']" in release
    assert "print('WORKER_IMAGE_REASON=' + decision['reason'])" in release
    selection_script = textwrap.dedent(
        release.split("          python3 - <<'PY'\n", 1)[1].split("\n          PY", 1)[0]
    )
    ast.parse(selection_script)
    assert "from ci_impact import SCHEMA_VERSION, main_cache_prime_required, worker_release_decision" in selection_script
    assert "changed = report['changed_paths']" in selection_script
    assert "prime_required = main_cache_prime_required(changed)" in selection_script
    assert "'--name-only'" not in selection_script
    assert "python3 automation/ci_impact.py" not in prime
    assert "git diff --name-only" not in prime
    assert "MAIN_CACHE_PRIME=" in prime
    assert "cache_prime_required: ${{ steps.select.outputs.cache_prime_required }}" in release
    assert "name: worker-image-impact-${{ github.sha }}" in prime
    for changed, skip in (
        ([".github/workflows/ci.yml", "infra/local/windows_staging.ps1"], True),
        (["docs/ci-fast-path.md", "automation/check_ci_workflow_contract.py"], True),
        (["automation/check_worker_dependency_skeleton.py"], True),
        ([".github/workflows/ci.yml", "automation/ci_impact.py", "automation/check_ci_impact.py"], True),
        (["app/rust/services/temporal/src/main.rs"], False),
        (["automation/deploy_seo_static_cloudflare.py"], False),
        ([".github/workflows/ci.yml", "app/rust/Cargo.lock"], False),
        ([".github/workflows/new-workflow.yml"], False),
    ):
        report = {
            "schema_version": SCHEMA_VERSION,
            "mandatory_full_ci_gate": True,
            "image_status": {"temporal-worker": "selected"},
            "selected_images": ["temporal-worker"],
            "changed_paths": sorted(set(changed)),
        }
        decision = worker_release_decision(report, changed, manual=False)
        assert (not decision["worker_required"]) == skip, changed
        assert (set(changed) <= NON_WORKER_DELIVERY_INPUTS) == skip, changed
    assert "  dependency-refresh:\n" in workflow
    assert "inputs.operation == 'dependency-refresh' && startsWith(github.ref, 'refs/heads/') && github.ref != 'refs/heads/main'" in refresh
    assert "    permissions:\n      contents: write\n" in refresh
    assert "git add app/rust/Cargo.lock" in refresh
    # A fresh runner must not waste ~3 minutes compiling the audit CLI itself.
    assert "cargo install cargo-audit" not in workflow
    assert "cargo-audit-x86_64-unknown-linux-gnu-v0.23.0.tgz" in workflow
    assert "b77993532b253fcbf550996d7716465ec3d734d4e74e7f87bfb65a19add0fb59" in workflow

    # The full workspace unit suite runs in the existing verify owner while
    # architecture runs Worker/E2E. Scoped edits retain Rust's narrow runner.
    architecture = workflow.split("  architecture-and-rust:\n", 1)[1].split("  rust-e2e-pure-owners:\n", 1)[0]
    product = workflow.split("  product-truth:\n", 1)[1].split("  rust-security:\n", 1)[0]
    verify = workflow.split("  verify:\n", 1)[1].split("  windows-operator-smoke:\n", 1)[0]
    assert "python3 automation/run_scoped_cargo_feedback.py" in architecture
    assert "name: ci-owner-impact" in architecture
    assert "CI_SHARED_IMPACT=PASS" in architecture
    assert "python3 automation/ci_impact.py" not in architecture
    assert "name: rust-change-impact" not in workflow
    assert "cargo fmt --all -- --check" not in architecture
    assert "Verify dependency-scoped Worker release context resolves locked Cargo" in architecture
    assert "python3 automation/check_worker_dependency_skeleton.py" in architecture
    assert 'dependency-skeleton/app/rust/Cargo.toml"' in architecture
    assert "--prepare-release-dependencies" in architecture
    assert 'bash -n "$native_prime_script"' in architecture
    # A new PR restores cache objects from the trusted default branch. It does
    # not flood the service with cache writes in its PR-local merge ref.
    assert "SCCACHE_GHA_RW_MODE: READ_ONLY" in architecture
    assert "run_ci_rust_container.sh" in architecture
    assert "SCCACHE_LOG: sccache::server=debug" in architecture
    assert "runner.temp" not in architecture
    assert 'python3 automation/report_sccache_failures.py --log "$directory/sccache.log" --stats "$directory/stats.json"' in architecture
    assert "cargo_scope: ${{ steps.decide.outputs.cargo_scope }}" in workflow
    for name in ("graph", "qdrant", "pg_app", "temporal_legacy", "temporal_v3", "truth"):
        assert f"{name}_e2e_shards: ${{{{ steps.decide.outputs.{name}_e2e_shards }}}}" in workflow
    assert "pg_e2e_shards: ${{ steps.decide.outputs.pg_e2e_shards }}" in workflow
    assert "pg_local_e2e_shards: ${{ steps.decide.outputs.pg_local_e2e_shards }}" in workflow
    assert "report.get('scope') not in {'none', 'scoped', 'full'}" in workflow
    assert "not {'architecture-and-rust', 'verify'}.issubset(selected)" in workflow
    assert "f.write('cargo_scope=' + report['scope'] + '\\n')" in workflow
    assert "if: needs.impact.outputs.cargo_scope == 'scoped'" in architecture
    assert "--delegate-workspace-unit-tests-to-verify" not in architecture
    assert "python3 automation/run_scoped_cargo_feedback.py --report automation/reports/ci_impact.json --scoped-check-only" in architecture
    assert 'git fetch --depth=1 origin "refs/pull/${CI_PR_NUMBER}/head"' in architecture
    assert 'test "$(git rev-parse FETCH_HEAD)" = "${CI_SOURCE_SHA}"' in architecture

    # Five independently gated owners cover every source-selected scoped
    # command. Architecture checks dependents, Cargo runs direct unit tests,
    # runtime/harness compile concurrently, and physical E2E executes only
    # content-verified binaries. scope=none may still select physical E2E.
    def scoped_job(name: str) -> str:
        """Find one YAML job without coupling assertions to layout/order."""
        tail = workflow.split(f"  {name}:\n", 1)[1]
        return re.split(r"(?m)^  [a-z][a-z0-9_-]*:$", tail, maxsplit=1)[0]

    scoped_tests = scoped_job("rust-scoped-cargo-tests")
    scoped_e2e = scoped_job("rust-scoped-native-e2e")
    assert "--scoped-test-only" in scoped_tests and "--scoped-check-only" not in scoped_tests
    assert "install -d -o root -g root -m 0700 /var/lib/alegria-ci-private" in scoped_tests
    assert "ALEGRIA_TEST_PRIVATE_ROOT: /var/lib/alegria-ci-private" in scoped_tests
    assert '--scoped-precompiled-suite "$CI_SCOPED_SUITE"' in scoped_e2e
    assert '--scoped-suite "$CI_SCOPED_SUITE"' not in scoped_e2e
    assert "Publish scoped Cargo unit-test feedback" in scoped_tests
    assert "Publish scoped native E2E feedback" in scoped_e2e
    assert "path: automation/reports/scoped_cargo_feedback_tests.json" in scoped_tests
    assert "path: automation/reports/scoped_cargo_feedback_suite_*.json" in scoped_e2e
    assert "--scoped-cargo-only" not in architecture + scoped_tests + scoped_e2e
    assert "needs: impact\n" in scoped_tests
    assert (
        "needs: [impact, rust-scoped-runtime-compiler, rust-scoped-harness-compiler]"
    ) in scoped_e2e
    assert "cargo_scope == 'scoped'" in scoped_tests
    assert "cargo_scope != 'full'" in scoped_e2e
    assert "suite: ${{ fromJSON(needs.impact.outputs.scoped_native_e2e_suites) }}" in scoped_e2e
    assert "fail-fast: false" in scoped_e2e
    assert "CI_SCOPED_SUITE: ${{ matrix.suite }}" in scoped_e2e
    assert "CI_EXPECTED_SCOPED_SUITES: ${{ needs.impact.outputs.scoped_native_e2e_suites }}" in scoped_e2e
    assert "expected != selected" in scoped_e2e
    assert "os.environ['CI_SCOPED_SUITE'] == 'not_applicable'" in scoped_e2e
    assert "report['source_sha'] != os.environ['GITHUB_SHA']" in scoped_e2e
    assert "test \"${CI_PLAN_SHA}\" = \"${GITHUB_SHA}\"" in scoped_e2e
    assert "test \"$(git rev-parse FETCH_HEAD)\" = \"${CI_SOURCE_SHA}\"" in scoped_e2e
    for job in (scoped_tests, scoped_e2e):
        assert "uses: actions/download-artifact@v7" in job
        assert "name: ci-owner-impact" in job
        assert "sudo install -d -o root -g root -m 0755 /etc/alegria" in job
        assert "npm ci --prefix infra/cloudflare/site-architect-mcp --no-audit --no-fund" in job
        assert "continue-on-error" not in job
    for job in (scoped_tests,):
        assert "uses: actions/cache/restore@v4" in job
        assert "SCCACHE_GHA_RW_MODE: READ_ONLY" in job
        assert "uses: mozilla-actions/sccache-action@v0.0.11" in job
        assert "uses: actions/github-script@v8" in job
    # A scoped physical consumer must only execute precompiled exact-source
    # tests. All compilation belongs to two producer owners that run in
    # parallel; expensive compiler cache/toolchain setup must not leak back
    # into the six independently scheduled physical E2E slots.
    for removed in (
        "cargo build", "cargo test", "--scoped-suite", "rust-toolchain@",
        "mozilla-actions/sccache-action@",
        "RUSTC_WRAPPER", "SCCACHE_GHA", "install_ci_native_tools.sh",
    ):
        assert removed not in scoped_e2e, removed
    assert scoped_e2e.count("uses: actions/cache/restore@v4") == 1
    assert "uses: actions/cache/save@v4" not in scoped_e2e
    assert "cargo-registry-" not in scoped_e2e
    assert "scoped_ci_artifacts.py --install \\" in scoped_e2e
    assert "--report automation/reports/ci_impact.json" in scoped_e2e
    assert "python3 automation/scoped_ci_artifacts.py" in scoped_e2e
    for name, role in zip(SCOPED_COMPILER_JOBS, ("runtime", "harness")):
        job = scoped_job(name)
        assert "needs: impact\n" in job
        assert "needs.impact.result == 'success'" in job
        assert f"contains(fromJSON(needs.impact.outputs.selected_ci_jobs), '{name}')" in job
        assert "cargo_scope != 'full'" in job
        assert 'ref: ${{ github.sha }}' in job
        assert 'test "$(git rev-parse HEAD)" = "$GITHUB_SHA"' in job
        assert 'test "$CI_PLAN_SHA" = "$GITHUB_SHA"' in job
        assert "CI_PLAN_SHA: ${{ needs.impact.outputs.source_sha }}" in job
        assert "name: ci-owner-impact" in job
        assert "uses: actions/download-artifact@v7" in job
        assert "uses: actions/upload-artifact@v7" in job
        assert "uses: actions/cache/restore@v4" in job
        assert "SCCACHE_GHA_RW_MODE: READ_ONLY" in job
        assert "uses: mozilla-actions/sccache-action@v0.0.11" in job
        assert "uses: actions/github-script@v8" in job
        assert f"image: rust:{version}-slim-trixie" in job
        assert f"--role {role}" in job
        assert "python3 automation/scoped_ci_artifacts.py" in job
        assert f"name: rust-scoped-{role}-${{{{ github.sha }}}}" in job
        assert f"--output automation/reports/rust-scoped-{role}" in job
        assert "continue-on-error" not in job
        assert f"name: rust-scoped-{role}-${{{{ github.sha }}}}" in scoped_e2e
    assert "needs.rust-scoped-runtime-compiler.result == 'success'" in scoped_e2e
    assert "needs.rust-scoped-harness-compiler.result == 'success'" in scoped_e2e
    for name in SCOPED_COMPILER_JOBS:
        assert f"      - {name}\n" in gate
        assert f'"{name}"' in gate
    for required in ("rust-scoped-cargo-tests", "rust-scoped-native-e2e"):
        assert f"      - {required}\n" in gate
    assert "scoped_native_e2e_suites: ${{ steps.decide.outputs.scoped_native_e2e_suites }}" in workflow
    assert "scoped_native_e2e_routes_for_report(report)" in impact
    assert "CI_SCOPED_NATIVE_E2E_SUITES: ${{ needs.impact.outputs.scoped_native_e2e_suites }}" in gate

    def job_block(name: str, next_job: str) -> str:
        return workflow.split(f"  {name}:\n", 1)[1].split(f"  {next_job}:\n", 1)[0]

    compiler_owners = {
        "graph": "graph_harness",
        "qdrant": "qdrant_harness",
        "qdrant-temporal": "qdrant_temporal_harness",
        "pg-app": "pg_app_harness",
        "temporal": "temporal_harness",
    }
    for name, kind in compiler_owners.items():
        job = job_block(f"rust-e2e-{name}-harness", {
            "graph": "rust-e2e-qdrant-harness",
            "qdrant": "rust-e2e-qdrant-temporal-harness",
            "qdrant-temporal": "rust-e2e-pg-app-harness",
            "pg-app": "rust-e2e-temporal-harness",
            "temporal": "rust-e2e-truth-harness",
        }[name])
        assert f"--compile-owner-harness {kind}" in job
        assert f"--owner-harness-bundle-dir automation/reports/rust-ci-artifacts/{kind}" in job
        assert f"name: rust-e2e-{name}-harness-${{{{ github.sha }}}}" in job
        assert "ref: ${{ github.sha }}" in job
        assert "uses: actions/cache/restore@v4" in job
        assert "SCCACHE_GHA_RW_MODE: READ_ONLY" in job
        if name == "temporal":
            assert "CARGO_BUILD_JOBS:" not in job
            assert "--compile-owner-harness temporal_harness" in job
        assert "--compile-harness-only" not in job

    truth_compiler = job_block("rust-e2e-truth-harness", "rust-e2e-pg-harness")
    assert "--compile-harness-only" in truth_compiler
    assert "--harness-bundle-dir automation/reports/rust-ci-artifacts/harness" in truth_compiler
    assert "name: rust-e2e-truth-harness-${{ github.sha }}" in truth_compiler
    assert "contains(fromJSON(needs.impact.outputs.selected_ci_jobs), 'rust-e2e-truth-harness')" in truth_compiler
    pg_compiler = job_block("rust-e2e-pg-harness", "rust-e2e-outbox-harness")
    outbox_compiler = job_block("rust-e2e-outbox-harness", "rust-pg-physical-ab")
    assert "--compile-pg-harness-only" in pg_compiler
    assert "--pg-harness-bundle-dir automation/reports/rust-ci-artifacts/pg_harness" in pg_compiler
    assert "--compile-outbox-harness-only" in outbox_compiler
    assert "--outbox-harness-bundle-dir automation/reports/rust-ci-artifacts/outbox_harness" in outbox_compiler
    assert "name: rust-e2e-pg-harness-${{ github.sha }}" in pg_compiler
    assert "name: rust-e2e-outbox-harness-${{ github.sha }}" in outbox_compiler
    assert workflow.count("--compile-harness-only") == 1
    assert workflow.count("--compile-pg-harness-only") == 1
    assert workflow.count("--compile-outbox-harness-only") == 1
    assert workflow.count("--compile-owner-harness") == len(compiler_owners)

    optional_pg_ab = job_block("rust-pg-physical-ab", "rust-e2e-legacy-binaries")
    legacy_job = job_block("rust-e2e-legacy-binaries", "rust-e2e-v3-binaries")
    v3_job = job_block("rust-e2e-v3-binaries", "rust-e2e-qdrant-effects-binaries")
    qdrant_effects_job = job_block("rust-e2e-qdrant-effects-binaries", "rust-graph-e2e")
    assert "github.event_name == 'workflow_dispatch' && inputs.operation == 'physical-study'" in optional_pg_ab
    assert "continue-on-error: true" not in optional_pg_ab
    assert f"image: rust:{version}-slim-trixie" in optional_pg_ab
    assert 'test "$VERSION_CODENAME" = trixie' in optional_pg_ab
    assert 'git config --global --add safe.directory "$GITHUB_WORKSPACE"' in optional_pg_ab
    assert "dtolnay/rust-toolchain@" not in optional_pg_ab
    assert "/usr/bin/time --version" in optional_pg_ab
    assert "CI_SOURCE_SHA: ${{ inputs.expected_source_sha }}" in optional_pg_ab
    assert "ref: ${{ inputs.expected_source_sha }}" in optional_pg_ab
    assert "fetch-depth: 0" in optional_pg_ab
    assert "const expected = process.env.EXPECTED_SOURCE_SHA" in optional_pg_ab
    assert "actual !== expected" in optional_pg_ab
    assert "head_sha: expected, event: 'pull_request'" in optional_pg_ab
    assert "fullRunMarkers.every(name => completedJobs.has(name))" in optional_pg_ab
    assert "from ci_impact import E2E_RUNNER_PARTITIONS" in optional_pg_ab
    assert "...pgShards," in optional_pg_ab
    assert "'rust-qdrant-temporal-legacy-e2e (temporal_qdrant)'" in optional_pg_ab
    assert "'CI', 'impact', 'verify'" in optional_pg_ab
    assert "result.total_count !== result.jobs.length" in optional_pg_ab
    # GH Actions job.head_sha identifies the *trigger* head, not the source
    # checked out by actions/checkout on a synthetic PR merge. A comparison
    # to the same expected head commit is a tautology, never provenance proof.
    assert "impactJobs[0].head_sha" not in optional_pg_ab
    assert "checkoutCommit.tree.sha" not in optional_pg_ab
    assert "PHYSICAL_STUDY_GREEN_SOURCE=PASS" not in optional_pg_ab
    assert "PHYSICAL_STUDY_GREEN_PR_RUN=FOUND" in optional_pg_ab
    assert "historical_checkout_tree=UNVERIFIED" in optional_pg_ab
    assert "--compiler-owners > automation/reports/physical_owner_ab.json" in optional_pg_ab
    assert "--compiler > automation/reports/physical_coldwarm_ab.json" in optional_pg_ab
    assert "RUSTC_WRAPPER=sccache python3 automation/measure_owner_rebuild.py" in optional_pg_ab
    assert "python3 automation/summarize_owner_build_evidence.py" in optional_pg_ab
    assert '--study "$STUDY" --source-sha "$STUDY_SOURCE_SHA" --report "$report"' in optional_pg_ab
    assert "name: Publish exact four-owner metrics as auditable text" in optional_pg_ab
    assert "inputs.physical_study || 'shared'" in workflow.split("jobs:\n", 1)[0]
    assert "--output automation/reports/pg_v3_harness_physical_ab.json" in optional_pg_ab
    assert "--report automation/reports/pg_v3_harness_physical_ab.json" in optional_pg_ab
    assert "- legacy-worker-split" in workflow
    assert "python3 automation/measure_legacy_worker_split.py" in optional_pg_ab
    assert "--output automation/reports/legacy_worker_split_physical.json" in optional_pg_ab
    assert "automation/reports/legacy_worker_split_physical.json" in optional_pg_ab
    assert "expected_source_sha" in optional_pg_ab
    assert "if: always()" in optional_pg_ab
    assert "rust-pg-physical-ab" not in gate and "rust-pg-physical-ab" not in OWNERS
    for opt_in_probe in ("physical-ab-probe", "physical-ab-coldwarm", "owner-build-probe"):
        assert opt_in_probe not in architecture, "physical experiments must not stretch the required PR gate"
    assert "- physical-study" in workflow
    assert "expected_source_sha:" in workflow and "physical_study:" in workflow
    public_web = workflow.split("  public-web-acceptance:\n", 1)[1].split("  rust-cache-prime:\n", 1)[0]
    assert "- public-web-acceptance" in workflow.split("jobs:\n", 1)[0]
    assert "(github.event_name == 'workflow_dispatch' && inputs.operation == 'public-web-acceptance')" in public_web
    assert "github.event.pull_request.head.repo.full_name == github.repository" in public_web
    assert "github.event.pull_request.base.ref == 'main'" in public_web
    assert "contains(github.event.pull_request.labels.*.name, 'public-web-acceptance')" in public_web
    assert "github.event_name == 'pull_request' && github.sha || inputs.expected_source_sha" in public_web
    assert '["git", "rev-parse", "HEAD^{tree}"]' in public_web
    assert 'pr_head_sha=os.environ["PR_HEAD_SHA"] or None' in public_web
    assert "from run_scoped_cargo_feedback import public_web_acceptance_observations" in public_web
    assert "report = public_web_acceptance_observations(markers)" in public_web
    assert "CI_PUBLIC_WEB_ACCEPTANCE=PASS operations={len(report['public_operations'])} deployed_user_acceptance=false" in public_web
    assert "public-web-acceptance" not in OWNERS
    assert "      - public-web-acceptance\n" not in gate
    assert 'test "$EXPECTED_SOURCE_SHA" = "$GITHUB_SHA"' in public_web
    assert "cargo build --locked --release --no-default-features -p temporal_orchestrator -p temporal_pg_effects --bins" in public_web
    assert "cargo build --locked --release -p temporal_web_fetch -p temporal_seo_steps_pure --bin temporal_web_fetch --bin temporal_seo_steps_pure" in public_web
    assert "LIVE_TEMPORAL_WEB_MONITORING_PROJECTION=PASS one_probe two_metrics exact_sql_receipt independent_child_readback both_replays" in public_web
    assert "if lines.count(projection_proof) != 1:" in public_web
    assert 'report["http_monitoring_projection"]' in public_web
    assert '"independent_gate_a": False' in public_web
    assert "tests::live_native_web_owner_capture_and_raw_registration -- --ignored --exact --nocapture" in public_web
    assert "deployed_user_acceptance=False" in public_web
    assert 'status="passed_public_https_ci"' in public_web
    assert 'public Web acceptance requires exactly one successful native test' in public_web
    assert "CLOUDFLARE_API_TOKEN" not in public_web and "secrets." not in public_web
    # The expensive default-vs-legacy rustc A/B remains a manual exact-green
    # SHA experiment in the ONE workflow, never a mandatory PR job.
    assert "- dag-parent-ab" in workflow
    assert "python3 automation/measure_generic_temporal_rebuild.py" in optional_pg_ab
    assert "automation/reports/generic_parent_rebuild_ab.json" in optional_pg_ab
    release_build_command = "python3 automation/scoped_ci_artifacts.py --full-release-build "
    assert release_build_command + "legacy" in legacy_job
    assert "temporal_orchestrator/legacy-qdrant-v1,temporal_orchestrator/legacy-workflows" in FULL_RELEASE_COMMANDS["legacy"]
    assert release_build_command + "v3" in v3_job and release_build_command + "native-policy" in v3_job
    assert "--features" not in FULL_RELEASE_COMMANDS["v3"]
    # Reuse existing concurrent compiler owners: ONE Cargo invocation builds
    # canonical Worker/Outbox and historical Temporal with shared features;
    # generic DAG+PG runs separately without waiting for a second Cargo pass.
    assert legacy_job.count(release_build_command) == 1
    assert 'legacy-qdrant-v1,legacy-workflows' not in v3_job
    assert legacy_job.index(release_build_command + "legacy") < legacy_job.index(
        '--kind legacy --source-sha "$GITHUB_SHA"'
    ) < legacy_job.index('--kind legacy_qdrant_parent --source-sha "$GITHUB_SHA"')
    assert "CI_TEMPORAL_GENERIC_REPLAY=PASS historical=refused" in v3_job
    assert "CI_TEMPORAL_LEGACY_REPLAY=PASS modes=pure-v3,v4,v5,qdrant-v1" in legacy_job
    assert 'name: rust-e2e-legacy-qdrant-parent-${{ github.sha }}' in legacy_job
    assert 'name: rust-e2e-legacy-qdrant-parent-${{ github.sha }}' not in v3_job
    for historical_replay in (
        "--replay-history", "--replay-effect-history", "--replay-v5-effect-history",
        "--replay-qdrant-effect-history",
    ):
        assert historical_replay in v3_job
        assert historical_replay in legacy_job
    assert 'grep -F \'requires legacy-\'' in v3_job
    assert "grep -F 'read actual Temporal history'" in legacy_job
    assert release_build_command + "qdrant-effects" in qdrant_effects_job
    assert '--kind qdrant_effects --source-sha "$GITHUB_SHA"' in qdrant_effects_job
    for block in (truth_compiler, pg_compiler, outbox_compiler, legacy_job, v3_job, qdrant_effects_job):
        assert "uses: actions/cache/restore@v4" in block
        assert "SCCACHE_GHA_RW_MODE: READ_ONLY" in block
        assert "uses: actions/upload-artifact@v7" in block
        assert "cargo test --workspace --locked" not in block

    runner_names = (
        "rust-graph-e2e", "rust-qdrant-e2e", "rust-qdrant-temporal-e2e",
        "rust-qdrant-temporal-legacy-e2e", "rust-pg-app-e2e",
        "rust-temporal-legacy-e2e", "rust-temporal-v3-e2e",
        "rust-pg-e2e", "rust-pg-local-e2e", "rust-outbox-e2e", "rust-truth-e2e",
    )
    runner_following = (*runner_names[1:], "product-truth")
    runner_blocks = {
        name: job_block(name, following)
        for name, following in zip(runner_names, runner_following)
    }
    assert set(runner_blocks) == set(E2E_RUNNER_PARTITIONS)
    required_bundles = {
        "rust-graph-e2e": ("rust-e2e-graph-harness", "graph_harness"),
        "rust-qdrant-e2e": ("rust-e2e-qdrant-harness", "qdrant_harness"),
        "rust-qdrant-temporal-e2e": ("rust-e2e-qdrant-temporal-harness", "qdrant_temporal_harness"),
        "rust-qdrant-temporal-legacy-e2e": ("rust-e2e-qdrant-temporal-harness", "qdrant_temporal_harness"),
        "rust-pg-app-e2e": ("rust-e2e-pg-app-harness", "pg_app_harness"),
        "rust-temporal-legacy-e2e": ("rust-e2e-temporal-harness", "temporal_harness"),
        "rust-temporal-v3-e2e": ("rust-e2e-temporal-harness", "temporal_harness"),
        "rust-pg-e2e": ("rust-e2e-pg-harness", "pg_harness"),
        "rust-pg-local-e2e": ("rust-e2e-pg-harness", "pg_harness"),
        "rust-outbox-e2e": ("rust-e2e-outbox-harness", "outbox_harness"),
        "rust-truth-e2e": ("rust-e2e-truth-harness", "harness"),
    }
    for owner, (compiler, kind) in required_bundles.items():
        runner = runner_blocks[owner]
        assert f"name: {owner} (${{{{ matrix.shard }}}})" in runner
        assert f"needs.{compiler}.result == 'success'" in runner
        assert f"name: {compiler}-${{{{ github.sha }}}}" in runner
        if owner == "rust-qdrant-temporal-legacy-e2e":
            assert f'for kind in {kind} qdrant_effects legacy_qdrant_parent; do' in runner
            assert '--kind "$kind" --source-sha "$GITHUB_SHA"' in runner
        else:
            assert f'--kind {kind} --source-sha "$GITHUB_SHA"' in runner
        assert "name: ci-owner-impact" in runner
        assert "--execute-precompiled-e2e --e2e-shard '${{ matrix.shard }}'" in runner
        assert "fail-fast: false" in runner
        assert "continue-on-error:" not in runner
        if owner not in {"rust-pg-e2e", "rust-outbox-e2e"}:
            assert "--suite-job auto" in runner
    for owner in ("rust-graph-e2e", "rust-qdrant-e2e", "rust-pg-app-e2e"):
        runner = runner_blocks[owner]
        assert "rust-e2e-legacy-" not in runner and "rust-e2e-v3-" not in runner
        assert "rust-e2e-truth-harness" not in runner
    pg_app_runner = runner_blocks["rust-pg-app-e2e"]
    assert "needs.rust-e2e-effect-owners.result == 'success'" in pg_app_runner
    assert "needs.architecture-and-rust" not in pg_app_runner
    assert "needs.rust-e2e-pure-owners" not in pg_app_runner
    assert "name: rust-e2e-one-step-request-issuer-${{ github.sha }}" in pg_app_runner
    assert '--kind one_step_request_issuer --source-sha "$GITHUB_SHA"' in pg_app_runner
    for owner, worker in (
        ("rust-temporal-legacy-e2e", "legacy"),
        ("rust-outbox-e2e", "legacy"),
        ("rust-truth-e2e", "legacy"),
    ):
        runner = runner_blocks[owner]
        assert f'--kind {worker} --source-sha "$GITHUB_SHA"' in runner
        assert f"name: rust-e2e-{worker}-${{{{ github.sha }}}}" in runner
    assert '--kind v3 --source-sha "$GITHUB_SHA"' in runner_blocks["rust-pg-e2e"]
    for historical_runner in ("rust-temporal-v3-e2e", "rust-pg-e2e"):
        runner = runner_blocks[historical_runner]
        assert "needs.rust-e2e-legacy-binaries.result == 'success'" in runner
        assert 'name: rust-e2e-legacy-qdrant-parent-${{ github.sha }}' in runner
        assert '--kind legacy_qdrant_parent --source-sha "$GITHUB_SHA"' in runner
    pure_runner = runner_blocks["rust-temporal-v3-e2e"]
    assert 'name: rust-e2e-v3-${{ github.sha }}' not in pure_runner
    assert '--kind v3 --source-sha "$GITHUB_SHA"' not in pure_runner
    assert 'name: rust-e2e-v3-${{ github.sha }}' in runner_blocks["rust-pg-e2e"]
    qdrant_runner = runner_blocks["rust-qdrant-temporal-e2e"]
    assert (
        "needs: [impact, rust-e2e-pure-owners, rust-e2e-effect-owners, rust-e2e-qdrant-temporal-harness, "
        "rust-e2e-qdrant-effects-binaries, rust-e2e-v3-binaries]"
    ) in qdrant_runner
    assert "needs.rust-e2e-qdrant-effects-binaries.result == 'success'" in qdrant_runner
    assert "needs.rust-e2e-v3-binaries.result == 'success'" in qdrant_runner
    assert "rust-e2e-legacy-binaries" not in qdrant_runner
    assert (
        '- uses: actions/setup-node@v7\n'
        "        if: matrix.shard == 'temporal_grant_composition'\n"
        '        with:\n'
        '          node-version: "26"'
    ) in qdrant_runner
    legacy_qdrant_runner = runner_blocks["rust-qdrant-temporal-legacy-e2e"]
    assert (
        "needs: [impact, rust-e2e-qdrant-temporal-harness, "
        "rust-e2e-qdrant-effects-binaries, rust-e2e-legacy-binaries]"
    ) in legacy_qdrant_runner
    assert "needs.rust-e2e-legacy-binaries.result == 'success'" in legacy_qdrant_runner
    assert "needs.rust-e2e-v3-binaries" not in legacy_qdrant_runner
    assert "architecture-and-rust" not in legacy_qdrant_runner
    assert "needs.rust-e2e-qdrant-effects-binaries.result == 'success'" in legacy_qdrant_runner
    # A Qdrant/Temporal runner used to fetch all seven independent artifact
    # bundles even when one live shard uses only two. GitHub artifact download
    # stalls then dominated the PR critical path. Every shard must continue
    # installing the exact source-bound binaries it actually executes.
    mandatory_shards = (
        "temporal_mixed_v6", "temporal_mixed_v7",
        "temporal_mixed_v2", "temporal_dataforseo", "temporal_acquisition", "temporal_grant_composition",
        "temporal_seo_steps", "temporal_truth", "temporal_semantic",
    )
    assert E2E_RUNNER_PARTITIONS["rust-qdrant-temporal-e2e"] == mandatory_shards
    assert E2E_RUNNER_PARTITIONS["rust-qdrant-temporal-legacy-e2e"] == ("temporal_qdrant",)
    download_gates = {
        "qdrant-effects": 'contains(fromJSON(\'["temporal_mixed_v6","temporal_mixed_v7","temporal_mixed_v2"]\'), matrix.shard)',
        "dataforseo-effects": "matrix.shard == 'temporal_dataforseo'",
        "acquisition-pure": 'contains(fromJSON(\'["temporal_acquisition","temporal_grant_composition","temporal_semantic"]\'), matrix.shard)',
        "acquisition-source-issuer": 'contains(fromJSON(\'["temporal_acquisition","temporal_grant_composition"]\'), matrix.shard)',
        "one-step-request-issuer": "matrix.shard == 'temporal_grant_composition'",
        "seo-steps-pure": 'contains(fromJSON(\'["temporal_seo_steps","temporal_grant_composition"]\'), matrix.shard)',
        "truth-pure": 'contains(fromJSON(\'["temporal_truth","temporal_grant_composition"]\'), matrix.shard)',
        "semantic-pure": 'contains(fromJSON(\'["temporal_semantic","temporal_grant_composition"]\'), matrix.shard)',
    }
    assert (
        "- uses: actions/download-artifact@v7\n"
        "        with:\n"
        "          name: rust-e2e-v3-${{ github.sha }}"
    ) in qdrant_runner
    for artifact, condition in download_gates.items():
        assert (
            f"- uses: actions/download-artifact@v7\n"
            f"        if: {condition}\n"
            f"        with:\n"
            f"          name: rust-e2e-{artifact}-${{{{ github.sha }}}}"
        ) in qdrant_runner, artifact
    # Each physical runtime producer has a disjoint Cargo package set.
    pure_owner_job = scoped_job("rust-e2e-pure-owners")
    effect_owner_job = scoped_job("rust-e2e-effect-owners")
    pure_build = release_build_command + "pure"
    effect_build = release_build_command + "effect"
    assert pure_build in pure_owner_job and effect_build in effect_owner_job
    assert FULL_RELEASE_COMMANDS["pure"] == tuple(
        "cargo build --locked --release -p temporal_acquisition_pure -p temporal_seo_steps_pure -p temporal_truth_pure -p temporal_semantic_pure --bins".split()
    )
    assert FULL_RELEASE_COMMANDS["effect"] == tuple(
        "cargo build --locked --release -p temporal_dataforseo -p temporal_editorial_provider -p temporal_web_fetch -p temporal_knowledge_vector -p temporal_graph_owner -p acquisition_source_issuer -p one_step_request_issuer -p gsc_sync --bins".split()
    )
    for producer in (pure_owner_job, effect_owner_job, v3_job, legacy_job, qdrant_effects_job):
        assert f"image: rust:{version}-slim-trixie" in producer
        assert 'test "$VERSION_CODENAME" = trixie' in producer
        assert 'git config --global --add safe.directory "$GITHUB_WORKSPACE"' in producer
        assert 'test "$(git rev-parse HEAD)" = "$GITHUB_SHA"' in producer
        assert 'test "$CI_PLAN_SHA" = "$GITHUB_SHA"' in producer
        assert "safe.directory '*'" not in producer
        assert producer.index('git config --global --add safe.directory "$GITHUB_WORKSPACE"') < producer.index(release_build_command)
        for line in producer.splitlines():
            if "rust_ci_artifacts.py pack " in line or "--preflight-export " in line:
                assert "--build-profile release" in line, line
        assert release_build_command in producer
        assert "target/debug/" not in producer
        assert "cargo build --locked --release" not in producer
    assert pure_owner_job.count(release_build_command) == 1
    assert effect_owner_job.count(release_build_command) == 1
    assert "cargo build --locked" not in architecture
    assert "acquisition_source_issuer" not in FULL_RELEASE_COMMANDS["pure"]
    assert "one_step_request_issuer" not in FULL_RELEASE_COMMANDS["pure"]
    assert "temporal_acquisition_pure" not in FULL_RELEASE_COMMANDS["effect"]
    assert "needs.architecture-and-rust" not in qdrant_runner
    for name in ("rust-e2e-pure-owners", "rust-e2e-effect-owners"):
        assert f"needs.{name}.result == 'success'" in qdrant_runner
        assert f"needs.{name}.result == 'success'" in runner_blocks["rust-pg-e2e"]
    for job, bundles in (
        (pure_owner_job, (("acquisition_pure", "acquisition-pure"),
                         ("seo_steps_pure", "seo-steps-pure"), ("truth_pure", "truth-pure"),
                         ("semantic_pure", "semantic-pure"))),
        (effect_owner_job, (("dataforseo_effects", "dataforseo-effects"),
                           ("editorial_provider", "editorial-provider"),
                           ("google_owner", "google-owner"),
                           ("knowledge_vector", "knowledge-vector"), ("graph_owner", "graph-owner"),
                           ("web_owner", "web-owner"),
                           ("acquisition_source_issuer", "acquisition-source-issuer"),
                           ("one_step_request_issuer", "one-step-request-issuer"))),
    ):
        assert "test \"$CI_PLAN_SHA\" = \"$GITHUB_SHA\"" in job
        assert "SCCACHE_GHA_RW_MODE: READ_ONLY" in job
        assert "uses: actions/cache/restore@v4" in job
        for kind, artifact in bundles:
            assert f'--kind {kind} --source-sha "$GITHUB_SHA"' in job
            assert f'name: rust-e2e-{artifact}-${{{{ github.sha }}}}' in job
            assert f'--kind {kind} --source-sha "$GITHUB_SHA"' not in architecture
    assert '--kind dataforseo_effects --source-sha "$GITHUB_SHA"' not in v3_job
    assert 'name: rust-e2e-dataforseo-effects-${{ github.sha }}' not in v3_job
    expected_installs = (
        "temporal_mixed_v6|temporal_mixed_v7|temporal_mixed_v2) kinds=(qdrant_effects v3)",
        "temporal_dataforseo) kinds=(v3 dataforseo_effects)",
        "temporal_acquisition) kinds=(v3 acquisition_pure acquisition_source_issuer)",
        "temporal_grant_composition) kinds=(v3 acquisition_pure acquisition_source_issuer one_step_request_issuer seo_steps_pure truth_pure semantic_pure)",
        "temporal_seo_steps) kinds=(v3 seo_steps_pure)",
        "temporal_truth) kinds=(v3 truth_pure)",
        "temporal_semantic) kinds=(v3 acquisition_pure semantic_pure)",
    )
    for entry in expected_installs:
        assert entry in qdrant_runner, entry
    assert '*) echo "Unknown mandatory Temporal shard" >&2; exit 1' in qdrant_runner
    assert 'for kind in "${kinds[@]}"; do' in qdrant_runner
    assert '--kind "$kind" --source-sha "$GITHUB_SHA"' in qdrant_runner
    assert qdrant_runner.count('python3 automation/rust_ci_artifacts.py install') == 2
    for bundle in ("qdrant-temporal-harness", "qdrant-effects", "legacy-qdrant-parent"):
        assert f'name: rust-e2e-{bundle}-${{{{ github.sha }}}}' in legacy_qdrant_runner
    assert 'for kind in qdrant_temporal_harness qdrant_effects legacy_qdrant_parent; do' in legacy_qdrant_runner
    assert '--kind "$kind" --source-sha "$GITHUB_SHA"' in legacy_qdrant_runner
    assert 'sudo install -d -o root -g root -m 0755 /etc/alegria' in legacy_qdrant_runner
    assert "name: Prove live Temporal history and durable PostgreSQL/Qdrant receipt" in legacy_qdrant_runner
    assert 'name: rust-e2e-qdrant-effects-${{ github.sha }}' not in runner_blocks['rust-qdrant-e2e']
    local_pg = runner_blocks["rust-pg-local-e2e"]
    assert "needs: [impact, rust-e2e-pg-harness, rust-e2e-v3-binaries]" in local_pg
    assert "needs.rust-e2e-v3-binaries.result == 'success'" in local_pg
    assert "rust-e2e-legacy" not in local_pg
    assert "rust-e2e-pure-owners" not in local_pg
    assert "rust-e2e-effect-owners" not in local_pg
    assert '--kind v3 --source-sha "$GITHUB_SHA"' in local_pg
    assert "if: matrix.shard" not in local_pg
    # PG effect shards execute a real native operator CLI: all PG shards must
    # authenticate and install the independently compiled PG V3 binary, never
    # silently run with only the test executable or rebuild on the runner.
    pg_runner = runner_blocks["rust-pg-e2e"]
    assert pg_runner.count("name: rust-e2e-v3-${{ github.sha }}") == 1
    assert pg_runner.count('--kind v3 --source-sha "$GITHUB_SHA"') == 1
    # The reviewed PG-to-Acquisition composition also installs the same
    # independently compiled Acquisition artifact for effect shards only.
    # Publishing uses the existing exact-source runtime executable, only
    # on the effect shards. Authenticate its bundle before any native owner test.
    assert pg_runner.count("python3 automation/rust_ci_artifacts.py install") == 13
    assert pg_runner.count('name: rust-e2e-dataforseo-effects-${{ github.sha }}') == 1
    assert pg_runner.count('--kind dataforseo_effects --source-sha "$GITHUB_SHA"') == 1
    assert pg_runner.count('name: rust-e2e-seo-steps-pure-${{ github.sha }}') == 1
    assert pg_runner.count('--kind seo_steps_pure --source-sha "$GITHUB_SHA"') == 1
    author_step = "      - name: Authenticate exact independent planning owner\n"
    assert pg_runner.count(author_step) == 1
    author_install = pg_runner.split(author_step, 1)[1].split("\n      - name:", 1)[0]
    assert "        if: matrix.shard == 'pg_effect_cms_planning' || matrix.shard == 'pg_effect_site_plan' || matrix.shard == 'pg_effect_site_workspace' || matrix.shard == 'pg_effect_sources'" in author_install
    assert '--kind seo_steps_pure --source-sha "$GITHUB_SHA"' in author_install
    assert pg_runner.index(author_step) < pg_runner.index("name: Execute exact selected PG V3 effect and pure-DAG shard")
    assert pg_runner.count('--kind browser_adapter_test --source-sha "$GITHUB_SHA"') == 1
    assert 'name: rust-browser-adapter-test-${{ github.sha }}' not in legacy_job
    assert 'name: rust-browser-adapter-test-${{ github.sha }}' in verify
    assert 'name: rust-browser-adapter-test-${{ github.sha }}' in pg_runner
    assert "needs.verify.result == 'success'" in pg_runner
    assert "--browser-artifact-dir automation/reports/rust-ci-artifacts/browser_adapter_test" in verify
    workspace_tests = (ROOT / "automation" / "run_workspace_tests.py").read_text(encoding="utf-8")
    assert 'measurement = run_cargo(command, cwd=WORKSPACE)' in workspace_tests
    assert 'precompiled_verify_executable(measurement, package="infrastructure")' in workspace_tests
    assert 'package("browser_adapter_test", os.environ["GITHUB_SHA"]' in workspace_tests
    assert '["cargo", "test", "--locked", "-p", "infrastructure", "--lib", "--no-run"]' not in legacy_job
    assert pg_runner.count('name: rust-e2e-legacy-${{ github.sha }}') == 1
    assert pg_runner.count('--kind legacy --source-sha "$GITHUB_SHA"') == 1
    # The browser-only test artifact reuses the full crate compiler output,
    # authenticated and executed only on the Chromium-provisioned shard.
    # The independent authoring owner is also needed only in CMS/planning.
    # All ten shared native runtime/harness installs remain unconditional.
    browser_step = "      - name: Provision exact Playwright browser for native QA observation\n"
    assert pg_runner.count(browser_step) == 1
    browser_provision = pg_runner.split(browser_step, 1)[1].split("\n      - name:", 1)[0]
    # Astro is installed only for the existing CMS/planning/browser shard.
    astro_node = '      - uses: actions/setup-node@v7\n        if: matrix.shard == \'pg_effect_cms_planning\' || matrix.shard == \'pg_effect_site_plan\' || matrix.shard == \'pg_effect_site_workspace\'\n        with:\n          node-version: "26"\n'
    astro_step = "      - name: Provision exact Astro builder for native preview acceptance\n"
    assert pg_runner.count(astro_node) == 1
    assert pg_runner.count(astro_step) == 1
    astro_install = pg_runner.split(astro_step, 1)[1].split("\n      - name:", 1)[0]
    assert "        if: matrix.shard == 'pg_effect_cms_planning' || matrix.shard == 'pg_effect_site_plan' || matrix.shard == 'pg_effect_site_workspace'" in astro_install
    assert "run: bash automation/provision_ci_astro.sh" in astro_install
    astro_install = (ROOT / "automation/provision_ci_astro.sh").read_text(encoding="utf-8")
    assert "npm ci --prefix infra/cloudflare/seo-static/astro --no-audit --no-fund" in astro_install
    assert 'ALEGRIA_ASTRO_NODE=$(command -v node)' in astro_install
    assert 'ALEGRIA_ASTRO_ENTRYPOINT=$GITHUB_WORKSPACE/infra/cloudflare/seo-static/astro/build.mjs' in astro_install
    assert pg_runner.index(astro_node) < pg_runner.index(astro_step) < pg_runner.index(browser_step)
    assert pg_runner.count("if: matrix.shard") == 8
    assert pg_runner.count("if: matrix.shard == 'pg_effect_cms_planning' || matrix.shard == 'pg_effect_site_plan' || matrix.shard == 'pg_effect_site_workspace'\n") == 2
    assert pg_runner.count("if: matrix.shard == 'pg_effect_cms_planning' || matrix.shard == 'pg_effect_site_workspace'\n") == 2
    assert pg_runner.count("if: matrix.shard == 'pg_effect_cms_planning' || matrix.shard == 'pg_effect_site_plan' || matrix.shard == 'pg_effect_site_workspace' || matrix.shard == 'pg_effect_sources'\n") == 2
    assert pg_runner.count("if: matrix.shard == 'pg_effect_site_workspace'\n") == 2
    redirect_step = "      - name: Execute exact Rust CDP redirected stylesheet test\n"
    assert pg_runner.count(redirect_step) == 1
    redirect_test = pg_runner.split(redirect_step, 1)[1].split("\n      - name:", 1)[0]
    assert "        if: matrix.shard == 'pg_effect_site_workspace'" in redirect_test
    assert "bash automation/check_ci_browser_adapter.sh" in redirect_test
    redirect_test = (ROOT / "automation/check_ci_browser_adapter.sh").read_text(encoding="utf-8")
    assert "--ignored --exact --nocapture" in redirect_test
    assert "native_cdp_render_replays_redirected_css_at_final_url" in redirect_test
    assert "CI_RUST_BROWSER_REDIRECT_RENDER=PASS" in redirect_test
    assert "CI_RUST_BROWSER_ISOLATED_MEASUREMENT=PASS" in redirect_test
    assert "CI_RUST_BROWSER_DYNAMIC_METRICS=PASS" in redirect_test
    assert "CI_RUST_BROWSER_MEDIATED_SCRIPT=PASS" in redirect_test
    assert "CI_RUST_BROWSER_PROCESS_PROFILES=PASS" in redirect_test
    for script in ("automation/provision_ci_astro.sh", "automation/provision_ci_browser.sh", "automation/check_ci_browser_adapter.sh"):
        assert scoped_e2e.count("run: bash " + script) == 1
        step = scoped_e2e.split("run: bash " + script, 1)[0].rsplit("      - name:", 1)[1]
        condition = (
            "matrix.suite == 'pg_effect_site_workspace'"
            if script.endswith("check_ci_browser_adapter.sh")
            else "matrix.suite == 'pg_effect_cms_planning' || matrix.suite == 'pg_effect_site_workspace'"
            if script.endswith("provision_ci_browser.sh")
            else "matrix.suite == 'pg_effect_cms_planning' || matrix.suite == 'pg_effect_site_plan' || matrix.suite == 'pg_effect_site_workspace'"
        )
        assert "if: " + condition in step
        assert scoped_e2e.index("run: bash " + script) < scoped_e2e.index("name: Execute exact selected scoped native E2E suite")
    # A same-repository opt-in must execute in either physical CI partition.
    # No public access in unrelated suites, ordinary PRs or fork PRs.
    for job, axis in ((pg_runner, "shard"), (scoped_e2e, "suite")):
        browser_opt_in = next(line.strip() for line in job.splitlines()
                              if line.strip().startswith("ALEGRIA_CI_PUBLIC_BROWSER_ACCEPTANCE:"))
        assert "github.event.pull_request.head.repo.full_name == github.repository" in browser_opt_in
        assert "github.event.pull_request.base.ref == 'main'" in browser_opt_in
        assert "contains(github.event.pull_request.labels.*.name, 'public-browser-acceptance')" in browser_opt_in
        assert f"matrix.{axis} == 'pg_effect_cms_planning'" in browser_opt_in
    assert pg_runner.index(browser_step) < pg_runner.index(redirect_step)
    assert pg_runner.index(redirect_step) < pg_runner.index("name: Execute exact selected PG V3 effect and pure-DAG shard")
    assert "        if: matrix.shard == 'pg_effect_cms_planning' || matrix.shard == 'pg_effect_site_workspace'" in browser_provision
    assert "pg_effect_site_plan" not in browser_provision
    assert "run: bash automation/provision_ci_browser.sh" in browser_provision
    browser_provision = (ROOT / "automation/provision_ci_browser.sh").read_text(encoding="utf-8")
    assert 'devDependencies["playwright-core"]' in browser_provision
    assert '"playwright@$version"' in browser_provision
    assert "PLAYWRIGHT_DRIVER_VERSION:" not in workflow
    assert 'node "$cli" install-deps --dry-run chromium' in browser_provision
    # Limit the privileged system installation to Ubuntu's own repositories.
    # The normal dry-run still checks for upgrades after the temporary scope.
    install_scope = browser_provision.split('test "$rc" -eq 1', 1)[1].split('timed deps_recheck', 1)[0]
    assert 'sudo mktemp /etc/apt/apt.conf.d/99alegria-browser-XXXXXXXX' in install_scope
    assert 'Dir::Etc::sourcelist "/etc/apt/sources.list.d/ubuntu.sources";' in install_scope
    assert 'Dir::Etc::sourceparts "-";' in install_scope
    assert install_scope.index('sudo unlink -- "$browser_apt_conf"') < install_scope.index('sudo tee') < install_scope.index('timed deps_install')
    assert install_scope.strip().startswith("(") and install_scope.strip().endswith(")")
    assert 'timed deps_install timeout --kill-after=5s 180s node "$cli" install-deps chromium' in browser_provision
    assert 'timed deps_recheck timeout --kill-after=5s 20s node "$cli" install-deps --dry-run chromium' in browser_provision
    assert "PY_MISSING" not in browser_provision
    assert "--no-upgrade" not in browser_provision
    assert "apt-get install" not in browser_provision
    assert 'node "$cli" install chromium' in browser_provision
    assert 'install --with-deps' not in browser_provision
    assert 'CI_BROWSER_PHASE_BEGIN=' in browser_provision
    assert 'CI_BROWSER_PHASE_END=' in browser_provision
    assert 'test "$(node "$cli" --version)" = "Version $version"' in browser_provision
    assert 'timeout --kill-after=5s' in browser_provision
    browser_cache_key = "qa-playwright-v2-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('infra/cloudflare/seo-static/package.json', 'automation/provision_ci_browser.sh') }}"
    for job in (pg_runner, scoped_e2e):
        restore = job.index("name: Restore exact Playwright downloads")
        provision = job.index("name: Provision exact Playwright browser")
        assert restore < provision
        restore_step = job[restore:provision]
        axis = "shard" if job is pg_runner else "suite"
        browser_condition = f"if: matrix.{axis} == 'pg_effect_cms_planning' || matrix.{axis} == 'pg_effect_site_workspace'"
        assert browser_condition in restore_step
        assert "pg_effect_site_plan" not in restore_step
        assert "uses: actions/cache/restore@v4" in restore_step
        assert "qa-chromium" in restore_step and "qa-playwright-npm/_cacache" in restore_step
        assert browser_cache_key in restore_step
        assert "restore-keys:" not in restore_step
        provision_step = job[provision:].split("\n      - ", 1)[0]
        assert browser_condition in provision_step
        assert "pg_effect_site_plan" not in provision_step
        assert "timeout-minutes: 5" in provision_step
        assert "--downloads-only" not in provision_step
        assert "Save verified Playwright downloads" not in job
    lookup = prime.index("name: Check shared Playwright download cache")
    download = prime.index("name: Download exact Playwright cache objects")
    save = prime.index("name: Save shared Playwright download cache")
    assert lookup < download < save
    lookup_step = prime[lookup:].split("\n      - ", 1)[0]
    download_step = prime[download:].split("\n      - ", 1)[0]
    save_step = prime[save:].split("\n      - ", 1)[0]
    assert "lookup-only: true" in lookup_step
    assert "uses: actions/cache/restore@v4" in lookup_step
    assert "uses: actions/cache/save@v4" in save_step
    for step in (lookup_step, save_step):
        assert browser_cache_key in step
        assert "qa-chromium" in step and "qa-playwright-npm/_cacache" in step
        assert "restore-keys:" not in step
    for step in (download_step, save_step):
        assert "steps.main_qa_browser_cache.outputs.cache-hit != 'true'" in step
    assert "run: bash automation/provision_ci_browser.sh --downloads-only" in download_step
    assert workflow.count("provision_ci_browser.sh --downloads-only") == 1
    assert workflow.count(browser_cache_key) == 4
    downloads_end = browser_provision.index("CI_BROWSER_DOWNLOADS_ONLY=PASS")
    assert downloads_end < browser_provision.index("sudo install -d")
    assert "exit 0" in browser_provision[downloads_end:browser_provision.index("sudo install -d")]
    assert "PLAYWRIGHT_NODE_EXE=" in browser_provision and "PLAYWRIGHT_CLI_JS=" in browser_provision
    assert "PLAYWRIGHT_BROWSERS_PATH=/usr/lib/alegria-ci-chromium" in browser_provision
    assert "sudo chown -R root:root /usr/lib/alegria-ci-chromium" in browser_provision
    assert "sudo chmod -R go-w /usr/lib/alegria-ci-chromium" in browser_provision
    assert "CI_BROWSER_PROTECTED_PATH=PASS" in browser_provision
    assert "metadata.st_uid == 0" in browser_provision
    assert "not metadata.st_mode & 0o022" in browser_provision
    assert "not stat.S_ISLNK(metadata.st_mode)" in browser_provision
    assert "sudo apparmor_parser -r" in browser_provision
    assert "flags=(enforce)" in browser_provision and "userns," in browser_provision
    assert "flags=(default_allow)" not in browser_provision
    assert "flags=(unconfined)" not in browser_provision
    assert "network unix," in browser_provision and "network netlink," in browser_provision
    assert "/** mrwklix," in browser_provision
    assert "CI_BROWSER_OS_PROFILE=" in browser_provision
    assert "assert sys.argv[1] in label.removesuffix" in browser_provision
    for family in ("inet", "inet6", "packet"):
        assert f"audit deny network {family}," in browser_provision
    assert "CI_BROWSER_OS_IP_SOCKET_DENIAL=PASS" in browser_provision
    assert "CI_BROWSER_OS_CONFINED_JS_PROBE=PASS" in browser_provision
    assert "label.endsWith(' (enforce)')" in browser_provision
    assert "assert.equal(connections, 0)" in browser_provision
    assert "chromiumSandbox:true" in browser_provision
    assert "CI_BROWSER_SANDBOX_PREFLIGHT=PASS" in browser_provision
    assert "sysctl -w" not in browser_provision
    assert "apparmor_restrict_unprivileged_userns=0" not in browser_provision
    assert "chromiumSandbox:false" not in browser_provision
    assert "--no-sandbox" not in "\n".join(
        line for line in browser_provision.splitlines() if not line.lstrip().startswith("#")
    )
    assert pg_runner.index(browser_step) < pg_runner.index("name: Execute exact selected PG V3 effect and pure-DAG shard")
    assert "name: Authenticate existing exact-source Publishing runtime executable" in pg_runner
    assert pg_runner.index("name: Authenticate existing exact-source Publishing runtime executable") < pg_runner.index("name: Execute exact selected PG V3 effect and pure-DAG shard")
    assert pg_runner.count('name: rust-e2e-google-owner-${{ github.sha }}') == 1
    assert pg_runner.count('--kind google_owner --source-sha "$GITHUB_SHA"') == 1
    assert '--kind google_owner --source-sha "$GITHUB_SHA"' in effect_owner_job
    assert pg_runner.count('name: rust-e2e-editorial-provider-${{ github.sha }}') == 1
    assert pg_runner.count('--kind editorial_provider --source-sha "$GITHUB_SHA"') == 1
    assert '--kind editorial_provider --source-sha "$GITHUB_SHA"' in effect_owner_job
    assert pg_runner.count('name: rust-e2e-knowledge-vector-${{ github.sha }}') == 1
    assert pg_runner.count('--kind knowledge_vector --source-sha "$GITHUB_SHA"') == 1
    assert '--kind knowledge_vector --source-sha "$GITHUB_SHA"' in effect_owner_job
    assert pg_runner.count('name: rust-e2e-graph-owner-${{ github.sha }}') == 1
    assert pg_runner.count('--kind graph_owner --source-sha "$GITHUB_SHA"') == 1
    assert '--kind graph_owner --source-sha "$GITHUB_SHA"' in effect_owner_job
    assert pg_runner.count('name: rust-e2e-web-owner-${{ github.sha }}') == 1
    assert pg_runner.count('--kind web_owner --source-sha "$GITHUB_SHA"') == 1
    assert '--kind web_owner --source-sha "$GITHUB_SHA"' in effect_owner_job
    assert pg_runner.count('name: rust-e2e-acquisition-pure-${{ github.sha }}') == 1
    assert pg_runner.count('--kind acquisition_pure --source-sha "$GITHUB_SHA"') == 1
    assert "name: Authenticate exact Acquisition executable for PG Truth composition" in pg_runner
    assert "E2E_RUNNER_PARTITIONS" in workflow
    for name in ("graph", "qdrant", "qdrant_temporal", "pg_app", "temporal_legacy", "temporal_v3", "pg", "pg_local", "outbox", "truth"):
        assert f"{name}_e2e_shards" in workflow
    assert E2E_ARCH_SHARDS and E2E_VERIFY_SHARDS
    assert len(set(E2E_ARCH_SHARDS) | set(E2E_VERIFY_SHARDS)) == len(E2E_ARCH_SHARDS) + len(E2E_VERIFY_SHARDS)
    assert E2E_PG_SHARDS == ("pg_temporal", *PG_EFFECT_SHARDS)
    assert set(E2E_OUTBOX_SHARDS) == {"outbox"}
    assert set().union(*(set(shards) for shards in E2E_RUNNER_PARTITIONS.values())) == set(E2E_ARCH_SHARDS) | set(E2E_VERIFY_SHARDS)
    assert "if any(not routes[owner] for owner in routes if owner != 'rust-truth-e2e')" in workflow
    assert "truth_required = 'rust-truth-e2e' in selected" in workflow
    assert "if truth_required != bool(routes['rust-truth-e2e']):" in workflow
    assert "CI_IMPACT=FAIL conditional Truth certification owner mismatch" in workflow
    assert 'if "truth_certification" not in suites:' in (ROOT / "automation/ci_impact.py").read_text(encoding="utf-8")
    assert '"rust-e2e-truth-harness"' in gate
    assert '"rust-e2e-qdrant-harness"' in gate
    assert '"rust-e2e-qdrant-temporal-harness"' in gate
    assert '"rust-e2e-qdrant-effects-binaries"' in gate
    assert 'matrix_owners = {owner: set(shards) for owner, shards in E2E_RUNNER_PARTITIONS.items()}' in gate
    # GitHub reports an unexpanded matrix placeholder for a skipped job.
    # Permit only that exact display name and only when the job was skipped;
    # keep the literal split to avoid evaluating a matrix in the gate job.
    assert "{owner + ' ($' + '{{ matrix.shard }})'}" in gate
    assert "require(set(expanded.values()) == {'skipped'}," in gate
    assert "did not pass all selected E2E shards" in gate
    assert "      - name: Checkout exact CI plan owner registry\n" in gate
    checkout = gate.split("      - name: Checkout exact CI plan owner registry\n", 1)[1].split("      - name:", 1)[0]
    assert "uses: actions/checkout@v7" in checkout and "ref: ${{ github.sha }}" in checkout
    assert "if: github.event_name == 'pull_request'" not in checkout
    assert "--execute-precompiled-e2e" not in architecture
    assert "--execute-precompiled-e2e" not in verify
    # Architecture's real Temporal and graph container suites must not compete
    # on the same runner: CI #492 proved no speed gain and a 40s startup delay.
    assert "--parallel-architecture-e2e" not in architecture
    assert 'python3 automation/run_scoped_cargo_feedback.py --report automation/reports/ci_impact.json --scoped-check-only' in architecture
    # Only the existing trusted push/main cache writer may explicitly grant writes.
    assert workflow.count("cache-mode: write") == 1
    assert prime.startswith("    cache-mode: write\n")
    assert "github.event_name == 'push' && github.ref == 'refs/heads/main'" in prime
    assert "cargo test -p integration_harness --features e2e" not in architecture
    assert "  rust-contract-smokes:\n" not in workflow
    assert "cargo metadata --format-version 1 --no-deps --locked" not in verify
    assert "SCCACHE_GHA_RW_MODE: READ_ONLY" in verify
    assert "      RUSTC_WRAPPER: sccache\n" not in verify.split("    steps:\n", 1)[0]
    assert "uses: actions/cache@v4" not in verify
    assert "uses: actions/cache/save" not in verify
    assert verify.count("uses: actions/cache/restore@v4") == 1
    assert "cargo test --workspace --locked" not in verify
    assert verify.count("python3 automation/run_workspace_tests.py --group crates") == 1
    services = scoped_job("rust-workspace-services")
    assert "needs: impact" in services
    assert "needs.impact.outputs.cargo_scope == 'full'" in services
    assert services.count("python3 automation/run_workspace_tests.py --group services") == 1
    assert "test \"$CI_PLAN_SHA\" = \"$GITHUB_SHA\"" in services
    assert "SCCACHE_GHA_RW_MODE: READ_ONLY" in services
    assert "cargo-timings-workspace-services" in services
    assert "id: services_sccache" in services
    assert "install -d -o root -g root -m 0700 /var/lib/alegria-ci-private" in services
    assert "ALEGRIA_TEST_PRIVATE_ROOT: /var/lib/alegria-ci-private" in services
    assert services.count("if: always() && steps.services_sccache.outcome == 'success'") == 2
    assert "cargo-timings-workspace-crates" in verify
    assert cargo_step_failures(workflow) == []
    # Negative fixtures must isolate the real Cargo step, never accept an
    # unrelated SQLX_OFFLINE setting or a test job selected for narrow changes.
    for owner, label in (
        ("architecture-and-rust", "Changed Rust crates and dependent consumers"),
        ("verify", "Workspace crate tests and both mandatory policy phases"),
        ("rust-workspace-services", "Run exact selected workspace service tests"),
    ):
        marker = f"      - name: {label}\n"
        before, tail = workflow.split(marker, 1)
        step, separator, after = tail.partition("\n      - ")
        assert '          SQLX_OFFLINE: "true"' in step
        broken = before + marker + step.replace(
            '          SQLX_OFFLINE: "true"', '          SQLX_OFFLINE: "false"', 1
        ) + separator + after
        assert f"SQLX_OFFLINE not enabled in Rust step: {label}" in cargo_step_failures(broken)
        assert f"missing or duplicate Rust owner step: {label}" in cargo_step_failures(
            workflow.replace(marker, marker.replace(label, "Wrong compiler step"), 1)
        )
    broken_scope = workflow.replace(services, services.replace(
        "needs.impact.outputs.cargo_scope == 'full'",
        "needs.impact.outputs.cargo_scope != 'full'", 1
    ), 1)
    assert "incorrect Cargo scope or selection for Rust owner: rust-workspace-services" in cargo_step_failures(broken_scope)
    assert "cargo test --workspace --locked" not in architecture
    assert verify.count("bash automation/install_ci_native_tools.sh ripgrep protoc") == 1
    assert "bash automation/install_ci_native_tools.sh protoc" not in verify
    for step_name in ("Fast source contracts and policy", "Fast integration and consistency checks"):
        step = verify.split(f"      - name: {step_name}\n", 1)[1].split("\n      - name:", 1)[0]
        assert "if: needs.impact.outputs.cargo_scope != 'full'" in step
    for step_name in (
        "Pin Rust for full workspace tests",
        "Reuse trusted main Rust compiler objects for full workspace tests",
        "Authorize full-scope Rust cache reads",
        "Restore shared Cargo dependency sources without a second writer",
        "Workspace crate tests and both mandatory policy phases",
    ):
        step = verify.split(f"      - name: {step_name}\n", 1)[1].split("\n      - name:", 1)[0]
        assert "        if: needs.impact.outputs.cargo_scope == 'full'" in step, step_name
        if step_name == "Workspace crate tests and both mandatory policy phases":
            assert "          RUSTC_WRAPPER: sccache\n" in step
            assert "bash automation/measure_ci_phase.sh contracts bash automation/ci_fast_verify.sh contracts" in step
            assert "bash automation/measure_ci_phase.sh integration bash automation/ci_fast_verify.sh integration" in step
            assert 'policy_result=0' in step and 'rust_result=0' in step
            assert 'wait "$policy_pid" || policy_result=$?' in step
            assert 'wait "$rust_pid" || rust_result=$?' in step
            assert 'if [[ "$policy_result" -ne 0 || "$rust_result" -ne 0 ]]' in step
    step = verify.split("      - name: Classify full-scope Rust cache failures\n", 1)[1].split("\n      - name:", 1)[0]
    assert "        if: always() && needs.impact.outputs.cargo_scope == 'full' && steps.verify_sccache.outcome == 'success'" in step
    assert '--stats "$directory/stats.json"' in step
    assert 'bash automation/run_ci_rust_container.sh "$GITHUB_WORKSPACE" "$RUNNER_TEMP/verify-rust"' in verify
    assert "python3 automation/check_crawler_invariants.py" in fast
    assert "python3 automation/check_module_boundaries.py" not in architecture
    for phase, owner in (("contracts", verify), ("product", product), ("integration", verify)):
        invocation = f"bash automation/measure_ci_phase.sh {phase} bash automation/ci_fast_verify.sh {phase}"
        # Full-scope source policies overlap the Rust workspace compilation;
        # narrow scopes retain their own source-only steps. Both paths execute
        # the *same* phase once, never skip it.
        assert workflow.count(invocation) == (1 if phase == "product" else 2), phase
        assert invocation in owner
        assert f"  {phase})" in fast
        assert f'"$PHASE" == "{phase}"' in legacy
    for block in (product, verify):
        assert "bash automation/run_truth_certification_gate.sh" not in block
        assert "python3 automation/smoke_manual_llm_queue.py" not in block
        assert "bash automation/ci_verify.sh" not in block

    # Deep acceptance is available explicitly, with real Rust-backed checks,
    # all 16 Truth fixtures and Temporal/manual E2E. It must never start
    # automatically when a PR is marked Ready or synchronized: exact-head
    # scoped suites already run in the required `ci` workflow.
    assert "    if: github.event_name == 'workflow_dispatch' && inputs.operation == 'comprehensive'\n" in deep
    assert "  pull_request:\n" not in deep
    assert "types: [ready_for_review" not in workflow
    assert "github.event.pull_request.draft == false" not in workflow
    assert "ref: ${{ github.sha }}" in deep
    assert "bash automation/ci_verify.sh all" in deep
    assert "cargo test --workspace --locked" in deep
    assert "cargo test -p integration_harness --features e2e" in deep
    assert "--lib cms_revision_" in deep
    assert "--lib published_page_review_requires_exact_pending_revision_and_active_workflow" not in deep
    assert "--lib cms_publish_keeps_verified_links_structured_without_duplicate_body_sections" not in deep
    assert "bash automation/run_truth_certification_gate.sh" in legacy
    assert "python3 automation/smoke_manual_llm_queue.py" in legacy

    # Main-only compiler warm-up runs after an accepted main CI gate, never on
    # a PR or manual deep dispatch, and skips ordinary Rust body changes.
    # Only changed compiler/dependency inputs justify a new cache warm-up.
    for forbidden in ("  pull_request_target:\n", "  workflow_run:\n"):
        assert forbidden not in workflow
    assert "    needs: [gate, select-image]\n" in prime
    assert "    if: ${{ !cancelled() && github.event_name == 'push' && github.ref == 'refs/heads/main' && needs.gate.result == 'success' && needs.select-image.result == 'success' }}" in prime
    assert "main_cache_prime_required(changed)" in selection_script
    assert "python3 automation/check_expert_core_activation_contract.py" in fast
    for paths, expected in (
        (["docs/ci-fast-path.md"], False),
        ([".github/workflows/ci.yml"], False),
        (["app/rust/crates/integration_harness/src/tests/manual_llm_temporal_tests.rs"], False),
        (["app/rust/crates/integration_harness/src/tests/manual_llm_temporal_tests.rs",
          "app/rust/crates/seo_domain/src/cms_revision.rs"], False),
        (["app/rust/crates/integration_harness/src/containers.rs"], False),
        (["app/rust/crates/seo_domain/Cargo.toml"], True),
        (["automation/report_sccache_failures.py"], False),
        (["automation/run_main_cache_prime.py"], False),
        (["app/rust/Cargo.lock"], True),
        (["rust-toolchain.toml"], True),
    ):
        assert main_cache_prime_required(paths) == expected, paths
    assert "MAIN_CACHE_PRIME=" in prime
    assert "MAIN_CACHE_PRIME=SKIPPED" in prime
    assert prime.count("if: needs.select-image.outputs.cache_prime_required == 'true'") >= 6
    assert "if: always() && needs.select-image.outputs.cache_prime_required == 'true'" in prime
    assert "SCCACHE_GHA_RW_MODE: READ_WRITE" in prime
    assert 'CARGO_BUILD_JOBS: "2"' in prime
    cache_prime_source = (ROOT / "automation/run_main_cache_prime.py").read_text(encoding="utf-8")
    assert 'if not main_cache_prime_required(report["changed_paths"]):' in cache_prime_source
    assert 'python3 /cache-reporter.py --log "$SCCACHE_ERROR_LOG" --require-writer' in cache_prime_source
    assert 'measurements.append(run_cargo(command, cwd=WORKSPACE))' in cache_prime_source
    assert '"--log", os.environ["SCCACHE_ERROR_LOG"], "--require-writer"' in cache_prime_source
    assert "SCCACHE_LOG: sccache::server=debug" in prime
    compiler_prime = prime.split("name: Pin stable Rust toolchain", 1)[1]
    assert "runner.temp" not in compiler_prime
    assert "SCCACHE_GHA_ENABLED: \"on\"" in prime
    assert "version: \"v0.16.0\"" in prime
    assert "python3 automation/ci_impact.py" not in prime
    assert '--report automation/reports/worker_image_impact.json' in prime
    assert 'python3 automation/run_main_cache_prime.py \\' in prime
    assert '--base-sha "$(git rev-parse HEAD^1)"' in prime
    assert '--source-sha "$SOURCE_SHA"' in prime
    assert "cargo check --locked --package integration_harness" not in prime
    assert "cargo test --locked --package integration_harness --no-run" not in prime
    assert "cargo test -p integration_harness --features e2e --lib --no-run --locked" not in prime
    assert "cargo build --locked -p temporal_worker -p outbox_worker" not in prime
    assert "core.exportVariable('ACTIONS_RUNTIME_TOKEN', token)" in prime
    assert "--prepare-release-dependencies" in prime
    assert 'bash automation/run_ci_rust_container.sh "$scratch/dependency-skeleton" "$scratch/diagnostics"' in prime
    assert "MAIN_NATIVE_RELEASE_DEPENDENCIES=COMPILED_NO_PRODUCT_ARTIFACT" in prime
    assert "uses: actions/upload-artifact" not in prime
    assert workflow.count("SCCACHE_GHA_RW_MODE: READ_WRITE") == 1
    assert "cache-mode: write" in prime
    assert "const mode = process.env.ACTIONS_CACHE_MODE;" in prime
    assert "mode !== 'write'" in prime
    assert "core.exportVariable('ACTIONS_CACHE_MODE', mode);" in prime
    assert prime.count('--stats "$directory/stats.json" --require-writer') == 2
    assert prime.count("bash automation/run_ci_rust_container.sh") == 2
    launcher = (ROOT / "automation/run_ci_rust_container.sh").read_text(encoding="utf-8")
    assert '"rust:$version-slim-trixie"' in launcher
    assert '--volume "$source_dir:$native_workspace"' in launcher
    assert "--env ACTIONS_CACHE_SERVICE_V2 --env ACTIONS_CACHE_MODE" in launcher
    assert 'test "$VERSION_CODENAME" = trixie' in launcher
    assert 'sccache --show-stats --stats-format=json > /diagnostics/stats.json' in launcher
    assert '--log /diagnostics/sccache.log --probe' in launcher
    assert '$GITHUB_REF" != refs/heads/main' in launcher
    assert "READ_WRITE" in launcher and "READ_ONLY" in launcher

    # Only safe aggregates may leave the disposable sccache daemon log.
    classified = summarize([
        "sccache Error executing cache write: 429 Too Many Requests token=private-secret",
        "sccache Cache write error: 403 Forbidden url=https://private.example.test",
        "sccache Error executing cache write: Cannot write to read-only storage",
        "sccache Cache write error: unexpected backend failure token=private-secret",
        "sccache request succeeded token=private-secret",
    ])
    assert classified == {"write_failure_log_lines": 4, "classes": {
        "rate_limited_429": 1, "forbidden_403": 1, "read_only_skip": 1, "unclassified": 1,
    }}
    assert "private-secret" not in str(classified)


if __name__ == "__main__":
    check()
    print("FAST_CI_AND_OPT_IN_DEEP_CONTRACT=PASS")
