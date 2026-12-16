#requires -Version 7.0
<#
.SYNOPSIS
  Bounded, read-only Docker diagnostics, pilot status and release plan.
.DESCRIPTION
  Keeps the existing transport and pure-owner Compose lifecycles separate.
  Refuses to turn Docker health into a claim of SQL admission, user identity,
  Temporal execution or provider readiness. It never builds, starts, stops,
  removes or updates a container, credential or volume.
#>
[CmdletBinding()]
param(
    [ValidateSet('Status', 'Doctor', 'Plan')][string]$Action = 'Status',
    [ValidateSet('Text', 'Json')][string]$Format = 'Text',
    [string]$HomeOnB = 'B:\Alegria',
    [string]$Commit,
    [ValidateRange(2, 30)][int]$TimeoutSeconds = 10
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows_site_architect_process.ps1')
. (Join-Path $PSScriptRoot 'windows_site_architect_plan.ps1')
$repoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
# Resolve the native path lexically: Join-Path fails before any diagnostic
# report when the configured Windows drive is absent.
$docker = [IO.Path]::Combine($HomeOnB, 'docker\app\resources\bin\docker.exe')
$dockerPresent = [IO.File]::Exists($docker)
$sourceSha = 'unavailable'
if (Get-Command 'git' -ErrorAction SilentlyContinue) {
    $candidate = (& git -C $repoRoot rev-parse HEAD | Out-String).Trim()
    if ($LASTEXITCODE -eq 0 -and $candidate -cmatch '^[a-f0-9]{40}$') {
        $sourceSha = $candidate
    }
}

function Invoke-BoundedDocker([string[]]$Arguments) {
    return Invoke-BoundedSiteArchitectProcess -Executable $docker `
        -Arguments $Arguments -TimeoutSeconds $TimeoutSeconds
}
function Assert-DiagnosticSuccess([object]$Result, [string]$Stage) {
    if ($Result.timed_out) { throw "Docker CONTROL timeout at $Stage; state unknown, no automatic retry" }
    if ($Result.exit_code -ne 0) { throw "Docker CONTROL failed at $Stage ($($Result.error_kind); exit $($Result.exit_code))" }
}

if ($Action -eq 'Doctor') {
    $checks = @()
    $targetFailure = $null
    $targetIdentity = $null
    if ($dockerPresent) {
        try {
            # A healthy Docker CLI might point to somebody else's daemon.
            # Resolve exact Windows B endpoint BEFORE any inventory check.
            $targetIdentity = Assert-SiteArchitectLocalDockerTarget -Docker $docker -TimeoutSeconds $TimeoutSeconds
        } catch {
            $targetFailure = $_.Exception.Message
        }
    }
    $definitions = @(
        @{ name = 'engine_info'; args = @('info', '--format', '{{.ServerVersion}}') },
        @{ name = 'container_inventory'; args = @('ps', '--format', '{{.Names}}') },
        @{ name = 'volume_inventory'; args = @('volume', 'ls', '--format', '{{.Name}}') }
    )
    if ($targetFailure) {
        $checks += [PSCustomObject]@{
            name = 'exact_local_docker_target'; result = 'failed'
            elapsed_ms = $null; timed_out = $targetFailure -match 'TIMEOUT'
            exit_code = $null; count = $null
        }
    }
    $probes = if ($targetFailure) { @() } else { $definitions }
    foreach ($definition in $probes) {
        if (-not $dockerPresent) {
            $checks += [PSCustomObject]@{
                name = $definition.name; result = 'cli_missing'; elapsed_ms = 0
                timed_out = $false; exit_code = $null; count = $null
            }
            continue
        }
        $observed = Invoke-BoundedDocker -Arguments $definition.args
        $outcome = if ($observed.timed_out) { 'timeout' }
            elseif ($observed.exit_code -eq 0) { 'pass' }
            else { 'failed' }
        $count = if ($outcome -eq 'pass' -and $definition.name -ne 'engine_info') {
            @($observed.stdout -split '\r?\n' | Where-Object { $_ -ne '' }).Count
        } else { $null }
        $checks += [PSCustomObject]@{
            name = $definition.name
            result = $outcome
            elapsed_ms = $observed.elapsed_ms
            timed_out = $observed.timed_out
            exit_code = $observed.exit_code
            count = $count
        }
        # A hung or failed engine must not be queried a second time by Doctor.
        if ($outcome -ne 'pass') { break }
    }
    $engineReady = -not $targetFailure -and $checks.Count -eq 3 -and
        @($checks | Where-Object { $_.result -ne 'pass' }).Count -eq 0
    $report = [PSCustomObject]@{
        schema_revision = 1
        action = 'doctor'
        status = if ($engineReady) { 'docker_engine_responding_admission_unverified' } else { 'docker_engine_no_go' }
        local_checkout_sha = $sourceSha
        source_provenance = 'local_checkout_only_not_remote_attested'
        checks = $checks
        docker_target = $targetIdentity
        target_failure = $targetFailure
        operator_admission = 'not_checked'
        authenticated_principal = 'not_checked'
        temporal_history = 'not_checked'
        provider_connectivity = 'not_checked'
        ready_to_start = $false
        next_action = if ($engineReady) {
            'Run Status, then independently verify SQL/Access/Temporal admission before any pilot action.'
        } else {
            'Investigate Docker Desktop locally. A timeout means unknown state: do not replay Install or Update.'
        }
    }
    if ($Format -eq 'Json') {
        $report | ConvertTo-Json -Depth 8 -Compress
    } else {
        Write-Output "DOCKER_CONTROL=$($report.status) CHECKOUT_SHA=$sourceSha"
        foreach ($check in $checks) {
            Write-Output "CHECK=$($check.name) RESULT=$($check.result) LATENCY_MS=$($check.elapsed_ms) COUNT=$($check.count)"
        }
        Write-Output 'START_AUTHORIZATION=NOT_CHECKED READY_TO_START=FALSE'
    }
    if (-not $engineReady) { exit 2 }
    exit 0
}

if ($Action -eq 'Plan') {
    $plan = Invoke-SiteArchitectReadOnlyPlan -Docker $docker -RepoRoot $repoRoot `
        -RequestedSha $Commit -TimeoutSeconds $TimeoutSeconds -LocalCheckoutSha $sourceSha
    if ($Format -eq 'Json') {
        $plan | ConvertTo-Json -Compress -Depth 8
    } else {
        Write-Output "DOCKER_CONTROL_PLAN=$($plan.status) REQUESTED_SHA=$Commit CHANGES=$($plan.replace_count)"
        foreach ($component in $plan.components) {
            Write-Output "CONTAINER=$($component.name) ACTION=$($component.action) REASON=$($component.reason)"
        }
        Write-Output 'SIGNED_PROVENANCE=UNVERIFIED SAFE_TO_APPLY=FALSE READY_TO_START=FALSE'
        if ($plan.failure) { Write-Output "PLAN_FAILURE=$($plan.failure)" }
    }
    # Exit 0 means only a fully observed no-op. Pending replacements cannot
    # be promoted from a read-only preview with unverified GitHub attestation.
    if ($plan.status -ne 'plan_noop_readonly') { exit 2 }
    exit 0
}

function Invoke-ReadOnly-ComponentStatus([string]$ScriptName) {
    $scriptPath = Join-Path $PSScriptRoot $ScriptName
    if (-not (Test-Path -LiteralPath $scriptPath -PathType Leaf)) {
        throw "Missing native siteArchitect lifecycle: $ScriptName"
    }
    $child = Invoke-BoundedSiteArchitectProcess -Executable (Get-Process -Id $PID).Path `
        -Arguments @('-NoProfile', '-NonInteractive', '-File', $scriptPath, '-Action', 'Status', '-HomeOnB', $HomeOnB) `
        -TimeoutSeconds ([Math]::Min(120, $TimeoutSeconds * 2))
    Assert-DiagnosticSuccess $child "component status: $ScriptName"
    return @($child.stdout -split '\r?\n' | Where-Object { $_ -ne '' })
}

try {
    if (-not $dockerPresent) { throw 'siteArchitect status requires the native Docker CLI on B:' }
    if ($sourceSha -eq 'unavailable') { throw 'Cannot identify the checked-out siteArchitect source revision' }
    $transport = @(Invoke-ReadOnly-ComponentStatus 'windows_site_architect_transport.ps1')
    $owners = @(Invoke-ReadOnly-ComponentStatus 'windows_site_architect_pure_owners.ps1')
    $containers = @()
    foreach ($line in @($transport) + @($owners)) {
        if ($line -notmatch '^CONTAINER=') { continue }
        $matched = $line -match '^CONTAINER=(?<name>[a-zA-Z0-9_.-]+) STATUS=(?<status>[a-z]+)(?: MANAGED=(?<managed>True|False) IMAGE=(?<image>[^\s]+))?$'
        if (-not $matched) {
            throw 'Unexpected native siteArchitect container status format'
        }
        $containers += [PSCustomObject]@{
            name = $Matches.name
            state = $Matches.status
            compose_managed = $Matches.managed -ceq 'True'
            image = if ($Matches.ContainsKey('image')) { $Matches.image } else { $null }
        }
    }
    if ($containers.Count -ne 4 -or @($containers.name | Sort-Object -Unique).Count -ne 4) {
        throw 'Expected four distinct pilot transport and pure-owner containers in native status'
    }
    $runningResult = Invoke-BoundedDocker -Arguments @('ps', '--format', '{{.Names}}')
    Assert-DiagnosticSuccess $runningResult 'running container inventory'
    $running = @($runningResult.stdout -split '\r?\n' | Where-Object { $_ -ne '' })
    $volumesResult = Invoke-BoundedDocker -Arguments @('volume', 'ls', '--format', '{{.Name}}')
    Assert-DiagnosticSuccess $volumesResult 'volume inventory'
    $volumes = @($volumesResult.stdout -split '\r?\n' | Where-Object { $_ -ne '' })
    $allHealthy = @($containers | Where-Object {
        $_.state -cne 'running' -or -not $_.compose_managed
    }).Count -eq 0

    $report = [PSCustomObject]@{
        schema_revision = 1
        action = 'status'
        status = if ($allHealthy) { 'containers_running_admission_unverified' } else { 'pilot_containers_not_ready' }
        local_checkout_sha = $sourceSha
        source_provenance = 'local_checkout_only_not_remote_attested'
        running_docker_containers = $running.Count
        docker_volumes_present = $volumes.Count
        components = $containers
        operator_admission = 'not_checked'
        authenticated_principal = 'not_checked'
        temporal_history = 'not_checked'
        provider_connectivity = 'not_checked'
        ready_to_start = $false
        next_action = 'Obtain independent SQL/Access/owner evidence and server Temporal History before asserting a runnable siteArchitect operation.'
    }
    if ($Format -eq 'Json') {
        $report | ConvertTo-Json -Depth 8 -Compress
    } else {
        Write-Output "SITE_ARCHITECT_CONTROL_STATUS=$($report.status) CHECKOUT_SHA=$sourceSha RUNNING=$($running.Count) VOLUMES=$($volumes.Count)"
        foreach ($component in $containers) {
            Write-Output "CONTAINER=$($component.name) STATUS=$($component.state) MANAGED=$($component.compose_managed) IMAGE=$($component.image)"
        }
        Write-Output 'START_AUTHORIZATION=NOT_CHECKED READY_TO_START=FALSE'
    }
    if (-not $allHealthy) { exit 2 }
} catch {
    # Even a timed-out component remains a deterministic machine-readable
    # NO_GO. Never report four healthy containers from a partial inventory.
    $report = [PSCustomObject]@{
        schema_revision = 1
        action = 'status'
        status = 'docker_status_no_go'
        local_checkout_sha = $sourceSha
        source_provenance = 'local_checkout_only_not_remote_attested'
        running_docker_containers = $null
        docker_volumes_present = $null
        components = @()
        failure = $_.Exception.Message
        operator_admission = 'not_checked'
        authenticated_principal = 'not_checked'
        temporal_history = 'not_checked'
        provider_connectivity = 'not_checked'
        ready_to_start = $false
        next_action = 'Run Doctor and reconcile observed Docker state before any Install or Update.'
    }
    if ($Format -eq 'Json') {
        $report | ConvertTo-Json -Depth 8 -Compress
    } else {
        Write-Output "SITE_ARCHITECT_CONTROL_STATUS=docker_status_no_go FAILURE=$($report.failure)"
        Write-Output 'START_AUTHORIZATION=NOT_CHECKED READY_TO_START=FALSE'
    }
    exit 2
}
