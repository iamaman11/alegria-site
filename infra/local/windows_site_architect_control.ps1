#requires -Version 7.0
<#
.SYNOPSIS
  One read-only status entrypoint for the independently deployed siteArchitect pilot.
.DESCRIPTION
  Keeps the existing transport and pure-owner Compose lifecycles separate.
  Refuses to turn Docker health into a claim of SQL admission, user identity,
  Temporal execution or provider readiness. It never builds, starts, stops,
  removes or updates a container, credential or volume.
#>
[CmdletBinding()]
param(
    [ValidateSet('Status')][string]$Action = 'Status',
    [ValidateSet('Text', 'Json')][string]$Format = 'Text',
    [string]$HomeOnB = 'B:\Alegria'
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
$docker = Join-Path $HomeOnB 'docker\app\resources\bin\docker.exe'
if (-not (Test-Path -LiteralPath $docker -PathType Leaf)) {
    throw 'siteArchitect status requires the native Docker CLI on B:'
}
if (-not (Get-Command 'git' -ErrorAction SilentlyContinue)) {
    throw 'siteArchitect status requires Git for local source identity'
}
$sourceSha = (& git -C $repoRoot rev-parse HEAD | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $sourceSha -cnotmatch '^[a-f0-9]{40}$') {
    throw 'Cannot identify the checked-out siteArchitect source revision'
}

function Invoke-ReadOnly-ComponentStatus([string]$ScriptName) {
    $scriptPath = Join-Path $PSScriptRoot $ScriptName
    if (-not (Test-Path -LiteralPath $scriptPath -PathType Leaf)) {
        throw "Missing native siteArchitect lifecycle: $ScriptName"
    }
    $lines = @(& pwsh -NoProfile -File $scriptPath -Action Status -HomeOnB $HomeOnB)
    if ($LASTEXITCODE -ne 0) {
        throw "Native siteArchitect status failed: $ScriptName"
    }
    return $lines
}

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
$running = @(& $docker ps --format '{{.Names}}')
if ($LASTEXITCODE -ne 0) { throw 'Cannot read Docker running container inventory' }
$volumes = @(& $docker volume ls --format '{{.Name}}')
if ($LASTEXITCODE -ne 0) { throw 'Cannot read Docker volume inventory' }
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
