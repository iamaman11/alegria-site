#requires -Version 7.0
# Native Windows release lifecycle contract: offline, no Docker or secrets.
$ErrorActionPreference = 'Stop'
$scriptPath = Join-Path $PSScriptRoot '../infra/local/windows_stack.ps1'
$tokens = $null
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile(
    $scriptPath, [ref]$tokens, [ref]$errors)
if ($errors.Count -ne 0 -or -not $ast) {
    throw "Windows lifecycle script PowerShell parsing failed: $($errors -join '; ')"
}
$source = [System.IO.File]::ReadAllText($scriptPath)
$actions = @('Status', 'Doctor', 'Plan', 'Install', 'Update', 'Remove')
foreach ($action in $actions) {
    if ($source -cnotmatch "'${action}'") { throw "Missing lifecycle action: $action" }
}
$required = @('--no-build', '--pull', 'never', 'Read-Staging-Verified-Worker-Image',
    "'attestation','verify'", 'docker', 'ReplaceOldContainers', 'BackupDirectory',
    'Assert-Previous-Volumes', 'Verify-Running-Stack',
    'Apply-Fresh-Business-Migrations', 'ALEGRIA_SCHEMA_BASELINE_MIGRATION',
    'Ensure-Pinned-Base-Images')
foreach ($token in $required) {
    if (-not $source.Contains($token)) { throw "Lifecycle safety contract absent: $token" }
}
$directCalls = @($ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.CommandAst] -and
    $node.Extent.Text -match '^\s*(?:&\s*)?(?:\$docker|\$gh|\$git|docker|gh|git)(?:\.exe)?\s'
}, $true))
if ($directCalls.Count) { throw 'Stack lifecycle must bound every direct Docker, Git and GitHub CLI call' }
$withoutBlockComments = [regex]::Replace($source, '(?s)<#.*?#>', '')
$program = ($withoutBlockComments -split "`n" | Where-Object { $_ -notmatch '^\s*#' }) -join "`n"
if ($program -match '(?m)\b(?:docker|\$docker)\s+(?:build|compose\s+build)\b' -or
    $program -match '(?m)\bdown\s+-v\b' -or
    $program -match '(?m)\bvolume\s+(?:rm|prune)\b') {
    throw 'Windows lifecycle must never build locally or delete persistent volumes'
}
# Update delegates into windows_staging.ps1, which must obey the same rule.
# This guards against reintroducing the legacy Windows rebuild fallback.
$stagingPath = Join-Path $PSScriptRoot '../infra/local/windows_staging.ps1'
$stagingTokens = $null
$stagingErrors = $null
$stagingAst = [System.Management.Automation.Language.Parser]::ParseFile(
    $stagingPath, [ref]$stagingTokens, [ref]$stagingErrors)
if ($stagingErrors.Count -ne 0 -or -not $stagingAst) {
    throw "Staging PowerShell parsing failed: $($stagingErrors -join '; ')"
}
$dockerCommands = @($stagingAst.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.CommandAst] -and
    $node.Extent.Text -match '(?m)^\s*&\s*\$docker\b'
}, $true))
foreach ($command in $dockerCommands) {
    if ($command.Extent.Text -match '(?m)\sbuild(?:\s|$)') {
        throw 'Staging must never compile Docker images on Windows'
    }
}
if (-not ([System.IO.File]::ReadAllText($stagingPath)).Contains('ROLLBACK_IMAGE_MISSING')) {
    throw 'Staging must fail closed when the original GitHub image is missing'
}
Write-Output 'WINDOWS_STACK_LIFECYCLE_CONTRACT=PASS'

# Run the real plan and journal functions against deterministic Docker fixtures.
foreach ($name in 'Get-StackUpdatePlan','Save-StackJournal') {
    $definition = $ast.Find({param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $name
    }, $true)
    . ([scriptblock]::Create($definition.Extent.Text))
}
function Invoke-StackDocker { return $script:fixtureConfiguration }
function Get-StackWorkerState([string]$Service) {
    return [ordered]@{ service=$Service; id=$script:fixtureContainer; image='image'; state='running' }
}
$fixture = New-TemporaryFile
try {
    $promotionCompose = $EnvFile = $fixture.FullName
    $journalPath = $fixture.FullName
    $targetPipe = 'fixture-pipe'
    $Project = 'fixture-project'
    $installerSha = 'fixture-checkout'
    $Commit = 'fixture-release'
    $script:promotionComposeArgs = @('compose')
    $script:fixtureConfiguration = '{"key":"fixture-private-value"}'
    $script:fixtureContainer = 'original-container'
    $first = Get-StackUpdatePlan
    if ($first.plan_id -cne (Get-StackUpdatePlan).plan_id -or (ConvertTo-Json $first -Depth 8).Contains('fixture-private-value')) {
        throw 'Plans must be deterministic and omit effective environment'
    }
    $script:fixtureContainer = 'replacement-container'
    if ($first.plan_id -ceq (Get-StackUpdatePlan).plan_id) { throw 'Worker replacement must invalidate the plan' }
    $script:fixtureContainer = 'original-container'
    $script:fixtureConfiguration = '{}'
    if ($first.plan_id -ceq (Get-StackUpdatePlan).plan_id) { throw 'Configuration drift must invalidate the plan' }
    Save-StackJournal @{ status='in_progress'; stage='outbox-worker' }
    Save-StackJournal @{ status='recovery_required'; stage='outbox-worker' }
    if ((Get-Content -LiteralPath $journalPath -Raw | ConvertFrom-Json).status -cne 'recovery_required') {
        throw 'Journal must survive and report unknown effect'
    }
} finally {
    Remove-Item -LiteralPath $fixture.FullName
}
Write-Output 'WINDOWS_STACK_PLAN_CONTRACT=PASS'

$workerReady = $ast.Find({param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Wait-StackWorkerReady'
}, $true)
& {
    . ([scriptblock]::Create($workerReady.Extent.Text))
    $states = [Collections.Generic.Queue[hashtable]]::new()
    function Get-StackWorkerState([string]$Service) { $states.Dequeue() }
    $states.Enqueue(@{source='release';state='running';health='starting'})
    $states.Enqueue(@{source='release';state='running';health='healthy'})
    if ((Wait-StackWorkerReady 'outbox-worker' 'release').health -cne 'healthy') {
        throw 'Outbox was not read back after its healthcheck started'
    }
    foreach ($health in @('unhealthy','not_configured')) {
        $states.Enqueue(@{source='release';state='running';health=$health})
        try {
            Wait-StackWorkerReady 'outbox-worker' 'release' | Out-Null
            throw 'Outbox must provide a healthy result'
        } catch {
            if ($_.Exception.Message -cnotmatch "^RECOVERY_REQUIRED: outbox-worker .*health=$health ") { throw }
        }
    }
    $states.Enqueue(@{source='release';state='running';health='starting'})
    try {
        Wait-StackWorkerReady 'outbox-worker' 'release' 0 | Out-Null
        throw 'Outbox readiness deadline must fail closed'
    } catch {
        if ($_.Exception.Message -cnotmatch '^RECOVERY_REQUIRED: outbox-worker .*health=starting ') { throw }
    }
    $states.Enqueue(@{source='release';state='running';health='not_configured'})
    if ((Wait-StackWorkerReady 'temporal-worker' 'release').health -cne 'not_configured') {
        throw 'Temporal without a Docker healthcheck must keep its explicit state'
    }
}
Write-Output 'WINDOWS_STACK_WORKER_HEALTH_CONTRACT=PASS'

$verifyStack = $ast.Find({param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Verify-Running-Stack'
}, $true)
& {
    . ([scriptblock]::Create($verifyStack.Extent.Text))
    $Project = 'fixture-project'
    $running = @('alegria_neo4j','alegria_temporal_worker')
    function Invoke-StackDocker([string[]]$Arguments) {
        $format = $Arguments[-1]
        if ($format -match 'json|\.Log' -or $format -notmatch '\.State\.Status') {
            throw 'Stack readback must project scalar state fields without raw health logs'
        }
        switch ($Arguments[1]) {
            'alegria_neo4j' { 'running|healthy|fixture-project' }
            'alegria_temporal_worker' { 'running|not_configured|fixture-project' }
            default {
                if ($format -notmatch '\.State\.ExitCode') { throw 'One-shot exit code not projected' }
                'exited|0|fixture-project'
            }
        }
    }
    if (@(Verify-Running-Stack).Count -ne 2) { throw 'Unexpected stack readback result' }
}
Write-Output 'WINDOWS_STACK_READBACK_CONTRACT=PASS'

# Offline native Docker CONTROL regression; no Docker daemon, credentials,
# access policies or mutable Windows B state are needed in the CI runner.
$controlPath = Join-Path $PSScriptRoot '../infra/local/windows_site_architect_control.ps1'
$processPath = Join-Path $PSScriptRoot '../infra/local/windows_site_architect_process.ps1'
$planPath = Join-Path $PSScriptRoot '../infra/local/windows_site_architect_plan.ps1'
$imagesPath = Join-Path $PSScriptRoot '../infra/local/windows_site_architect_images.ps1'
foreach ($path in @($controlPath, $processPath, $planPath, $imagesPath,
        (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_transport.ps1'),
        (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_pure_owners.ps1'))) {
    $parseTokens = $null
    $parseErrors = $null
    $parseAst = [System.Management.Automation.Language.Parser]::ParseFile(
        $path, [ref]$parseTokens, [ref]$parseErrors)
    if (-not $parseAst -or $parseErrors.Count -ne 0) {
        throw "Invalid Docker CONTROL PowerShell: $path : $($parseErrors -join '; ')"
    }
}
. $processPath
$pwsh = (Get-Process -Id $PID).Path
$stackNative = $ast.Find({param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Invoke-StackNative'
}, $true)
. ([scriptblock]::Create($stackNative.Extent.Text))
try {
    Invoke-StackNative $pwsh @('-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 10') 'release lookup' 1
    throw 'Stack CLI call was allowed to outlive its deadline'
} catch {
    if ($_.Exception.Message -cnotmatch '^release lookup: timeout \(elapsed_ms=\d+\)$') { throw }
}
$missingImage = Invoke-StackNative $pwsh @('-NoProfile','-NonInteractive','-Command','exit 1') 'inspect fixture' -AllowedExitCodes @(0,1)
if ($missingImage.exit_code -ne 1) { throw 'Stack must preserve allowed nonzero exits for expected absence' }
$ok = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 5 `
    -Arguments @('-NoProfile', '-NonInteractive', '-Command', 'Write-Output "OK WITH SPACE"')
if ($ok.timed_out -or $ok.exit_code -ne 0 -or $ok.stdout.Trim() -cne 'OK WITH SPACE') {
    throw 'Bounded native process did not preserve argv and successful stdout'
}
$failed = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 5 `
    -Arguments @('-NoProfile', '-NonInteractive', '-Command', 'exit 17')
if ($failed.timed_out -or $failed.exit_code -ne 17) {
    throw 'Bounded native process lost a nonzero exit code'
}
$missing = Invoke-BoundedSiteArchitectProcess -Executable 'alegria-absent-executable-do-not-create.exe' `
    -TimeoutSeconds 3 -Arguments @('noop')
if ($missing.timed_out -or $missing.error_kind -cne 'start_failed' -or $null -ne $missing.exit_code) {
    throw 'Bounded native process did not fail closed when the CLI is missing'
}
$stdinFixture = 'CI_ONLY_FAKE_INPUT_NOT_A_CREDENTIAL_7413'
$stdinRead = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 5 `
    -Arguments @('-NoProfile', '-NonInteractive', '-Command',
        '$v=[Console]::In.ReadToEnd();Write-Output ("LEN=" + $v.Length)') `
    -StandardInput $stdinFixture
if ($stdinRead.timed_out -or $stdinRead.exit_code -ne 0 -or
    $stdinRead.stdout.Trim() -cne ('LEN=' + $stdinFixture.Length) -or
    $stdinRead.stdout.Contains($stdinFixture) -or $stdinRead.stderr.Contains($stdinFixture)) {
    throw 'Bounded stdin preflight must transfer bytes without leaking them into outputs or process argv'
}
$stdinHung = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 1 `
    -Arguments @('-NoProfile', '-NonInteractive', '-Command', 'Start-Sleep -Seconds 10') `
    -StandardInput $stdinFixture
if (-not $stdinHung.timed_out -or $stdinHung.error_kind -cne 'timeout' -or
    $null -ne $stdinHung.exit_code -or $stdinHung.elapsed_ms -gt 5000) {
    throw 'Bounded stdin preflight must terminate a hung child without retrying it'
}
$hung = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 1 `
    -Arguments @('-NoProfile', '-NonInteractive', '-Command', 'Start-Sleep -Seconds 10')
if (-not $hung.timed_out -or $hung.error_kind -cne 'timeout' -or $null -ne $hung.exit_code -or
    $hung.elapsed_ms -gt 5000) {
    throw 'Bounded native process failed to stop a hung child without replay'
}
# Regression for inherited pipe handles: a CLI can exit successfully while a
# descendant keeps stdout/stderr open. The helper must bound stream draining,
# not just Process.WaitForExit. No Docker involved; the child self-exits.
$inheritedPipeHold = @'
$start = [System.Diagnostics.ProcessStartInfo]::new((Get-Process -Id $PID).Path)
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
[void]$start.ArgumentList.Add('-NoProfile')
[void]$start.ArgumentList.Add('-NonInteractive')
[void]$start.ArgumentList.Add('-Command')
[void]$start.ArgumentList.Add('Start-Sleep -Seconds 6')
[void][System.Diagnostics.Process]::Start($start)
'@
$pipeHeld = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 1 `
    -Arguments @('-NoProfile', '-NonInteractive', '-Command', $inheritedPipeHold)
if (-not $pipeHeld.timed_out -or $pipeHeld.error_kind -cne 'timeout' -or
    $null -ne $pipeHeld.exit_code -or $pipeHeld.elapsed_ms -gt 5000) {
    throw 'Bounded Docker CLI reader must not hang on stdout/stderr inherited by a child process'
}
# Exercise the actual JSON entrypoint without even creating a fake Docker.exe.
$missingHome = Join-Path ([System.IO.Path]::GetTempPath()) `
    ('alegria-docker-doctor-nonexistent-' + [guid]::NewGuid().ToString('N'))
# A missing physical drive is distinct from a missing directory on an
# existing drive: PowerShell Join-Path would throw before NO_GO reporting.
$usedDriveNames = @((Get-PSDrive -PSProvider FileSystem).Name) + @([IO.DriveInfo]::GetDrives().Name | ForEach-Object { $_.Substring(0,1) })
$missingDriveName = @('Z','Y','X','W','V','U','T','S','R','Q','P','O','N','M','L','K','J','I','H','G','F','E','D','C','B','A') |
    Where-Object { $_ -notin $usedDriveNames } | Select-Object -First 1
if (-not $missingDriveName) { throw 'Regression requires an unused native drive letter' }
$missingDriveHome = "${missingDriveName}:\Alegria"
foreach ($unavailableHome in @($missingHome, $missingDriveHome)) {
    foreach ($action in @('Doctor', 'Status', 'Plan')) {
        $planInvocationArgs = @('-NoProfile', '-NonInteractive', '-File', $controlPath,
            '-Action', $action, '-Format', 'Json', '-HomeOnB', $unavailableHome)
        if ($action -eq 'Plan') { $planInvocationArgs += @('-Commit', ('0' * 40)) }
        $call = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 10 `
            -Arguments $planInvocationArgs
        if ($call.timed_out -or $call.exit_code -ne 2) {
            throw "Docker CONTROL $action must return NO_GO on missing Docker CLI"
        }
        $report = $call.stdout | ConvertFrom-Json
        if ($report.ready_to_start -or $report.action -cne $action.ToLowerInvariant() -or
            $report.status -cnotmatch 'no_go' -or $report.operator_admission -cne 'not_checked') {
            throw "Docker CONTROL $action falsely claims readiness without Docker"
        }
        if ($action -eq 'Doctor' -and ($report.checks[0].result -cne 'cli_missing' -or $report.docker_target)) {
            throw 'Doctor must report missing CLI without querying an unavailable drive'
        }
        if ($action -eq 'Plan' -and $report.safe_to_apply) {
            throw 'Docker CONTROL Plan cannot authorize updates without Docker evidence'
        }
    }
}
$missingSource = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 10 `
    -Arguments @('-NoProfile', '-NonInteractive', '-File', $controlPath,
        '-Action', 'Plan', '-Format', 'Json', '-HomeOnB', $missingHome)
if ($missingSource.timed_out -or $missingSource.exit_code -ne 2) {
    throw 'Docker CONTROL Plan must fail closed without an exact release SHA'
}
$missingPlan = $missingSource.stdout | ConvertFrom-Json
if ($missingPlan.status -cne 'plan_no_go' -or
    $missingPlan.failure -cnotmatch 'requires -Commit' -or $missingPlan.safe_to_apply) {
    throw 'Plan without exact 40-character source may not produce a diff or authorize changes'
}
# An executable-looking Docker path does NOT make the target safe. A Doctor
# request with a Docker environment override must reject it before *any*
# inventory probe. The test's dummy docker.exe contains no runnable code.
$fakeDockerHome = Join-Path ([IO.Path]::GetTempPath()) `
    ('alegria-ci-fake-docker-' + [guid]::NewGuid().ToString('N'))
$fakeDockerFile = Join-Path $fakeDockerHome 'docker/app/resources/bin/docker.exe'
try {
    $null = New-Item -ItemType Directory -Path (Split-Path -Parent $fakeDockerFile) -Force
    [IO.File]::WriteAllText($fakeDockerFile, 'CI sentinel: must not execute a Docker CLI')
    $priorDockerHost = [Environment]::GetEnvironmentVariable('DOCKER_HOST')
    try {
        [Environment]::SetEnvironmentVariable('DOCKER_HOST', 'tcp://foreign-ci-daemon:2375')
        $foreignDoctor = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 10 `
            -Arguments @('-NoProfile', '-NonInteractive', '-File', $controlPath,
                '-Action', 'Doctor', '-Format', 'Json', '-HomeOnB', $fakeDockerHome)
        if ($foreignDoctor.timed_out -or $foreignDoctor.exit_code -ne 2) {
            throw 'Doctor accepted foreign Docker target or failed to report NO_GO'
        }
        $foreignReport = $foreignDoctor.stdout | ConvertFrom-Json
        if ($foreignReport.status -cne 'docker_engine_no_go' -or
            $foreignReport.checks.Count -ne 1 -or
            $foreignReport.checks[0].name -cne 'exact_local_docker_target' -or
            $foreignReport.checks[0].result -cne 'failed' -or
            $foreignReport.target_failure -cnotmatch 'DOCKER_HOST' -or
            $foreignReport.docker_target -or $foreignReport.ready_to_start) {
            throw 'Doctor must refuse non-local Docker environment before engine/containers/volumes'
        }
    } finally {
        [Environment]::SetEnvironmentVariable('DOCKER_HOST', $priorDockerHost)
    }
} finally {
    if (Test-Path -LiteralPath $fakeDockerHome) {
        Remove-Item -LiteralPath $fakeDockerHome -Force -Recurse
    }
}
$controlSource = [System.IO.File]::ReadAllText($controlPath)
foreach ($token in @("'Status'", "'Doctor'", "'Plan'", "ready_to_start = `$false",
        "if (`$outcome -ne 'pass') { break }", "Invoke-BoundedSiteArchitectProcess")) {
    if (-not $controlSource.Contains($token)) { throw "Docker CONTROL guard missing: $token" }
}

# Pure Plan decisions must be testable without a daemon or network. A known
# candidate image/tag is NOT proof of signed GitHub provenance or permission
# to run a Workflow; the planner must report only a deterministic proposal.
. $planPath
$planImage = 'alegria-site-architect-acquisition:' + ('a' * 40)
$planId = 'sha256:' + ('b' * 64)
$planHash = 'c' * 64
$planProject = 'alegria-site-architect-owners'
$planService = 'acquisition'
function New-PlanObservedFixture([hashtable]$Changes) {
    $observed = @{
        present = $true
        image = $planImage
        image_id = $planId
        project = $planProject
        service = $planService
        oneoff = 'False'
        config_hash = $planHash
        state = 'running'
        health = 'healthy'
        confined = $true
    }
    foreach ($key in $Changes.Keys) { $observed[$key] = $Changes[$key] }
    return [PSCustomObject]$observed
}
$decisions = @(
    @{ case = 'unchanged attested image/config'; candidate = $planId; changes = @{}; action = 'no_op'; reason = 'same_image_identity_and_compose_config' },
    @{ case = 'changed image identity'; candidate = ('sha256:' + ('d' * 64)); changes = @{}; action = 'replace'; reason = 'image_or_compose_config_changed' },
    @{ case = 'changed Compose hash'; candidate = $planId; changes = @{config_hash = ('e' * 64)}; action = 'replace'; reason = 'image_or_compose_config_changed' },
    @{ case = 'foreign project'; candidate = $planId; changes = @{project = 'foreign-owner'}; action = 'blocked'; reason = 'foreign_compose_ownership' },
    @{ case = 'foreign service'; candidate = $planId; changes = @{service = 'wrong-service'}; action = 'blocked'; reason = 'foreign_compose_ownership' },
    @{ case = 'spoofed Compose oneoff'; candidate = $planId; changes = @{oneoff = 'True'}; action = 'blocked'; reason = 'compose_oneoff_container_not_managed_service' },
    @{ case = 'missing oneoff contract'; candidate = $planId; changes = @{oneoff = $null}; action = 'blocked'; reason = 'compose_oneoff_container_not_managed_service' },
    @{ case = 'untrusted image absent'; candidate = ''; changes = @{}; action = 'blocked'; reason = 'candidate_image_missing_or_untrusted' },
    @{ case = 'missing managed container'; candidate = $planId; changes = @{present = $false}; action = 'blocked'; reason = 'managed_container_missing' },
    @{ case = 'Created-only failed start'; candidate = $planId; changes = @{state = 'created'}; action = 'blocked'; reason = 'container_state_requires_reconciliation' },
    @{ case = 'legacy no native health'; candidate = $planId; changes = @{health = 'none'}; action = 'blocked'; reason = 'native_healthcheck_not_healthy' },
    @{ case = 'native unhealthy'; candidate = $planId; changes = @{health = 'unhealthy'}; action = 'blocked'; reason = 'current_container_health_unhealthy' },
    @{ case = 'confinement drift'; candidate = $planId; changes = @{confined = $false}; action = 'blocked'; reason = 'container_confinement_mismatch' }
)
foreach ($fixture in $decisions) {
    $actual = Resolve-SiteArchitectPlanDecision -ExpectedImage $planImage `
        -ExpectedProject $planProject -ExpectedService $planService `
        -ExpectedConfigHash $planHash -CandidateId $fixture.candidate `
        -Observed (New-PlanObservedFixture $fixture.changes)
    if ($actual.action -cne $fixture.action -or $actual.reason -cne $fixture.reason) {
        throw "Incorrect read-only Plan outcome for $($fixture.case): $($actual.action)/$($actual.reason)"
    }
}
$dependencyRefresh = Resolve-SiteArchitectPlanDecision -ExpectedImage $planImage `
    -ExpectedProject $planProject -ExpectedService $planService -ExpectedConfigHash $planHash `
    -CandidateId $planId -Observed (New-PlanObservedFixture @{}) -RefreshForDependency
if ($dependencyRefresh.action -cne 'replace' -or
    $dependencyRefresh.reason -cne 'shared_ingress_network_namespace_changes') {
    throw 'Cloudflared must not remain on a stale ingress network namespace after ingress changes'
}
$invalidHash = Resolve-SiteArchitectPlanDecision -ExpectedImage $planImage `
    -ExpectedProject $planProject -ExpectedService $planService -ExpectedConfigHash 'unverified' `
    -CandidateId $planId -Observed (New-PlanObservedFixture @{})
if ($invalidHash.action -cne 'blocked' -or
    $invalidHash.reason -cne 'compose_config_hash_unverified') {
    throw 'Plan must block when native Compose config hash is unverified'
}
$vendorNoHealth = Resolve-SiteArchitectPlanDecision -ExpectedImage 'cloudflare/cloudflared:2026.11.2' `
    -ExpectedProject 'alegria-site-architect-transport' -ExpectedService 'cloudflared' `
    -ExpectedConfigHash $planHash -CandidateId $planId -Observed ([PSCustomObject]@{
        present = $true; image = 'cloudflare/cloudflared:2026.11.2'; image_id = $planId
        project = 'alegria-site-architect-transport'; service = 'cloudflared'
        oneoff = 'False'; config_hash = $planHash; state = 'running'; health = 'none'; confined = $true
    })
if ($vendorNoHealth.action -cne 'no_op') {
    throw 'Unmodified cloudflared vendor image may stay running without fake provider health'
}
# Compose replaces service:signed-ingress with container:<actual ingress ID>
# before labeling cloudflared. A raw source hash differs even immediately
# after Install; only the effective namespace hash may prove a no-op.
$runtimeHash = 'f' * 64
$runtimeCloudflared = [PSCustomObject]@{
    present = $true; image = 'cloudflare/cloudflared:2026.11.2'; image_id = $planId
    project = 'alegria-site-architect-transport'; service = 'cloudflared'
    oneoff = 'False'; config_hash = $runtimeHash; state = 'running'; health = 'none'; confined = $true
}
$runtimeNoOp = Resolve-SiteArchitectPlanDecision -ExpectedImage $runtimeCloudflared.image `
    -ExpectedProject $runtimeCloudflared.project -ExpectedService $runtimeCloudflared.service `
    -ExpectedConfigHash $runtimeHash -CandidateId $planId -Observed $runtimeCloudflared
$rawFalseChange = Resolve-SiteArchitectPlanDecision -ExpectedImage $runtimeCloudflared.image `
    -ExpectedProject $runtimeCloudflared.project -ExpectedService $runtimeCloudflared.service `
    -ExpectedConfigHash $planHash -CandidateId $planId -Observed $runtimeCloudflared
if ($runtimeNoOp.action -cne 'no_op' -or $rawFalseChange.action -cne 'replace') {
    throw 'Cloudflared no-op requires its effective ingress namespace Compose hash'
}
$dockerTargetKeys = @('DOCKER_HOST', 'DOCKER_CONTEXT', 'DOCKER_CONFIG',
    'DOCKER_TLS_VERIFY', 'DOCKER_CERT_PATH')
$previousTargets = @{}
foreach ($key in $dockerTargetKeys) {
    $previousTargets[$key] = [Environment]::GetEnvironmentVariable($key)
    [Environment]::SetEnvironmentVariable($key, $null)
}
try {
    foreach ($key in $dockerTargetKeys) {
        [Environment]::SetEnvironmentVariable($key, 'CI_NONLOCAL_OVERRIDE')
        try {
            Assert-SiteArchitectLocalDockerTarget -Docker 'nonexistent-ci-cli.exe' -TimeoutSeconds 2
            throw "Non-local Docker context override was accepted: $key"
        } catch {
            if ($_.Exception.Message -cnotmatch ("Docker target environment override present: " + $key)) {
                throw "Expected target override NO_GO before any Docker CLI call: $key"
            }
        } finally {
            [Environment]::SetEnvironmentVariable($key, $null)
        }
    }
} finally {
    foreach ($key in $dockerTargetKeys) {
        [Environment]::SetEnvironmentVariable($key, $previousTargets[$key])
    }
}
# Feed deterministic fake read-only context replies into the actual target
# guard to test a foreign default context, pipe and server identity without
# launching docker.exe or reading a real Windows B daemon.
$realPlanDocker = (Get-Command Invoke-SiteArchitectPlanDocker).ScriptBlock
$ciDockerStages = [System.Collections.Generic.List[string]]::new()
try {
    foreach ($key in $dockerTargetKeys) { [Environment]::SetEnvironmentVariable($key, $null) }
    function Invoke-SiteArchitectPlanDocker {
        param([string]$Docker, [string[]]$Arguments, [int]$TimeoutSeconds,
            [string]$Stage, [switch]$AllowMissing)
        $ciDockerStages.Add($Stage)
        return $script:ciDockerReplies[$Stage]
    }
    foreach ($scenario in @(
        @{ case = 'foreign context'; values = @{
            docker_context_name = 'default'
            docker_context_endpoint = 'npipe:////./pipe/dockerDesktopLinuxEngine'
            docker_desktop_linux_identity = 'docker-desktop|linux|Docker Desktop'
        }; expected = 'Docker context must'; probes = 1 },
        @{ case = 'remote endpoint'; values = @{
            docker_context_name = 'desktop-linux'
            docker_context_endpoint = 'tcp://foreign-ci-daemon:2375'
            docker_desktop_linux_identity = 'docker-desktop|linux|Docker Desktop'
        }; expected = 'Docker endpoint is not'; probes = 2 },
        @{ case = 'non-Desktop server'; values = @{
            docker_context_name = 'desktop-linux'
            docker_context_endpoint = 'npipe:////./pipe/dockerDesktopLinuxEngine'
            docker_desktop_linux_identity = 'foreign-daemon|linux|Linux'
        }; expected = 'Docker Engine is not'; probes = 3 }
    )) {
        $script:ciDockerReplies = $scenario.values
        $ciDockerStages.Clear()
        try {
            Assert-SiteArchitectLocalDockerTarget -Docker 'ci-no-docker.exe' -TimeoutSeconds 2
            throw "Docker target guard accepted $($scenario.case)"
        } catch {
            if ($_.Exception.Message -cnotmatch $scenario.expected) {
                throw "Unexpected NO_GO for $($scenario.case): $($_.Exception.Message)"
            }
        }
        if ($ciDockerStages.Count -ne $scenario.probes) {
            throw "Extra Docker inspection after foreign target detected: $($scenario.case)"
        }
    }
} finally {
    Set-Item Function:\Invoke-SiteArchitectPlanDocker -Value $realPlanDocker
    foreach ($key in $dockerTargetKeys) {
        [Environment]::SetEnvironmentVariable($key, $previousTargets[$key])
    }
    Remove-Variable ciDockerReplies -Scope Script -ErrorAction SilentlyContinue
}
# Native Docker Compose v2 treats --hash as a string-valued flag; omitting
# its '*' selector fails on Windows B with "flag needs an argument: --hash".
# Verify the actual argv contract and the exact two-service hash parser.
$realHashPlanDocker = (Get-Command Invoke-SiteArchitectPlanDocker).ScriptBlock
try {
    function Invoke-SiteArchitectPlanDocker {
        param([string]$Docker, [string[]]$Arguments, [int]$TimeoutSeconds,
            [string]$Stage, [string]$StandardInput, [switch]$AllowMissing)
        $script:ciHashArguments = @($Arguments)
        $script:ciHashStdin = $StandardInput
        $script:ciHashPgEnv = [Environment]::GetEnvironmentVariable('SITE_ARCHITECT_PG_IMAGE_SHA')
        if ($PSBoundParameters.ContainsKey('StandardInput')) {
            return "cloudflared $('e' * 64)`nsigned-ingress $('f' * 64)"
        }
        return "acquisition $($script:planHash)`norchestrator $('d' * 64)"
    }
    $hashes = Read-SiteArchitectPlanComposeHashes -Docker 'ci-no-docker.exe' `
        -RepoRoot 'C:\ci-fixture' -Project 'alegria-site-architect-owners' `
        -ComposeFile 'C:\ci-fixture\compose.yml' -TimeoutSeconds 2 `
        -ExpectedServices @('acquisition', 'orchestrator')
    if ($script:ciHashArguments[-2] -cne '--hash' -or
        $script:ciHashArguments[-1] -cne '*' -or $hashes.Count -ne 2 -or
        $hashes.acquisition -cne $planHash -or $hashes.orchestrator -cne ('d' * 64)) {
        throw 'Docker Compose --hash must select all services and return exact per-service SHA256 values'
    }
    $ingressId = '1' * 64
    $transportHashes = Read-SiteArchitectPlanComposeHashes -Docker 'ci-no-docker.exe' `
        -RepoRoot 'C:\ci-fixture' -Project 'alegria-site-architect-transport' `
        -ComposeFile (Join-Path $PSScriptRoot '../infra/site_architect/compose.transport-pilot.yml') `
        -TimeoutSeconds 2 -ExpectedServices @('signed-ingress', 'cloudflared') `
        -IngressNetworkNamespaceId $ingressId
    if ($script:ciHashArguments[-5] -cne '-f' -or
        $script:ciHashArguments[-4] -cne '-' -or
        $script:ciHashArguments[-2] -cne '--hash' -or
        $script:ciHashArguments[-1] -cne '*' -or
        $script:ciHashStdin -cnotmatch [regex]::Escape('network_mode: "container:' + $ingressId + '"') -or
        $script:ciHashStdin.Contains('network_mode: "service:signed-ingress"') -or
        $transportHashes.cloudflared -cne ('e' * 64) -or
        $transportHashes.'signed-ingress' -cne ('f' * 64)) {
        throw 'Cloudflared projected Compose hash must use the exact ingress ID over stdin'
    }
    $priorPgImageSha = [Environment]::GetEnvironmentVariable('SITE_ARCHITECT_PG_IMAGE_SHA')
    $fixtureImageSha = 'a' * 40
    $fixtureRepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
    $effectiveHash = Read-SiteArchitectEffectiveConnectorHash -Docker 'ci-no-docker.exe' `
        -RepoRoot $fixtureRepoRoot -RequestedSha $fixtureImageSha -IngressId $ingressId -TimeoutSeconds 2
    if ($effectiveHash -cne ('e' * 64) -or $script:ciHashPgEnv -cne $fixtureImageSha -or
        [Environment]::GetEnvironmentVariable('SITE_ARCHITECT_PG_IMAGE_SHA') -cne $priorPgImageSha) {
        throw 'Effective connector hash must scope the requested image SHA and restore the caller environment'
    }
    $script:ciHashArguments = $null
    try {
        Read-SiteArchitectPlanComposeHashes -Docker 'ci-no-docker.exe' `
            -RepoRoot 'C:\ci-fixture' -Project 'alegria-site-architect-transport' `
            -ComposeFile (Join-Path $PSScriptRoot '../infra/site_architect/compose.transport-pilot.yml') `
            -TimeoutSeconds 2 -ExpectedServices @('signed-ingress', 'cloudflared') `
            -IngressNetworkNamespaceId ('not-a-container-id') | Out-Null
        throw 'Invalid ingress namespace was accepted'
    } catch {
        if ($_.Exception.Message -cnotmatch '^Invalid target for effective cloudflared Compose hash') { throw }
    }
    if ($null -ne $script:ciHashArguments) {
        throw 'Invalid ingress namespace must be rejected before querying Docker Compose'
    }
    try {
        Read-SiteArchitectEffectiveConnectorHash -Docker 'ci-no-docker.exe' `
            -RepoRoot $fixtureRepoRoot -RequestedSha $fixtureImageSha `
            -IngressId 'bad-id' -TimeoutSeconds 2 | Out-Null
        throw 'Effective connector hash accepted an invalid ingress ID'
    } catch {
        if ($_.Exception.Message -cnotmatch '^Invalid target for effective cloudflared Compose hash') { throw }
    }
    if ([Environment]::GetEnvironmentVariable('SITE_ARCHITECT_PG_IMAGE_SHA') -cne $priorPgImageSha) {
        throw 'Effective connector hash must restore the image SHA after a Compose validation failure'
    }
    try {
        Read-SiteArchitectPlanComposeHashes -Docker 'ci-no-docker.exe' `
            -RepoRoot 'C:\ci-fixture' -Project 'alegria-site-architect-transport' `
            -ComposeFile (Join-Path $PSScriptRoot '../infra/site_architect/compose.pure-owners-pilot.yml') `
            -TimeoutSeconds 2 -ExpectedServices @('signed-ingress', 'cloudflared') `
            -IngressNetworkNamespaceId $ingressId | Out-Null
        throw 'Unexpected network mode source was accepted'
    } catch {
        if ($_.Exception.Message -cnotmatch '^Unexpected cloudflared network namespace declaration') { throw }
    }
} finally {
    Set-Item Function:\Invoke-SiteArchitectPlanDocker -Value $realHashPlanDocker
    Remove-Variable ciHashArguments -Scope Script -ErrorAction SilentlyContinue
    Remove-Variable ciHashStdin -Scope Script -ErrorAction SilentlyContinue
    Remove-Variable ciHashPgEnv -Scope Script -ErrorAction SilentlyContinue
}
Write-Output 'DOCKER_CONTROL_PURE_PLAN_CONTRACT=PASS'
$planSource = [System.IO.File]::ReadAllText($planPath)
foreach ($required in @('by.alegria.site-architect-healthcheck-v1',
        'versioned_native_healthcheck_missing',
        'shared_ingress_network_namespace_changes', 'TIMEOUT_UNKNOWN_STATE')) {
    if (-not $planSource.Contains($required)) {
        throw "Read-only planner missing fail-closed provenance/health contract: $required"
    }
}

# The image import path must verify the *run, archive and exact IDs* even on
# the no-op path. No Windows compilation, untrusted source or automatic retry.
$imageSource = [System.IO.File]::ReadAllText($imagesPath)
if (-not $imageSource.Contains('B:\Alegria\docker\app\resources\bin\docker.exe') -or
    $imageSource.Contains('(Get-Command docker -CommandType Application).Source')) {
    throw 'SiteArchitect image importer must pin one approved Windows B Docker executable, never a PATH array'
}
foreach ($required in @('Read-SiteArchitect-Verified-ImageArchive',
        'gh attestation verify', '--signer-workflow', '--deny-self-hosted-runners',
        '.github/workflows/ci.yml', 'merge-base --is-ancestor',
        'Read-InstalledImage', 'SITE_ARCHITECT_IMAGE_INSTALL=$imageState',
        '$imageState = ''UNCHANGED''', '$imageState = ''PASS''',
        'SITE_ARCHITECT_CATALOG_INSTALL=$catalogState', 'OWNER_ACTIVATION=NOT_CHECKED',
        'TIMEOUT_UNKNOWN_EFFECT', 'Assert-ImageDocker', "'image', 'load'",
        'by.alegria.site-architect-healthcheck-v1',
        'HEALTHCHECK_CAPABILITY=', 'LEGACY_NO_GO', 'PILOT_ADMISSION=NOT_CHECKED')) {
    if (-not $imageSource.Contains($required)) {
        throw "Attested GitHub image importer safety contract missing: $required"
    }
}
$verifyPos = $imageSource.IndexOf('gh attestation verify')
$archiveVerifyPos = $imageSource.IndexOf('gh attestation verify $receipt.Archive')
$manifestVerifyPos = $imageSource.IndexOf('gh attestation verify $manifestPath')
$catalogVerifyPos = $imageSource.IndexOf('gh attestation verify $catalog.Path')
$noopPos = $imageSource.IndexOf('if ($alreadyImported -eq $receipt.Images.Count)')
$loadPos = $imageSource.IndexOf("'image', 'load'")
if ($verifyPos -lt 0 -or $archiveVerifyPos -lt 0 -or
    $manifestVerifyPos -le $archiveVerifyPos -or $catalogVerifyPos -le $manifestVerifyPos -or
    $noopPos -le $catalogVerifyPos -or
    $loadPos -lt $noopPos -or
    [regex]::Matches($imageSource, '--signer-workflow').Count -lt 3 -or
    [regex]::Matches($imageSource, '--source-digest').Count -lt 3 -or
    [regex]::Matches($imageSource, '--source-ref').Count -lt 3 -or
    [regex]::Matches($imageSource, '--deny-self-hosted-runners').Count -lt 3) {
    throw 'No-op or Docker load may not bypass independent signed archive, image-ID manifest and complete catalog provenance'
}
$mutexAcquirePos = $imageSource.IndexOf("[System.Threading.Mutex]::new(`$false, 'Global\AlegriaSiteArchitectImageImport')")
$cacheLookupPos = $imageSource.IndexOf('$destination = Join-Path $downloadRoot')
$mutexReleasePos = $imageSource.IndexOf('$importMutex.ReleaseMutex()')
if ($mutexAcquirePos -lt 0 -or $cacheLookupPos -le $mutexAcquirePos -or
    $mutexReleasePos -le $cacheLookupPos -or
    -not $imageSource.Contains('$importMutex.WaitOne(0)') -or
    -not $imageSource.Contains('catch [System.Threading.AbandonedMutexException]') -or
    -not $imageSource.Contains('UNKNOWN_NO_RETRY') -or
    -not $imageSource.Contains('LIFECYCLE_BUSY')) {
    throw 'Signed image importer must hold one exact cross-session writer lock over cache, attestations and load'
}
$imageVerifySource = [IO.File]::ReadAllText(
    (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_image_verify.ps1'))
foreach ($required in @('schema_revision -ne 3',
        'archive_sha256 -cne $actualDigest', 'image_id -cnotmatch',
        'Get-FileHash', 'sha256')) {
    if (-not $imageVerifySource.Contains($required)) {
        throw "Exact signed image manifest schema/hash binding missing: $required"
    }
}
$ciWorkflow = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '../.github/workflows/ci.yml'))
$archiveAttestationStep = '(?m)^      - name: Attest exact image archive provenance\r?\n        if: env\.COMPLETE_CATALOG_RELEASE == ''true''\r?\n        uses: actions/attest@v4\r?\n        with:\r?\n          subject-path: .*site-architect-images\.tar\.gz\s*$'
$manifestAttestationStep = '(?m)^      - name: Attest exact siteArchitect image identity manifest\r?\n        if: env\.COMPLETE_CATALOG_RELEASE == ''true''\r?\n        uses: actions/attest@v4\r?\n        with:\r?\n          subject-path: .*manifest\.json\s*$'
$savePos = $ciWorkflow.IndexOf('docker save "${tags[@]}"')
$archiveDigestPos = $ciWorkflow.IndexOf("manifest['archive_sha256'] = os.environ['ARCHIVE_SHA']")
$manifestSchemaPos = $ciWorkflow.IndexOf("manifest['schema_revision'] = 3")
$signArchivePos = $ciWorkflow.IndexOf('name: Attest exact image archive provenance')
$signManifestPos = $ciWorkflow.IndexOf('name: Attest exact siteArchitect image identity manifest')
$uploadPos = $ciWorkflow.IndexOf('name: Upload attested siteArchitect runtime images')
if (-not [regex]::IsMatch($ciWorkflow, $archiveAttestationStep) -or
    -not [regex]::IsMatch($ciWorkflow, $manifestAttestationStep) -or
    $savePos -lt 0 -or $archiveDigestPos -le $savePos -or
    $manifestSchemaPos -le $savePos -or $signArchivePos -le $archiveDigestPos -or
    $signManifestPos -le $signArchivePos -or $uploadPos -le $signManifestPos) {
    throw 'GitHub release must sign archive and its SHA256-bound revision-3 identity manifest independently before upload'
}
$imageProgram = ($imageSource -split "`n" | Where-Object { $_ -notmatch '^\s*#' }) -join "`n"
if ($imageProgram -match '(?m)^\s*&\s*\$docker\s+(?:build|pull|run|load|image\s+load)\b' -or
    $imageProgram -match '(?m)\bdocker\s+build\b') {
    throw 'Native image importer must use bounded verified image load, never Windows build'
}
Write-Output 'DOCKER_CONTROL_ATTESTED_IMAGE_CONTRACT=PASS'

# Compose health may prove only bounded local owner reachability, not SQL,
# Access or Temporal authorization. Keep cloudflared on the exact ingress
# network namespace and do not pretend the tunnel is provider-healthy.
$ownersCompose = [System.IO.File]::ReadAllText(
    (Join-Path $PSScriptRoot '../infra/site_architect/compose.pure-owners-pilot.yml'))
$transportCompose = [System.IO.File]::ReadAllText(
    (Join-Path $PSScriptRoot '../infra/site_architect/compose.transport-pilot.yml'))
if ([regex]::Matches($ownersCompose, '(?m)^    healthcheck:').Count -ne 3 -or
    [regex]::Matches($transportCompose, '(?m)^    healthcheck:').Count -ne 1) {
    throw 'Each native pilot owner needs a real healthcheck; cloudflared has no fake provider health'
}
foreach ($probe in @('/usr/local/bin/temporal_acquisition_pure',
        '/usr/local/bin/temporal_orchestrator',
        '/usr/local/bin/temporal_semantic_pure')) {
    if (-not $ownersCompose.Contains($probe)) { throw "Native owner healthcheck missing: $probe" }
}
if (-not $transportCompose.Contains('/usr/local/bin/temporal_pg_effects') -or
    -not $transportCompose.Contains('condition: service_healthy') -or
    -not $transportCompose.Contains('network_mode: "service:signed-ingress"')) {
    throw 'Ingress dependent health and shared network namespace contract broken'
}
foreach ($document in @($ownersCompose, $transportCompose)) {
    foreach ($term in @('--healthcheck', 'interval: 15s', 'timeout: 3s', 'retries: 3',
            'start_period: 20s')) {
        if (-not $document.Contains($term)) { throw "Missing bounded native healthcheck property: $term" }
    }
    if ($document -match 'CMD-SHELL') { throw 'Healthcheck must invoke native binary, not a shell' }
}
Write-Output 'DOCKER_CONTROL_NATIVE_HEALTHCHECK_CONTRACT=PASS'

foreach ($path in @('windows_site_architect_transport.ps1', 'windows_site_architect_pure_owners.ps1')) {
    $lifecycle = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot "../infra/local/$path"))
    foreach ($flag in @('--remove-orphans', 'down -v', 'volume prune')) {
        if ($lifecycle.Contains($flag)) {
            throw "Pilot lifecycle unexpectedly has broad recreate/delete flag $flag in $path"
        }
    }
    foreach ($required in @("'--no-build'", "'--pull'", "'never'", "Invoke-Compose @('down')")) {
        if (-not $lifecycle.Contains($required)) {
            throw "Pilot lifecycle safety contract missing $required in $path"
        }
    }
    foreach ($required in @('Invoke-BoundedSiteArchitectProcess', 'TIMEOUT_UNKNOWN_EFFECT',
            'MUTATION_RESULT_UNVERIFIED', 'DOCKER_READ_TIMEOUT',
            'LIFECYCLE_BUSY', 'LIFECYCLE_UNKNOWN_PREVIOUS_EFFECT',
            'WaitOne(0)', 'ReleaseMutex()', 'finally {')) {
        if (-not $lifecycle.Contains($required)) {
            throw "Native lifecycle is not bounded/fail-closed at $required in $path"
        }
    }
    $body = ($lifecycle -split "`n" | Where-Object { $_ -notmatch '^\s*#' }) -join "`n"
    if ($body -match '(?m)^\s*&\s*\$docker\b') {
        throw "Native lifecycle has unbounded direct Docker invocation in $path"
    }
    if ($path -eq 'windows_site_architect_pure_owners.ps1' -and
        $lifecycle.Contains('--force-recreate')) {
        throw 'Native owners must never force-recreate unchanged Compose services'
    }
}
$transportScript = [System.IO.File]::ReadAllText(
    (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_transport.ps1'))
if ([regex]::Matches($transportScript, "'--force-recreate'").Count -ne 1 -or
    -not $transportScript.Contains("`$upConnector += '--force-recreate'") -or
    -not $transportScript.Contains("`$upConnector += 'cloudflared'") -or
    -not $transportScript.Contains("`$connectorBefore.HostConfig.NetworkMode -cne ('container:' + `$ingressData.Id)") -or
    -not $transportScript.Contains('Assert-CloudflaredIngressIdentity $ingressData $connectorData') -or
    -not $transportScript.Contains("'container:' + `$ingressData.Id")) {
    throw 'Only a stale exact cloudflared network namespace may be force-recreated, then read back'
}
if ([regex]::Matches($transportScript, '\bAssert-Empty-Intents\b').Count -lt 3 -or
    -not $transportScript.Contains('Assert-Empty-Intents') -or
    -not $transportScript.Contains("'--wait','--wait-timeout','60'")) {
    throw 'Transport must recheck intents immediately before Docker cutover and wait for native health'
}
$ownersScript = [System.IO.File]::ReadAllText(
    (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_pure_owners.ps1'))
if ([regex]::Matches($ownersScript, '\bAssert-No-Open-Workflows\b').Count -lt 3 -or
    -not $ownersScript.Contains("'--wait','--wait-timeout','60'")) {
    throw 'Owners must recheck active Temporal Workflows immediately before health-waiting cutover'
}
# Import ONLY the pure guard's AST; never execute the installer and never
# create a Docker container in a Windows CI smoke test.
$transportTokens = $null
$transportErrors = $null
$transportAst = [System.Management.Automation.Language.Parser]::ParseFile(
    (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_transport.ps1'),
    [ref]$transportTokens, [ref]$transportErrors)
$networkGuard = @($transportAst.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Assert-CloudflaredIngressIdentity'
}, $true))
if ($networkGuard.Count -ne 1) { throw 'Exactly one pure cloudflared ingress identity guard is required' }
. ([scriptblock]::Create($networkGuard[0].Extent.Text))
$transportOwnership = @($transportAst.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Test-ExactManagedTransport'
}, $true))
if ($transportOwnership.Count -ne 1) { throw 'Transport must verify exact Compose service, project and oneoff labels' }
. ([scriptblock]::Create($transportOwnership[0].Extent.Text))
$script:project = 'alegria-site-architect-transport'
$script:ingress = 'alegria_site_architect_ingress_pilot_v2'
$script:connector = 'alegria_site_architect_cloudflared_pilot_v2'
function New-LabeledPilotFixture([string]$Project, [string]$Service, [string]$Oneoff) {
    return [PSCustomObject]@{ Config = [PSCustomObject]@{ Labels = [PSCustomObject]@{
        'com.docker.compose.project' = $Project
        'com.docker.compose.service' = $Service
        'com.docker.compose.oneoff' = $Oneoff
    } } }
}
$realTransport = New-LabeledPilotFixture 'alegria-site-architect-transport' 'signed-ingress' 'False'
if (-not (Test-ExactManagedTransport $realTransport $script:ingress) -or
    (Test-ExactManagedTransport (New-LabeledPilotFixture 'evil-project' 'signed-ingress' 'False') $script:ingress) -or
    (Test-ExactManagedTransport (New-LabeledPilotFixture 'alegria-site-architect-transport' 'cloudflared' 'False') $script:ingress) -or
    (Test-ExactManagedTransport (New-LabeledPilotFixture 'alegria-site-architect-transport' 'signed-ingress' 'True') $script:ingress)) {
    throw 'Transport must refuse foreign, spoofed service and one-off Compose ownership'
}
$ownerTokens = $null
$ownerErrors = $null
$ownerAst = [System.Management.Automation.Language.Parser]::ParseFile(
    (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_pure_owners.ps1'),
    [ref]$ownerTokens, [ref]$ownerErrors)
$ownerOwnership = @($ownerAst.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Test-ExactManagedOwner'
}, $true))
if ($ownerOwnership.Count -ne 1) { throw 'Owners must verify exact Compose service, project and oneoff labels' }
. ([scriptblock]::Create($ownerOwnership[0].Extent.Text))
$script:project = 'alegria-site-architect-owners'
$script:acquisition = 'alegria_site_architect_acquisition_pilot_v1'
$script:orchestrator = 'alegria_site_architect_orchestrator_pilot_v1'
$script:semantic = 'alegria_site_architect_semantic_pilot_v1'
if (-not (Test-ExactManagedOwner (New-LabeledPilotFixture 'alegria-site-architect-owners' 'acquisition' 'False') $script:acquisition) -or
    -not (Test-ExactManagedOwner (New-LabeledPilotFixture 'alegria-site-architect-owners' 'semantic' 'False') $script:semantic) -or
    (Test-ExactManagedOwner (New-LabeledPilotFixture 'alegria-site-architect-transport' 'acquisition' 'False') $script:acquisition) -or
    (Test-ExactManagedOwner (New-LabeledPilotFixture 'alegria-site-architect-owners' 'orchestrator' 'False') $script:acquisition) -or
    (Test-ExactManagedOwner (New-LabeledPilotFixture 'alegria-site-architect-owners' 'acquisition' 'True') $script:acquisition)) {
    throw 'Owner lifecycle must refuse foreign, spoofed service and one-off Compose ownership'
}
$ingress = [PSCustomObject]@{ Id = 'exact-ingress-id-1' }
$attached = [PSCustomObject]@{ HostConfig = [PSCustomObject]@{ NetworkMode = 'container:exact-ingress-id-1' } }
Assert-CloudflaredIngressIdentity $ingress $attached
$stale = [PSCustomObject]@{ HostConfig = [PSCustomObject]@{ NetworkMode = 'container:previous-ingress-id' } }
try {
    Assert-CloudflaredIngressIdentity $ingress $stale
    throw 'Cloudflared stale namespace must fail closed'
} catch {
    if ($_.Exception.Message -cnotmatch 'CLOUDFLARED_STALE_INGRESS_NAMESPACE') {
        throw "Unexpected stale ingress identity outcome: $($_.Exception.Message)"
    }
}
$lockGuard = @($transportAst.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Enter-TransportLifecycleMutex'
}, $true))
if ($lockGuard.Count -ne 1) { throw 'Exactly one native lifecycle lock owner is required' }
. ([scriptblock]::Create($lockGuard[0].Extent.Text))
$lockChild = [System.Diagnostics.Process]::new()
try {
    $lockStart = [System.Diagnostics.ProcessStartInfo]::new()
    $lockStart.FileName = $pwsh
    $lockStart.UseShellExecute = $false
    $lockStart.CreateNoWindow = $true
    $lockStart.RedirectStandardOutput = $true
    $lockStart.RedirectStandardError = $true
    foreach ($arg in @('-NoProfile', '-NonInteractive', '-Command',
            '$m=[System.Threading.Mutex]::new($false,"Global\AlegriaSiteArchitectTransportLifecycle");' +
            'if(-not $m.WaitOne(0)){exit 19};Write-Output LOCK_HELD;Start-Sleep -Seconds 4;' +
            '$m.ReleaseMutex();$m.Dispose()')) {
        [void]$lockStart.ArgumentList.Add($arg)
    }
    $lockChild.StartInfo = $lockStart
    if (-not $lockChild.Start()) { throw 'Cannot start native mutex test holder' }
    $lockOutput = $lockChild.StandardOutput.ReadLineAsync()
    $lockStderr = $lockChild.StandardError.ReadToEndAsync()
    if (-not $lockOutput.Wait(10000) -or $lockOutput.Result -cne 'LOCK_HELD') {
        throw 'Separate PowerShell process failed to acquire exact lifecycle mutex'
    }
    try {
        $unexpected = Enter-TransportLifecycleMutex
        if ($unexpected) { $unexpected.ReleaseMutex(); $unexpected.Dispose() }
        throw 'Concurrent transport lifecycle unexpectedly acquired the busy mutex'
    } catch {
        if ($_.Exception.Message -cnotmatch 'LIFECYCLE_BUSY') {
            throw "Transport lifecycle contention was not classified BUSY: $($_.Exception.Message)"
        }
    }
    if (-not $lockChild.WaitForExit(8000) -or $lockChild.ExitCode -ne 0) {
        throw 'Native mutex holder did not release its lock normally'
    }
    [void]$lockStderr.GetAwaiter().GetResult()
} finally {
    try { if (-not $lockChild.HasExited) { $lockChild.Kill($true) } } catch {}
    $lockChild.Dispose()
}
$ownerLockGuard = @($ownerAst.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Enter-OwnerLifecycleMutex'
}, $true))
if ($ownerLockGuard.Count -ne 1) { throw 'Native owners require their own exact lifecycle mutex' }
# Reverse contention: hold the real owner mutex in this test process, ask a
# separate pwsh process to invoke the installer function body. It must return
# BUSY without touching Docker or pretending a previous write was completed.
$ownerMutex = [System.Threading.Mutex]::new($false, 'Global\AlegriaSiteArchitectOwnersLifecycle')
$ownerLockTaken = $false
try {
    $ownerLockTaken = $ownerMutex.WaitOne(0)
    if (-not $ownerLockTaken) { throw 'Owner CI fixture mutex was unexpectedly busy' }
    $ownerLockInvocation = $ownerLockGuard[0].Extent.Text + [Environment]::NewLine +
        'try { $owned=Enter-OwnerLifecycleMutex; $owned.ReleaseMutex(); $owned.Dispose(); exit 9 } ' +
        'catch { if ($_.Exception.Message -match "LIFECYCLE_BUSY") { exit 0 } else { exit 10 } }'
    $ownerContender = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 6 `
        -Arguments @('-NoProfile', '-NonInteractive', '-Command', $ownerLockInvocation)
    if ($ownerContender.timed_out -or $ownerContender.exit_code -ne 0) {
        throw 'Owner lifecycle must return LIFECYCLE_BUSY when exact named mutex is already held'
    }
} finally {
    if ($ownerLockTaken) { $ownerMutex.ReleaseMutex() }
    $ownerMutex.Dispose()
}
# The import path has a separate single-writer named lock (no Docker). Verify
# real OS contention while source contracts above ensure the importer uses
# this exact lock around both signatures, cache and mutable image-load stage.
$imageImportLock = [System.Threading.Mutex]::new($false, 'Global\AlegriaSiteArchitectImageImport')
$imageLockTaken = $false
try {
    $imageLockTaken = $imageImportLock.WaitOne(0)
    if (-not $imageLockTaken) { throw 'Image import CI fixture mutex was unexpectedly busy' }
    $imageChildScript = @'
$mutex = [System.Threading.Mutex]::new($false, 'Global\AlegriaSiteArchitectImageImport')
try {
    if ($mutex.WaitOne(0)) {
        $mutex.ReleaseMutex()
        exit 9
    }
    exit 0
} finally {
    $mutex.Dispose()
}
'@
    $contender = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 6 `
        -Arguments @('-NoProfile', '-NonInteractive', '-Command', $imageChildScript)
    if ($contender.timed_out -or $contender.exit_code -ne 0) {
        throw 'Image import must have a busy single-writer mutex across native Windows sessions'
    }
} finally {
    if ($imageLockTaken) { $imageImportLock.ReleaseMutex() }
    $imageImportLock.Dispose()
}
Write-Output 'DOCKER_CONTROL_OFFLINE_CONTRACT=PASS'
