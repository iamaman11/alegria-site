#requires -Version 7.0
<#
ACQ-01 offline preparation on Windows B. This is deliberately NOT an
authorization or a Temporal Start. A GitHub-built Acquisition owner exports
its compiled, zero-provider synthetic fixture with network disabled.

Plan is read-only. ExportFixture writes exactly one new private JSON file,
idempotently, and never reads or creates SQL credentials/roles/approvals/grants.
The seven independent SQL LOGIN owners and real authenticated human approval
must be provisioned through separate channels (see infra/site_architect/README.md).
#>
[CmdletBinding()]
param(
    [ValidateSet('Plan', 'ExportFixture')][string]$Action = 'Plan',
    [Parameter(Mandatory)][ValidatePattern('^[a-f0-9]{40}$')][string]$SourceSha,
    [string]$InputPath,
    [string]$OutputPath,
    [string]$HomeOnB = 'B:\Alegria'
)

$ErrorActionPreference = 'Stop'
$docker = Join-Path $HomeOnB 'docker\app\resources\bin\docker.exe'
$privateRoot = Join-Path $HomeOnB 'runtime\site-architect-pilot'
$image = "alegria-site-architect-acquisition:$SourceSha"
$owner = 'alegria_site_architect_acquisition_pilot_v1'
. (Join-Path $PSScriptRoot 'windows_site_architect_process.ps1')
if (-not (Test-Path -LiteralPath $docker -PathType Leaf)) {
    throw 'Expected native Docker CLI is absent on B:'
}
if ($env:DOCKER_HOST -or ($env:DOCKER_CONTEXT -and $env:DOCKER_CONTEXT -cne 'desktop-linux')) {
    throw 'Unexpected Docker endpoint override; use the verified desktop-linux context'
}
$isolatedNetwork = Resolve-SiteArchitectPilotNetwork $docker

function Invoke-PilotDocker {
    param(
        [Parameter(Mandatory)][string[]]$Arguments,
        [Parameter(Mandatory)][string]$Stage,
        [ValidateRange(1,900)][int]$TimeoutSeconds = 10,
        [string]$StandardInput
    )
    $processOptions = @{}
    if ($PSBoundParameters.ContainsKey('StandardInput')) {
        $processOptions.StandardInput = $StandardInput
    }
    $result = Invoke-BoundedSiteArchitectProcess -Executable $script:docker `
        -Arguments (@('--context','desktop-linux') + $Arguments) -TimeoutSeconds $TimeoutSeconds @processOptions
    $elapsed = "elapsed_ms=$($result.elapsed_ms)"
    if ($result.timed_out -or $result.error_kind -in @('timeout','process_failed_unknown_effect')) {
        throw "TIMEOUT_UNKNOWN_EFFECT: $Stage ($elapsed); inspect exact Docker state before any retry"
    }
    if ($result.error_kind -or $result.exit_code -ne 0) {
        throw "DOCKER_NO_GO: $Stage ($elapsed); exit=$($result.exit_code) reason=$($result.error_kind)"
    }
    return $result.stdout.Trim()
}
function Assert-ImageAndOwner {
    $imageJson = Invoke-PilotDocker -Arguments @('image','inspect',$script:image,'--format','{{json .}}') `
        -Stage 'inspect exact GitHub-built Acquisition image'
    $imageInfo = $imageJson | ConvertFrom-Json
    if ($imageInfo.Config.Labels.'by.alegria.source-head-sha' -cne $SourceSha -or
        (@($imageInfo.Config.Entrypoint) -join ',') -cne '/usr/local/bin/temporal_acquisition_pure') {
        throw 'Acquisition image is not the exact attested native GitHub owner'
    }
    $ownerJson = Invoke-PilotDocker -Arguments @('inspect',$script:owner,'--format','{{json .}}') `
        -Stage 'inspect independent native Acquisition owner'
    $ownerInfo = $ownerJson | ConvertFrom-Json
    if ($ownerInfo.State.Running -ne $true -or
        $ownerInfo.Config.Image -cne $script:image -or
        $ownerInfo.Image -cne $imageInfo.Id -or
        $ownerInfo.State.Health.Status -cne 'healthy' -or
        $ownerInfo.Config.Labels.'com.docker.compose.project' -cne 'alegria-site-architect-owners' -or
        $ownerInfo.HostConfig.NetworkMode -cne $script:isolatedNetwork -or
        $ownerInfo.HostConfig.ReadonlyRootfs -ne $true -or
        $ownerInfo.HostConfig.Privileged -eq $true -or
        @($ownerInfo.HostConfig.CapDrop) -notcontains 'ALL' -or
        @($ownerInfo.HostConfig.PortBindings.PSObject.Properties).Count -gt 0) {
        throw 'Acquisition owner is absent, unpinned or not isolated'
    }
    $networkInternal = Invoke-PilotDocker -Arguments @('network','inspect',$script:isolatedNetwork,'--format','{{.Internal}}') `
        -Stage 'inspect isolated native owner network'
    if ($networkInternal -cne 'true') { throw 'Acquisition owner network is not internal-only' }
}
function Resolve-PrivatePath([string]$Path, [bool]$MustExist) {
    if ([string]::IsNullOrWhiteSpace($Path)) { throw 'Private input and output paths are required' }
    $root = [IO.Path]::GetFullPath($script:privateRoot)
    $full = [IO.Path]::GetFullPath($Path)
    $prefix = $root.TrimEnd([IO.Path]::DirectorySeparatorChar) + [IO.Path]::DirectorySeparatorChar
    if (-not $full.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Private paths must be beneath B:\Alegria\runtime\site-architect-pilot'
    }
    $directory = [IO.Path]::GetDirectoryName($full)
    if (-not [string]::Equals($directory, $root, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Use immediate children of the dedicated private pilot folder (no nested links)'
    }
    foreach ($itemPath in @($root, $full)) {
        if (Test-Path -LiteralPath $itemPath) {
            $item = Get-Item -LiteralPath $itemPath -Force
            if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                throw "Private path cannot be a link: $itemPath"
            }
        }
    }
    if (-not (Test-Path -LiteralPath $root -PathType Container)) {
        throw 'Private pilot folder must be created and ACL-reviewed independently'
    }
    if ($MustExist -and -not (Test-Path -LiteralPath $full -PathType Leaf)) {
        throw "Required private file does not exist: $full"
    }
    return $full
}
function Assert-PrivateFolderAcl {
    # Never put a one-step intent in a directory readable by ordinary users.
    # The dedicated folder must be operator-provisioned with its own DACL.
    $acl = Get-Acl -LiteralPath $script:privateRoot
    if (-not $acl.AreAccessRulesProtected) {
        throw 'Private pilot directory must disable inherited ACLs before fixture export'
    }
    foreach ($rule in $acl.Access) {
        $principal = $rule.IdentityReference.Value
        if ($rule.AccessControlType -ne [Security.AccessControl.AccessControlType]::Allow) { continue }
        if ($principal -match '(?i)(^|\\)(everyone|users|authenticated users|guests)$' -or
            $principal -eq 'S-1-1-0' -or $principal -eq 'S-1-5-11' -or
            $principal -eq 'S-1-5-32-545') {
            throw "Private pilot directory grants broad access: $principal"
        }
    }
}
function Assert-OfflineFixture([object]$Fixture) {
    if ($Fixture.schema_revision -ne 1 -or
        $Fixture.status -cne 'synthetic_fixture_not_authorized_not_started' -or
        $Fixture.build_id -cne $SourceSha -or
        $Fixture.tenant_id -cne 'site-architect-pilot' -or
        $Fixture.operation.id -cne 'acquisition.classify_source_page' -or
        $Fixture.operation.revision -ne 1 -or
        $Fixture.source_snapshot.url -cne 'https://ci-native-source.example.test/approved-directory' -or
        $Fixture.resource_limits.max_provider_requests -ne 0 -or
        $Fixture.resource_limits.max_effect_dispatches -ne 0 -or
        $Fixture.resource_limits.max_charge_minor_units -ne 0 -or
        @($Fixture.run.plan.nodes).Count -ne 1 -or
        @($Fixture.run.plan.allowed_effects).Count -ne 0 -or
        $Fixture.source_issuer_intent.run.plan.hash -cne $Fixture.run.plan.hash -or
        $Fixture.request_issuer_intent.run.plan.hash -cne $Fixture.run.plan.hash -or
        $Fixture.private_start_intent.intent.run.plan.hash -cne $Fixture.run.plan.hash) {
        throw 'Offline native fixture violated the sealed zero-provider shape'
    }
}

Assert-ImageAndOwner
if ($Action -eq 'Plan') {
    Write-Output "PILOT=OFFLINE_EXPORT_READY ACQ01_ACCEPTED=NO IMAGE=$image NETWORK=INTERNAL OWNER=RUNNING"
    Write-Output 'FIXTURE=NOT_EXPORTED SQL_LOGIN=INDEPENDENT_DBA_ACTION USER_APPROVAL=REQUIRED'
    Write-Output 'SOURCE_EVIDENCE=REQUIRED GRANT=NOT_ISSUED TEMPORAL_START=NOT_PERFORMED'
    exit 0
}

$privateInput = Resolve-PrivatePath $InputPath $true
$privateOutput = Resolve-PrivatePath $OutputPath $false
if ([string]::Equals($privateInput, $privateOutput, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Private fixture output must not overwrite input'
}
if ([IO.Path]::GetExtension($privateInput) -cne '.json' -or [IO.Path]::GetExtension($privateOutput) -cne '.json') {
    throw 'Pilot private inputs and outputs must be .json files'
}
Assert-PrivateFolderAcl
$inputStream = [IO.File]::Open($privateInput, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
try {
    if ($inputStream.Length -gt 4096) { throw 'Native fixture input exceeds 4 KiB' }
    $reader = [IO.StreamReader]::new($inputStream, [Text.UTF8Encoding]::new($false, $true), $false)
    try { $fixtureInput = $reader.ReadToEnd() }
    finally { $reader.Dispose() }
} finally { $inputStream.Dispose() }

$fixtureContainer = 'alegria_site_architect_fixture_' + [guid]::NewGuid().ToString('N')
$json = Invoke-PilotDocker -Arguments @('run','--rm','-i','--pull','never','--name',$fixtureContainer,
    '--network','none','--read-only','--cap-drop','ALL',
    '--security-opt','no-new-privileges','--pids-limit','64','--memory','256m',
    '--env',"WORKER_BUILD_ID=$SourceSha",
    $image,'--export-pilot-classify-fixture-v1','-') `
    -Stage "export native synthetic fixture container=$fixtureContainer" -TimeoutSeconds 30 `
    -StandardInput $fixtureInput
if ([Text.Encoding]::UTF8.GetByteCount($json) -gt 262144) {
    throw 'Native fixture output unexpectedly large'
}
$fixture = $json | ConvertFrom-Json
Assert-OfflineFixture $fixture

if (Test-Path -LiteralPath $privateOutput) {
    $previous = [IO.File]::ReadAllText($privateOutput)
    if ($previous -cne $json) { throw 'Existing fixture differs; use a new filename and unique IDs' }
    Write-Output "FIXTURE=ALREADY_PRESENT SOURCE_SHA=$SourceSha RUN_ID=$($fixture.run_id)"
    exit 0
}

# CreateNew is atomic and never overwrites an existing output. The operator
# owns the protected folder; the script cannot loosen its ACL or issue grants.
$file = [IO.FileStream]::new($privateOutput, [IO.FileMode]::CreateNew,
    [IO.FileAccess]::Write, [IO.FileShare]::None)
try {
    $writer = [IO.StreamWriter]::new($file, [Text.UTF8Encoding]::new($false))
    try { $writer.Write($json); $writer.Flush() }
    finally { $writer.Dispose() }
} finally { $file.Dispose() }
Write-Output "FIXTURE=EXPORTED_NOT_AUTHORIZED SOURCE_SHA=$SourceSha RUN_ID=$($fixture.run_id)"
Write-Output 'ACQ01_ACCEPTED=NO SOURCE_ATTESTATION=REQUIRED APPROVAL=REQUIRED ONE_USE_GRANT=REQUIRED TEMPORAL_START=NOT_PERFORMED'
