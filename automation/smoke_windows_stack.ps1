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
$actions = @('Status', 'Install', 'Update', 'Remove')
foreach ($action in $actions) {
    if ($source -cnotmatch "'${action}'") { throw "Missing lifecycle action: $action" }
}
$required = @('--no-build', '--pull', 'never', 'Read-Staging-Verified-Worker-Image',
    'gh attestation verify', 'docker', 'ReplaceOldContainers', 'BackupDirectory',
    'Assert-Previous-Volumes', 'Verify-Running-Stack',
    'Apply-Fresh-Business-Migrations', 'ALEGRIA_SCHEMA_BASELINE_MIGRATION',
    'Ensure-Pinned-Base-Images')
foreach ($token in $required) {
    if (-not $source.Contains($token)) { throw "Lifecycle safety contract absent: $token" }
}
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

# Offline native Docker CONTROL regression; no Docker daemon, credentials,
# access policies or mutable Windows B state are needed in the CI runner.
$controlPath = Join-Path $PSScriptRoot '../infra/local/windows_site_architect_control.ps1'
$processPath = Join-Path $PSScriptRoot '../infra/local/windows_site_architect_process.ps1'
foreach ($path in @($controlPath, $processPath,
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
$hung = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 1 `
    -Arguments @('-NoProfile', '-NonInteractive', '-Command', 'Start-Sleep -Seconds 10')
if (-not $hung.timed_out -or $hung.error_kind -cne 'timeout' -or $null -ne $hung.exit_code -or
    $hung.elapsed_ms -gt 5000) {
    throw 'Bounded native process failed to stop a hung child without replay'
}
# Exercise the actual JSON entrypoint without even creating a fake Docker.exe.
$missingHome = Join-Path ([System.IO.Path]::GetTempPath()) `
    ('alegria-docker-doctor-nonexistent-' + [guid]::NewGuid().ToString('N'))
foreach ($action in @('Doctor', 'Status')) {
    $call = Invoke-BoundedSiteArchitectProcess -Executable $pwsh -TimeoutSeconds 10 `
        -Arguments @('-NoProfile', '-NonInteractive', '-File', $controlPath,
            '-Action', $action, '-Format', 'Json', '-HomeOnB', $missingHome)
    if ($call.timed_out -or $call.exit_code -ne 2) {
        throw "Docker CONTROL $action must return NO_GO on missing Docker CLI"
    }
    $report = $call.stdout | ConvertFrom-Json
    if ($report.ready_to_start -or $report.action -cne $action.ToLowerInvariant() -or
        $report.status -cnotmatch 'no_go' -or $report.operator_admission -cne 'not_checked') {
        throw "Docker CONTROL $action falsely claims readiness without Docker"
    }
}
$controlSource = [System.IO.File]::ReadAllText($controlPath)
foreach ($token in @("'Status', 'Doctor'", "ready_to_start = `$false",
        "if (`$outcome -ne 'pass') { break }", "Invoke-BoundedSiteArchitectProcess")) {
    if (-not $controlSource.Contains($token)) { throw "Docker CONTROL guard missing: $token" }
}
foreach ($path in @('windows_site_architect_transport.ps1', 'windows_site_architect_pure_owners.ps1')) {
    $lifecycle = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot "../infra/local/$path"))
    foreach ($flag in @('--force-recreate', '--remove-orphans', 'down -v', 'volume prune')) {
        if ($lifecycle.Contains($flag)) {
            throw "Pilot lifecycle unexpectedly has broad recreate/delete flag $flag in $path"
        }
    }
    foreach ($required in @("'--no-build'", "'--pull'", "'never'", "Invoke-Compose @('down')")) {
        if (-not $lifecycle.Contains($required)) {
            throw "Pilot lifecycle safety contract missing $required in $path"
        }
    }
}
Write-Output 'DOCKER_CONTROL_OFFLINE_CONTRACT=PASS'
