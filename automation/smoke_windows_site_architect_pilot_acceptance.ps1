#requires -Version 7.0
# Native, Docker-free checks for the bounded ACQ-01 fixture transport.
$ErrorActionPreference = 'Stop'
$pilotPath = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../infra/local/windows_site_architect_pilot_acceptance.ps1')).Path
$tokens = $null
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($pilotPath, [ref]$tokens, [ref]$errors)
if ($errors.Count -ne 0) { throw "Pilot script parse failed: $($errors -join '; ')" }

# Every Docker invocation must use the existing bounded native-process helper.
$directDocker = @($ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.CommandAst] -and
    $node.Extent.Text -match '^\s*&\s*\$(?:script:)?docker\b'
}, $true))
if ($directDocker.Count -ne 0) { throw 'Pilot acceptance has an unbounded Docker invocation' }
$source = [IO.File]::ReadAllText($pilotPath)
foreach ($required in @('''--rm'',''--pull'',''never'',''--name'',$fixtureContainer',
    "'--network','none','--read-only'", 'TIMEOUT_UNKNOWN_EFFECT',
    '$ownerInfo.Image -cne $imageInfo.Id', '$ownerInfo.State.Health.Status -cne ''healthy''')) {
    if (-not $source.Contains($required)) { throw "Missing ACQ-01 isolation/readback guard: $required" }
}

$definition = $ast.Find({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Invoke-PilotDocker'
}, $true)
if (-not $definition) { throw 'Pilot Docker boundary function is missing' }
. ([scriptblock]::Create($definition.Extent.Text))
$script:docker = 'ci-no-docker.exe'
$script:mode = 'success'
function Invoke-BoundedSiteArchitectProcess {
    param([string]$Executable, [string[]]$Arguments, [int]$TimeoutSeconds)
    $script:observedExe = $Executable
    $script:observedArgs = $Arguments
    $script:observedTimeout = $TimeoutSeconds
    switch ($script:mode) {
        'timeout' { return [pscustomobject]@{timed_out=$true;error_kind='timeout';exit_code=$null;elapsed_ms=30000;stdout='';stderr=''} }
        'unknown' { return [pscustomobject]@{timed_out=$false;error_kind='process_failed_unknown_effect';exit_code=$null;elapsed_ms=11;stdout='';stderr=''} }
        'nonzero' { return [pscustomobject]@{timed_out=$false;error_kind=$null;exit_code=125;elapsed_ms=15;stdout='';stderr=''} }
        default { return [pscustomobject]@{timed_out=$false;error_kind=$null;exit_code=0;elapsed_ms=8;stdout="OK`n";stderr=''} }
    }
}

$output = Invoke-PilotDocker -Arguments @('run','--rm','--name','fixture-ci','--network','none') `
    -Stage 'offline fixture' -TimeoutSeconds 30
if ($output -cne 'OK' -or $script:observedExe -cne 'ci-no-docker.exe' -or
    $script:observedTimeout -ne 30 -or
    (@($script:observedArgs[0..1]) -join ' ') -cne '--context desktop-linux' -or
    (@($script:observedArgs[2..($script:observedArgs.Count - 1)]) -join ' ') -cne 'run --rm --name fixture-ci --network none') {
    throw 'Pilot must use the exact Docker context, argv and bounded deadline'
}
foreach ($case in @(
    @{mode='timeout'; code='TIMEOUT_UNKNOWN_EFFECT'},
    @{mode='unknown'; code='TIMEOUT_UNKNOWN_EFFECT'},
    @{mode='nonzero'; code='DOCKER_NO_GO'}
)) {
    $script:mode = $case.mode
    try {
        Invoke-PilotDocker -Arguments @('run','--name','fixture-ci') -Stage 'offline fixture' -TimeoutSeconds 30 | Out-Null
        throw "Pilot Docker $($case.mode) unexpectedly succeeded"
    } catch {
        if (-not $_.Exception.Message.StartsWith($case.code, [StringComparison]::Ordinal)) { throw }
        if ($_.Exception.Message -notmatch 'offline fixture' -or
            $_.Exception.Message -notmatch 'elapsed_ms=') { throw }
    }
}
Write-Output 'SITE_ARCHITECT_PILOT_BOUNDED_DOCKER=PASS'
