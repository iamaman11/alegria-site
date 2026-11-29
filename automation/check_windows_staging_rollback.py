#!/usr/bin/env python3
"""Guard the Windows staging rollback contract before a physical deployment.

This is a source-boundary regression: the real Docker image and file hashes
are additionally checked by windows_staging.ps1 on the Windows machine.
"""
from pathlib import Path
import re


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "infra/local/windows_staging.ps1"
COMPOSE = ROOT / "docker-compose.yml"


def check(script: str) -> None:
    required = [
        "if ($oldSha -eq $Commit)",
        "if ($activeCount -ne '0')",
        "run-reconcile",
        "-Stage 'Temporal terminal-run reconciliation' -TimeoutSeconds 90",
        "WHERE status NOT IN ('done','failed');",
        "if ($EnvFile)",
        "if ($Service -ne 'temporal-worker')",
        'throw "ROLLBACK_IMAGE_MISSING:',
        "Invoke-StagingDocker -Arguments @('image','tag',$oldImage,$rollbackTag)",
        "Invoke-StagingDocker -Arguments @('image','inspect',$rollbackTag,'--format','{{.Id}}')",
        "-Stage 'rollback guard: verified image absent'",
        "$rollbackImage = Invoke-StagingDocker -Arguments @('image','inspect',$rollbackTag",
        "-ExpectedImage $rollbackImage",
        "$observed.Image -ne $newImage -and $observed.Image -ne $rollbackImage",
        ". (Join-Path $PSScriptRoot 'windows_staging_image.ps1')",
        "& gh run download $imageRunId -R $repo -n $artifactName -D $artifactDir",
        "$_.workflowName -eq 'ci' -and $_.headSha -eq $Commit",
        "$jobsJson = & gh run view ([string]$run.databaseId) -R $repo --json jobs",
        "$_.name -eq $packageJob -and $_.conclusion -eq 'success'",
        "'package-outbox'",
        "throw \"Worker image NO-GO: no successful $packageJob job in ci",
        "Read-Staging-Verified-Worker-Image -ArtifactDirectory $artifactDir -ExpectedSha $Commit",
        "& gh attestation verify $artifact.Archive -R $repo",
        "--signer-workflow \"$repo/.github/workflows/ci.yml\" --deny-self-hosted-runners --format json",
        "Assert-Exit 'verify signed GitHub Worker provenance'",
        "throw 'GitHub Worker archive has no valid signed provenance'",
        "Invoke-StagingDocker -Arguments @('image','load','--input',$artifact.Archive)",
        "if ($loadedId -cne $artifact.ImageId)",
        "Invoke-StagingDocker -Arguments @('image','tag',$artifact.ImageId,$latestTag)",
        "function Invoke-Compose-Recreate-Start",
        "'up','--no-start','--no-deps','--no-build','--pull','never',$Service",
        "-Arguments @('--context','desktop-linux','start',$target)",
        "if ($start.timed_out -or $null -eq $start.exit_code) { return -2 }",
        "if ($startExit -eq -2)",
        "foreach ($line in [System.IO.File]::ReadLines($EnvFile))",
        "if ($key -ne 'WORKER_BUILD_ID')",
        "Remove-Item -LiteralPath ('Env:' + $key) -ErrorAction SilentlyContinue",
        "$startExit = Invoke-Compose-Recreate-Start -ComposeArgs $newArgs",
        "Invoke-StagingDocker -Arguments @('image','tag',$rollbackTag,$latestTag)",
        "$rollbackExit = Invoke-Compose-Recreate-Start -ComposeArgs $previousArgs",
        ". (Join-Path $PSScriptRoot 'windows_staging_reconcile.ps1')",
        "function Test-Docker-Engine-Ready",
        "function Read-Worker-Observed",
        "function Wait-Worker-Reconciliation",
        "$decision = Wait-Worker-Reconciliation -StartExit $startExit",
        "Test-Staging-Readback -Observed $observed",
        "Resolve-Staging-Decision -EngineReady $true",
        "if ($decision -eq 'DEPLOYED_AFTER_START_ERROR')",
        'Write-Output "DEPLOYED_RECOVERED=$Service',
        "if ($decision -eq 'ENGINE_UNAVAILABLE')",
        "if ($decision -eq 'OLD_RUNNING')",
        "if ($null -ne $observed -and $observed.State -eq 'running')",
        "throw 'RECOVERY_REQUIRED: unverified running container",
        'throw "DEPLOY_REJECTED_ROLLED_BACK:',
        "if ($rollbackDecision -eq 'OLD_RUNNING')",
        "Rollback build identity does not match previous container; refuse recreate",
        "$env:WORKER_BUILD_ID = $oldBuildId",
        "$rollbackConfig = (Invoke-StagingDocker -Arguments (@($previousArgs) + @('config','--format','json'))",
        "$env:WORKER_BUILD_ID = $previousBuildEnvironment",
        "function Invoke-StagingDocker",
        "Invoke-BoundedSiteArchitectProcess -Executable $script:docker",
        "@('--context','desktop-linux') + $Arguments",
        "TIMEOUT_UNKNOWN_EFFECT: $Stage",
    ]
    for snippet in required:
        assert snippet in script, f"missing safety check: {snippet}"
    recovery = script.index('throw "ROLLBACK_IMAGE_MISSING:')
    preserve = script.index("Invoke-StagingDocker -Arguments @('image','tag',$oldImage,$rollbackTag)")
    guard = script.index("-Stage 'rollback guard: verified image absent'")
    candidate_selection = script.index("$latestTag = $project + '-' + $Service + ':latest'")
    recreate = script.index("$startExit = Invoke-Compose-Recreate-Start -ComposeArgs $newArgs")
    rollback_image = script.index("$rollbackImage = Invoke-StagingDocker -Arguments @('image','inspect',$rollbackTag")
    assert recovery < preserve < rollback_image < guard < candidate_selection < recreate
    assert not re.search(r"(?m)^\s*& \$docker .*\bbuild\s+--quiet\b", script)
    assert not re.search(r"(?m)^\s*[^#\n]*&\s*\$docker\b", script), "unbounded Docker invocation"
    artifact_branch = script[candidate_selection:script.index("$newImage = Invoke-StagingDocker -Arguments @('image','inspect',$latestTag")]
    assert "& $docker @newArgs build --quiet $Service" not in artifact_branch, (
        "Neither Worker candidate may compile on Windows"
    )
    assert "-Service $Service" in artifact_branch, "Worker archive owner must be explicit"
    assert "'alegria-outbox:ci'" in artifact_branch, "Outbox must use its signed CI image"
    assert artifact_branch.index("Read-Staging-Verified-Worker-Image") < artifact_branch.index(
        "& gh attestation verify $artifact.Archive -R $repo"
    ) < artifact_branch.index("Assert-Exit 'verify signed GitHub Worker provenance'") < artifact_branch.index(
        "Invoke-StagingDocker -Arguments @('image','load','--input',$artifact.Archive)"
    ) < artifact_branch.index("Invoke-StagingDocker -Arguments @('image','tag',$artifact.ImageId,$latestTag)")
    assert "Invoke-StagingDocker -Arguments @('exec','alegria_temporal_worker','/usr/local/bin/temporal_starter'" in script
    assert " @newArgs run --rm --no-deps" not in script, (
        "terminal-run reconciliation must reuse the running worker, not a temporary Compose run"
    )
    reconcile = script.index("-Stage 'Temporal terminal-run reconciliation'")
    active_guard = script.index("if ($activeCount -ne '0')")
    assert candidate_selection < reconcile < active_guard < recreate, (
        "verify Temporal terminal state using the candidate CLI before replacing a worker"
    )
    readback = script.index("$decision = Wait-Worker-Reconciliation -StartExit $startExit")
    rollback_tag = script.index("Invoke-StagingDocker -Arguments @('image','tag',$rollbackTag,$latestTag)")
    assert recreate < readback < rollback_tag, (
        "inspect exact candidate after a Docker start error BEFORE changing rollback tags"
    )
    restored_identity = script.index("$env:WORKER_BUILD_ID = $oldBuildId")
    checked_identity = script.index("Rollback build identity does not match previous container")
    rollback_up = script.index("$rollbackExit = Invoke-Compose-Recreate-Start -ComposeArgs $previousArgs")
    assert rollback_tag < restored_identity < checked_identity < rollback_up, (
        "restore old build identity and verify config before attempting rollback"
    )
    assert "Assert-Exit \"start $Service\"" not in script, (
        "start exit status must be reconciled against real container identity"
    )
    assert "Assert-Exit 'restore previous worker'" not in script, (
        "a failed rollback start must be read back, not assumed"
    )
    assert "up -d --no-deps --no-build --force-recreate" not in script, (
        "Windows staging must not repeat Compose's observed Starting hang"
    )
    assert script.count("Invoke-Compose-Recreate-Start -ComposeArgs $newArgs") == 1
    assert script.count("Invoke-Compose-Recreate-Start -ComposeArgs $previousArgs") == 1
    assert "Candidate build did not produce a distinct" not in script, (
        "operator-only commits may legitimately rebuild to the same Docker image ID"
    )
    assert "Remove-Item -LiteralPath $artifactDir -Force -Recurse" in script
    assert "RETRIEVAL_CAPABILITY_REQUIRED" not in script  # no bypass of publication gates
    workflow = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
    assert "  push:\n    branches: [main]" in workflow, (
        "canonical main must run single CI automatically for exact-SHA staging CI"
    )
    assert "$acceptedRuns = @($runs | Where-Object {" in script
    assert "name: CI" in workflow and "if: always()" in workflow
    assert "  select-image:\n" in workflow and "  package:\n" in workflow
    assert not (ROOT / ".github" / "workflows" / "worker-image.yml").exists()
    assert not (ROOT / ".github" / "workflows" / "quality-gate.yml").exists()
    assert not (ROOT / ".github" / "workflows" / "automation-verify.yml").exists()
    assert script.index("if ($oldSha -eq $Commit)") > script.index("effective Compose config")
    assert "Test-Staging-EnvironmentMatches -Expected $expectedEnvironment -Actual $oldEnv" in script
    assert "Environment = @($info.Config.Env)" in script
    assert "-ExpectedEnvironment $expectedEnvironment" in script
    assert "-ExpectedEnvironment $oldEnvironment" in script
    assert "Rollback environment differs from previous worker" in script
    assert "$rollbackProcessEnvironment" in script


def main() -> None:
    source = SCRIPT.read_text(encoding="utf-8")
    check(source)
    # Native restart on Docker Desktop boot; never restart one-shot jobs.
    compose = COMPOSE.read_text(encoding='utf-8')
    parts = re.split(r'(?m)^  ([a-z][a-z0-9-]*):\s*$', compose)
    services = dict(zip(parts[1::2], parts[2::2]))
    for name in ('postgres', 'postgres-temporal', 'pgbouncer', 'neo4j',
                 'qdrant', 'temporal-server', 'temporal-worker', 'outbox-worker'):
        assert re.search(r'(?m)^    restart: unless-stopped\s*$', services[name]), name
        assert services[name].count('\n    restart: ') == 1, f'duplicate restart in {name}'
    for name in ('temporal-schema', 'temporal-namespace'):
        assert re.search(r'(?m)^    restart: "no"\s*$', services[name]), name
        assert services[name].count('\n    restart: ') == 1, f'duplicate restart in {name}'

    # Negative mutation cases must fail closed, not silently pass.
    for fragment in (
        "Invoke-StagingDocker -Arguments @('image','inspect',$rollbackTag,'--format','{{.Id}}')",
        "$rollbackExit = Invoke-Compose-Recreate-Start -ComposeArgs $previousArgs",
        "$decision = Wait-Worker-Reconciliation -StartExit $startExit",
        "if ($decision -eq 'ENGINE_UNAVAILABLE')",
        "if ($decision -eq 'DEPLOYED_AFTER_START_ERROR')",
        "$rollbackImage = Invoke-StagingDocker -Arguments @('image','inspect',$rollbackTag",
        "if ($startExit -eq -2)",
        "WHERE status NOT IN ('done','failed');",
        "$jobsJson = & gh run view ([string]$run.databaseId) -R $repo --json jobs",
        "$_.name -eq $packageJob -and $_.conclusion -eq 'success'",
        "--signer-workflow \"$repo/.github/workflows/ci.yml\"",
        "Remove-Item -LiteralPath ('Env:' + $key) -ErrorAction SilentlyContinue",
    ):
        mutated = source.replace(fragment, "", 1)
        try:
            check(mutated)
        except AssertionError:
            pass
        else:
            raise AssertionError(f"mutation did not fail: {fragment}")
    print("WINDOWS_STAGING_ROLLBACK=PASS")


if __name__ == "__main__":
    main()
