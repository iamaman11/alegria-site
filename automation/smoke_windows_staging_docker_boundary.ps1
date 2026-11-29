#requires -Version 7.0
# Docker-free exercise of the real staging adapter and its fail-closed semantics.
$ErrorActionPreference = 'Stop'
$path = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../infra/local/windows_staging.ps1')).Path
$tokens = $null
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($path, [ref]$tokens, [ref]$errors)
if (@($errors).Count) { throw "Staging syntax errors: $($errors -join '; ')" }
$direct = @($ast.FindAll({ param($node)
    $node -is [System.Management.Automation.Language.CommandAst] -and
    $node.Extent.Text -match '^\s*&\s*\$(?:script:)?docker\b'
}, $true))
if ($direct.Count) { throw 'Staging still executes Docker without the bounded adapter' }
$source = [IO.File]::ReadAllText($path)
foreach ($guard in @("'--context','desktop-linux'", 'TIMEOUT_UNKNOWN_EFFECT:',
    "'image','load','--input'", "'image','tag'", "'run-reconcile'",
    "'up','--no-start','--no-deps'")) {
    if (-not $source.Contains($guard)) { throw "Missing staging safety guard: $guard" }
}
$definition = $ast.Find({ param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
    $node.Name -ceq 'Invoke-StagingDocker'
}, $true)
if (-not $definition) { throw 'Missing bounded staging Docker adapter' }
. ([scriptblock]::Create($definition.Extent.Text))
$script:docker = 'test-only-no-docker.exe'
$script:mode = 'success'
function Invoke-BoundedSiteArchitectProcess {
    param([string]$Executable, [string[]]$Arguments, [int]$TimeoutSeconds)
    $script:exe = $Executable
    $script:argv = $Arguments
    $script:deadline = $TimeoutSeconds
    switch ($script:mode) {
        'timeout' { return [pscustomobject]@{ timed_out=$true; error_kind='timeout'; exit_code=$null; elapsed_ms=30000; stdout=''; stderr='' } }
        'unknown' { return [pscustomobject]@{ timed_out=$false; error_kind='process_failed_unknown_effect'; exit_code=$null; elapsed_ms=7; stdout=''; stderr='' } }
        'nonzero' { return [pscustomobject]@{ timed_out=$false; error_kind=$null; exit_code=1; elapsed_ms=9; stdout=''; stderr='' } }
        default { return [pscustomobject]@{ timed_out=$false; error_kind=$null; exit_code=0; elapsed_ms=5; stdout="sha256:ci`n"; stderr='' } }
    }
}
$value = Invoke-StagingDocker -Arguments @('image','inspect','sha256:ci') -Stage 'test inspect' -TimeoutSeconds 12
if ($value -cne 'sha256:ci' -or $script:exe -cne 'test-only-no-docker.exe' -or
    $script:deadline -ne 12 -or
    ($script:argv -join '|') -cne '--context|desktop-linux|image|inspect|sha256:ci') {
    throw 'Staging adapter lost Docker context, argument separation, or deadline'
}
$script:mode = 'nonzero'
$allowed = Invoke-StagingDocker -Arguments @('image','inspect','missing') `
    -Stage 'inspect may be missing' -AllowedExitCodes @(0,1)
if ([string]$allowed -cne '') { throw 'Explicitly permitted missing image must have empty readback' }
foreach ($case in @(
    @{ mode='timeout'; code='TIMEOUT_UNKNOWN_EFFECT' },
    @{ mode='unknown'; code='TIMEOUT_UNKNOWN_EFFECT' },
    @{ mode='nonzero'; code='DOCKER_NO_GO' }
)) {
    $script:mode = $case.mode
    try {
        Invoke-StagingDocker -Arguments @('image','tag','old','new') -Stage 'mutating tag' | Out-Null
        throw "Staging $($case.mode) unexpectedly succeeded"
    } catch {
        if (-not $_.Exception.Message.StartsWith($case.code, [StringComparison]::Ordinal)) { throw }
        if ($_.Exception.Message -notmatch 'mutating tag' -or
            $_.Exception.Message -notmatch 'elapsed_ms=') { throw }
    }
}
Write-Output 'WINDOWS_STAGING_BOUNDED_DOCKER=PASS'
