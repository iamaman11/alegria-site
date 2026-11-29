#requires -Version 7.0
<#
Pure decision + read-only Docker/Compose inspection for the two independent
siteArchitect pilot lifecycles. This script has NO top-level commands.

Important: local Docker image labels and IDs are NOT a GitHub attestation.
The plan is a preview, never authorization to run Install/Update or a Workflow.
#>

function Resolve-SiteArchitectPlanDecision {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$ExpectedImage,
        [Parameter(Mandatory)][string]$ExpectedProject,
        [Parameter(Mandatory)][string]$ExpectedService,
        [string]$ExpectedConfigHash,
        [string]$CandidateId,
        [object]$Observed,
        [switch]$RefreshForDependency
    )

    if (-not $CandidateId) {
        return [PSCustomObject]@{ action = 'blocked'; reason = 'candidate_image_missing_or_untrusted' }
    }
    if (-not $ExpectedConfigHash -or $ExpectedConfigHash -cnotmatch '^[a-f0-9]{64}$') {
        return [PSCustomObject]@{ action = 'blocked'; reason = 'compose_config_hash_unverified' }
    }
    if ($null -eq $Observed -or -not $Observed.present) {
        return [PSCustomObject]@{ action = 'blocked'; reason = 'managed_container_missing' }
    }
    if ($Observed.project -cne $ExpectedProject -or $Observed.service -cne $ExpectedService) {
        return [PSCustomObject]@{ action = 'blocked'; reason = 'foreign_compose_ownership' }
    }
    if ($Observed.oneoff -ine 'false') {
        return [PSCustomObject]@{ action = 'blocked'; reason = 'compose_oneoff_container_not_managed_service' }
    }
    if (-not $Observed.confined) {
        return [PSCustomObject]@{ action = 'blocked'; reason = 'container_confinement_mismatch' }
    }
    if ($Observed.state -cne 'running') {
        return [PSCustomObject]@{ action = 'blocked'; reason = 'container_state_requires_reconciliation' }
    }
    if ($Observed.health -ceq 'unhealthy') {
        return [PSCustomObject]@{ action = 'blocked'; reason = 'current_container_health_unhealthy' }
    }
    if ($RefreshForDependency) {
        return [PSCustomObject]@{ action = 'replace'; reason = 'shared_ingress_network_namespace_changes' }
    }
    if ($Observed.image -ceq $ExpectedImage -and $Observed.image_id -ceq $CandidateId -and
        $Observed.config_hash -ceq $ExpectedConfigHash) {
        if ($ExpectedService -cne 'cloudflared' -and $Observed.health -cne 'healthy') {
            return [PSCustomObject]@{ action = 'blocked'; reason = 'native_healthcheck_not_healthy' }
        }
        return [PSCustomObject]@{ action = 'no_op'; reason = 'same_image_identity_and_compose_config' }
    }
    return [PSCustomObject]@{ action = 'replace'; reason = 'image_or_compose_config_changed' }
}

function Invoke-SiteArchitectPlanDocker {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Docker,
        [Parameter(Mandatory)][string[]]$Arguments,
        [Parameter(Mandatory)][int]$TimeoutSeconds,
        [string]$Stage = 'read_only_inspect',
        [string]$StandardInput,
        [switch]$AllowMissing
    )

    $invocation = @{
        Executable = $Docker
        Arguments = $Arguments
        TimeoutSeconds = $TimeoutSeconds
    }
    if ($PSBoundParameters.ContainsKey('StandardInput')) {
        $invocation.StandardInput = $StandardInput
    }
    $result = Invoke-BoundedSiteArchitectProcess @invocation
    if ($result.timed_out) {
        throw "TIMEOUT_UNKNOWN_STATE at $Stage; no automatic retry"
    }
    if ($result.exit_code -ne 0) {
        # A missing exact object is expected during dry-run. A daemon/ACL/API
        # failure must not be misclassified as absence, even with exit 1.
        if ($AllowMissing -and $result.exit_code -eq 1 -and
            $result.stderr -match '(?m)\bNo such (?:image|object):') { return $null }
        throw "Read-only Docker inspection failed at $Stage (exit $($result.exit_code))"
    }
    return $result.stdout
}

function Assert-SiteArchitectLocalDockerTarget {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Docker,
        [Parameter(Mandatory)][int]$TimeoutSeconds
    )

    # A locally installed docker.exe may still target an entirely different
    # daemon. An explicit environment override is not an operator-approved
    # Windows B endpoint, even when it happens to name a local pipe.
    foreach ($key in @('DOCKER_HOST','DOCKER_CONTEXT','DOCKER_CONFIG','DOCKER_TLS_VERIFY','DOCKER_CERT_PATH')) {
        if ([Environment]::GetEnvironmentVariable($key)) {
            throw "Docker target environment override present: $key"
        }
    }
    $context = (Invoke-SiteArchitectPlanDocker -Docker $Docker -TimeoutSeconds $TimeoutSeconds `
        -Stage 'docker_context_name' -Arguments @('context','show')).Trim()
    if ($context -cne 'desktop-linux') {
        throw 'Docker context must be the local Docker Desktop Linux Engine context'
    }
    $endpoint = (Invoke-SiteArchitectPlanDocker -Docker $Docker -TimeoutSeconds $TimeoutSeconds `
        -Stage 'docker_context_endpoint' -Arguments @('context','inspect',$context,
            '--format','{{.Endpoints.docker.Host}}')).Trim()
    if ($endpoint -cne 'npipe:////./pipe/dockerDesktopLinuxEngine') {
        throw 'Docker endpoint is not the approved local Windows named pipe'
    }
    $identity = (Invoke-SiteArchitectPlanDocker -Docker $Docker -TimeoutSeconds $TimeoutSeconds `
        -Stage 'docker_desktop_linux_identity' `
        -Arguments @('info','--format','{{.Name}}|{{.OSType}}|{{.OperatingSystem}}')).Trim()
    if ($identity -cne 'docker-desktop|linux|Docker Desktop') {
        throw 'Docker Engine is not the observed Windows B Docker Desktop Linux engine'
    }
    return [PSCustomObject]@{ context = $context; endpoint = $endpoint; engine = $identity }
}

function Read-SiteArchitectPlanComposeHashes {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Docker,
        [Parameter(Mandatory)][string]$RepoRoot,
        [Parameter(Mandatory)][string]$Project,
        [Parameter(Mandatory)][string]$ComposeFile,
        [Parameter(Mandatory)][int]$TimeoutSeconds,
        [Parameter(Mandatory)][string[]]$ExpectedServices,
        [string]$IngressNetworkNamespaceId
    )

    # Compose configuration parsing is read-only. Its sha256 service hashes
    # make a no-op claim dependent on exact desired config, not tag alone.
    $arguments = @('compose', '-p', $Project, '--project-directory', $RepoRoot,
        '-f', $ComposeFile, 'config', '--hash', '*')
    $invocation = @{
        Docker = $Docker
        TimeoutSeconds = $TimeoutSeconds
        Stage = "compose_config_hash_$Project"
        Arguments = $arguments
    }
    if ($PSBoundParameters.ContainsKey('IngressNetworkNamespaceId')) {
        # Compose resolves network_mode: service:signed-ingress to the *current*
        # container ID before hashing the running cloudflared service. Its
        # unexpanded `config --hash` would falsely request a recreation after
        # every successful Install. Project the same effective namespace through
        # stdin: no temporary files, Docker writes or ignored config changes.
        if ($Project -cne 'alegria-site-architect-transport' -or
            ((@($ExpectedServices | Sort-Object) -join ',') -cne 'cloudflared,signed-ingress') -or
            $IngressNetworkNamespaceId -cnotmatch '^[a-f0-9]{64}$') {
            throw 'Invalid target for effective cloudflared Compose hash'
        }
        $source = [IO.File]::ReadAllText($ComposeFile)
        $marker = 'network_mode: "service:signed-ingress"'
        if ([regex]::Matches($source, [regex]::Escape($marker)).Count -ne 1) {
            throw 'Unexpected cloudflared network namespace declaration; refuse hash projection'
        }
        $invocation.Arguments = @('compose', '-p', $Project, '--project-directory', $RepoRoot,
            '-f', '-', 'config', '--hash', '*')
        $invocation.StandardInput = $source.Replace($marker,
            ('network_mode: "container:' + $IngressNetworkNamespaceId + '"'))
    }
    $stdout = Invoke-SiteArchitectPlanDocker @invocation
    $hashes = @{}
    foreach ($line in @($stdout -split '\r?\n' | Where-Object { $_ -ne '' })) {
        if ($line -cnotmatch '^(?<service>[a-z0-9][a-z0-9_-]*)\s+(?<hash>[a-f0-9]{64})$') {
            throw "Unexpected Compose config hash format for $Project"
        }
        if ($hashes.ContainsKey($Matches.service)) { throw 'Duplicate Compose config hash service' }
        $hashes[$Matches.service] = $Matches.hash
    }
    if ($hashes.Count -ne $ExpectedServices.Count -or
        @($ExpectedServices | Where-Object { -not $hashes.ContainsKey($_) }).Count -gt 0) {
        throw "Compose source service allowlist mismatch for $Project"
    }
    return $hashes
}

function Read-SiteArchitectEffectiveConnectorHash {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Docker,
        [Parameter(Mandatory)][string]$RepoRoot,
        [Parameter(Mandatory)][string]$RequestedSha,
        [Parameter(Mandatory)][string]$IngressId,
        [Parameter(Mandatory)][int]$TimeoutSeconds
    )

    # The first transport hash is computed while the requested image SHA is
    # in scope. The runtime-namespace hash is computed later, after that
    # scope has ended; Compose still requires the same explicit interpolation.
    if ($RequestedSha -cnotmatch '^[a-f0-9]{40}$') {
        throw 'Effective connector hash requires an exact image SHA'
    }
    $previous = [Environment]::GetEnvironmentVariable('SITE_ARCHITECT_PG_IMAGE_SHA')
    try {
        $env:SITE_ARCHITECT_PG_IMAGE_SHA = $RequestedSha
        $hashes = Read-SiteArchitectPlanComposeHashes -Docker $Docker -RepoRoot $RepoRoot `
            -Project 'alegria-site-architect-transport' `
            -ComposeFile (Join-Path $RepoRoot 'infra/site_architect/compose.transport-pilot.yml') `
            -TimeoutSeconds $TimeoutSeconds -ExpectedServices @('signed-ingress','cloudflared') `
            -IngressNetworkNamespaceId $IngressId
        return $hashes.cloudflared
    } finally {
        Restore-SiteArchitectPlanEnvironment -Name 'SITE_ARCHITECT_PG_IMAGE_SHA' -Original $previous
    }
}

function Restore-SiteArchitectPlanEnvironment {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Name,
        # [string] silently coerces a missing env value to "" at parameter
        # binding time. Keep the original null identity until restoration.
        [AllowNull()][object]$Original
    )

    # PowerShell's .NET overload binding can convert $null to an empty string
    # for SetEnvironmentVariable. Preserve *absence* rather than adding a new
    # empty process variable to a read-only diagnostic invocation.
    if ($null -eq $Original) {
        Remove-Item -LiteralPath ('Env:' + $Name) -ErrorAction SilentlyContinue
    } else {
        [Environment]::SetEnvironmentVariable($Name, [string]$Original)
    }
}

function Invoke-SiteArchitectReadOnlyPlan {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Docker,
        [Parameter(Mandatory)][string]$RepoRoot,
        [string]$RequestedSha,
        [Parameter(Mandatory)][int]$TimeoutSeconds,
        [string]$LocalCheckoutSha = 'unavailable'
    )

    $report = [PSCustomObject]@{
        schema_revision = 1
        action = 'plan'
        status = 'plan_no_go'
        requested_sha = $RequestedSha
        local_checkout_sha = $LocalCheckoutSha
        source_provenance = 'local_tags_and_labels_only_github_attestation_not_verified'
        checks = @()
        components = @()
        replace_count = 0
        no_op_count = 0
        safe_to_apply = $false
        ready_to_start = $false
        operator_admission = 'not_checked'
        temporal_history = 'not_checked'
        authenticated_principal = 'not_checked'
        next_action = 'Use signed GitHub artifact verification and guarded individual installers after review; this read-only plan never grants authorization.'
        failure = $null
    }
    try {
        if ($RequestedSha -cnotmatch '^[a-f0-9]{40}$') {
            throw 'Plan requires -Commit <40-character GitHub image source SHA>'
        }
        if ($LocalCheckoutSha -cnotmatch '^[a-f0-9]{40}$') {
            throw 'Local checkout source SHA unavailable; cannot identify desired Compose source'
        }
        $git = Get-Command 'git' -ErrorAction SilentlyContinue
        if (-not $git) { throw 'Git required to verify local Plan source integrity' }
        $gitPaths = @('infra/local/windows_site_architect_control.ps1',
            'infra/local/windows_site_architect_plan.ps1',
            'infra/local/windows_site_architect_process.ps1',
            'infra/local/windows_site_architect_transport.ps1',
            'infra/local/windows_site_architect_pure_owners.ps1',
            'infra/site_architect/compose.transport-pilot.yml',
            'infra/site_architect/compose.pure-owners-pilot.yml')
        $sourceState = Invoke-BoundedSiteArchitectProcess -Executable $git.Source `
            -Arguments (@('-C',$RepoRoot,'status','--porcelain','--') + $gitPaths) `
            -TimeoutSeconds $TimeoutSeconds
        if ($sourceState.timed_out -or $sourceState.exit_code -ne 0 -or $sourceState.stdout.Trim()) {
            throw 'Plan source/Compose files are dirty, unreadable or timed out'
        }
        $report.checks += [PSCustomObject]@{ name='local_plan_source_clean'; result='pass' }
        if (-not (Test-Path -LiteralPath $Docker -PathType Leaf)) {
            throw 'Native Docker CLI missing; do not infer state from stale inventory'
        }
        $target = Assert-SiteArchitectLocalDockerTarget -Docker $Docker -TimeoutSeconds $TimeoutSeconds
        $report.checks += [PSCustomObject]@{
            name = 'exact_local_docker_target'
            result = 'pass'
            context = $target.context
            endpoint = $target.endpoint
            engine_identity = $target.engine
        }

        $ownerProject = 'alegria-site-architect-owners'
        $transportProject = 'alegria-site-architect-transport'
        $expected = @(
            [PSCustomObject]@{ name='alegria_site_architect_acquisition_pilot_v1'; service='acquisition'; project=$ownerProject; image=('alegria-site-architect-acquisition:' + $RequestedSha); kind='native'; entry='["/usr/local/bin/temporal_acquisition_pure"]' },
            [PSCustomObject]@{ name='alegria_site_architect_orchestrator_pilot_v1'; service='orchestrator'; project=$ownerProject; image=('alegria-site-architect-orchestrator:' + $RequestedSha); kind='native'; entry='["/usr/local/bin/temporal_orchestrator"]' },
            [PSCustomObject]@{ name='alegria_site_architect_ingress_pilot_v2'; service='signed-ingress'; project=$transportProject; image=('alegria-site-architect-pg:' + $RequestedSha); kind='native'; entry='["/usr/local/bin/temporal_pg_effects"]' },
            [PSCustomObject]@{ name='alegria_site_architect_cloudflared_pilot_v2'; service='cloudflared'; project=$transportProject; image='cloudflare/cloudflared:2026.11.2'; kind='vendor'; entry=$null }
        )

        # Compute exact proposed Compose config hashes using source, pinned
        # image SHA and catalogue volume name. None of these env values is a secret.
        $oldOwnerSha = [Environment]::GetEnvironmentVariable('SITE_ARCHITECT_OWNER_IMAGE_SHA')
        $oldCatalogue = [Environment]::GetEnvironmentVariable('SITE_ARCHITECT_OWNER_CATALOG_VOLUME')
        $oldPgSha = [Environment]::GetEnvironmentVariable('SITE_ARCHITECT_PG_IMAGE_SHA')
        $oldPilotNetwork = [Environment]::GetEnvironmentVariable('SITE_ARCHITECT_PILOT_NETWORK')
        $pilotNetwork = Resolve-SiteArchitectPilotNetwork $Docker
        try {
            $env:SITE_ARCHITECT_PILOT_NETWORK = $pilotNetwork
            $env:SITE_ARCHITECT_OWNER_IMAGE_SHA = $RequestedSha
            $env:SITE_ARCHITECT_OWNER_CATALOG_VOLUME = 'alegria_site_architect_catalog_pilot_' + $RequestedSha
            $env:SITE_ARCHITECT_PG_IMAGE_SHA = $RequestedSha
            $ownersHashes = Read-SiteArchitectPlanComposeHashes -Docker $Docker -RepoRoot $RepoRoot `
                -Project $ownerProject -ComposeFile (Join-Path $RepoRoot 'infra/site_architect/compose.pure-owners-pilot.yml') `
                -TimeoutSeconds $TimeoutSeconds -ExpectedServices @('acquisition','orchestrator')
            $transportHashes = Read-SiteArchitectPlanComposeHashes -Docker $Docker -RepoRoot $RepoRoot `
                -Project $transportProject -ComposeFile (Join-Path $RepoRoot 'infra/site_architect/compose.transport-pilot.yml') `
                -TimeoutSeconds $TimeoutSeconds -ExpectedServices @('signed-ingress','cloudflared')
        } finally {
            Restore-SiteArchitectPlanEnvironment 'SITE_ARCHITECT_OWNER_IMAGE_SHA' $oldOwnerSha
            Restore-SiteArchitectPlanEnvironment 'SITE_ARCHITECT_OWNER_CATALOG_VOLUME' $oldCatalogue
            Restore-SiteArchitectPlanEnvironment 'SITE_ARCHITECT_PG_IMAGE_SHA' $oldPgSha
            Restore-SiteArchitectPlanEnvironment 'SITE_ARCHITECT_PILOT_NETWORK' $oldPilotNetwork
        }

        $allVolumes = Invoke-SiteArchitectPlanDocker -Docker $Docker -TimeoutSeconds $TimeoutSeconds `
            -Stage 'named_volume_inventory' -Arguments @('volume','ls','--format','{{.Name}}')
        $availableVolumes = @($allVolumes -split '\r?\n' | Where-Object { $_ -ne '' })
        $neededVolumes = @('alegria_site_architect_signed_private_pilot_v2',
            'alegria_site_architect_connector_private_pilot_v2',
            'alegria_site_architect_intents_pilot_v2')
        $missingVolumes = @($neededVolumes | Where-Object { $_ -cnotin $availableVolumes })
        $report.checks += [PSCustomObject]@{
            name = 'external_volume_inventory'
            result = if ($missingVolumes.Count) { 'missing_required_private_volume' } else { 'pass' }
            missing = $missingVolumes
        }
        # The immutable catalog for a NEW owner SHA is intentionally staged
        # inside its guarded Update, not before the read-only Plan. Model that
        # exact future action without changing the target or blocking preview.
        $catalog = 'alegria_site_architect_catalog_pilot_' + $RequestedSha
        $report.checks += [PSCustomObject]@{
            name = 'target_owner_catalog'
            result = if ($catalog -cnotin $availableVolumes) { 'planned_create_exact_catalog' } else { 'pass' }
            target = $catalog
        }

        foreach ($project in @($ownerProject,$transportProject)) {
            $raw = Invoke-SiteArchitectPlanDocker -Docker $Docker -TimeoutSeconds $TimeoutSeconds `
                -Stage "compose_project_inventory_$project" -Arguments @('ps','--all',
                    '--filter', ('label=com.docker.compose.project=' + $project), '--format','{{.Names}}')
            $present = @($raw -split '\r?\n' | Where-Object { $_ -ne '' })
            $allowed = @($expected | Where-Object { $_.project -ceq $project } | ForEach-Object { $_.name })
            $orphaned = @($present | Where-Object { $_ -cnotin $allowed })
            $report.checks += [PSCustomObject]@{
                name = "compose_ownership_$project"
                result = if ($orphaned.Count) { 'foreign_orphan_present' } else { 'pass' }
                unlisted_containers = $orphaned
            }
        }

        $planning = @()
        $ingressCurrentId = $null
        foreach ($service in $expected) {
            $candidateId = $null
            $candidateContract = 'image_missing'
            $imageRaw = Invoke-SiteArchitectPlanDocker -Docker $Docker -TimeoutSeconds $TimeoutSeconds `
                -Stage "candidate_image_$($service.service)" -AllowMissing `
                -Arguments @('image','inspect',$service.image,'--format','{{json .}}')
            if ($imageRaw) {
                $img = $imageRaw | ConvertFrom-Json
                $candidateId = [string]$img.Id
                $candidateContract = 'verified_local_metadata_only'
                if ($candidateId -cnotmatch '^sha256:[a-f0-9]{64}$') {
                    $candidateId = $null
                    $candidateContract = 'invalid_image_id'
                }
                if ($service.kind -eq 'native') {
                    $label = [string]$img.Config.Labels.'by.alegria.source-head-sha'
                    $healthContract = [string]$img.Config.Labels.'by.alegria.site-architect-healthcheck-v1'
                    $entry = ConvertTo-Json -InputObject @($img.Config.Entrypoint) -Compress
                    # The updated Compose files invoke the versioned native
                    # --healthcheck. Old candidate images (including 2e1371)
                    # do not implement it; refuse their deployment preview.
                    if ($label -cne $RequestedSha) {
                        $candidateContract = 'source_sha_label_mismatch'
                        $candidateId = $null
                    } elseif ($entry -cne $service.entry) {
                        $candidateContract = 'unexpected_native_entrypoint'
                        $candidateId = $null
                    } elseif ($healthContract -cne 'true') {
                        $candidateContract = 'versioned_native_healthcheck_missing'
                        $candidateId = $null
                    }
                }
            }

            $observed = $null
            $currentRaw = Invoke-SiteArchitectPlanDocker -Docker $Docker -TimeoutSeconds $TimeoutSeconds `
                -Stage "container_$($service.service)" -AllowMissing `
                -Arguments @('inspect',$service.name,'--format','{{json .}}')
            if ($currentRaw) {
                $current = $currentRaw | ConvertFrom-Json
                $ports = @($current.HostConfig.PortBindings.PSObject.Properties)
                $confined = -not $current.HostConfig.Privileged -and
                    [bool]$current.HostConfig.ReadonlyRootfs -and
                    @($current.HostConfig.CapDrop) -contains 'ALL' -and $ports.Count -eq 0
                $network = [string]$current.HostConfig.NetworkMode
                $mounts = @($current.Mounts)
                if ($service.service -in @('acquisition','orchestrator')) {
                    $confined = $confined -and $network -ceq $pilotNetwork
                }
                if ($service.service -ceq 'orchestrator') {
                    # Current volume belongs to the CURRENT owner build,
                    # which is expected to differ before an update. Comparing
                    # it to the requested build would falsely classify a safe
                    # replacement as foreign/unmanaged.
                    $oldImage = [string]$current.Config.Image
                    if ($oldImage -cmatch '^alegria-site-architect-orchestrator:(?<oldSha>[a-f0-9]{40})$') {
                        $catalogVolume = 'alegria_site_architect_catalog_pilot_' + $Matches.oldSha
                        $confined = $confined -and @($mounts | Where-Object {
                            $_.Name -ceq $catalogVolume -and $_.Destination -ceq '/etc/alegria' -and -not $_.RW
                        }).Count -eq 1
                    } else { $confined = $false }
                }
                if ($service.service -ceq 'signed-ingress') {
                    $ingressCurrentId = [string]$current.Id
                    $confined = $confined -and $network -ceq 'alegria_site_architect_private_pilot_v2'
                    $confined = $confined -and @($mounts | Where-Object {
                        $_.Name -ceq 'alegria_site_architect_signed_private_pilot_v2' -and
                        $_.Destination -ceq '/run/secret' -and -not $_.RW
                    }).Count -eq 1
                    $confined = $confined -and @($mounts | Where-Object {
                        $_.Name -ceq 'alegria_site_architect_intents_pilot_v2' -and
                        $_.Destination -ceq '/run/intents' -and -not $_.RW
                    }).Count -eq 1
                }
                if ($service.service -ceq 'cloudflared') {
                    $confined = $confined -and $ingressCurrentId -and
                        $network -ceq ('container:' + $ingressCurrentId)
                    $confined = $confined -and @($mounts | Where-Object {
                        $_.Name -ceq 'alegria_site_architect_connector_private_pilot_v2' -and
                        $_.Destination -ceq '/run/secret' -and -not $_.RW
                    }).Count -eq 1
                }
                $observed = [PSCustomObject]@{
                    present = $true
                    image = [string]$current.Config.Image
                    image_id = [string]$current.Image
                    project = [string]$current.Config.Labels.'com.docker.compose.project'
                    service = [string]$current.Config.Labels.'com.docker.compose.service'
                    oneoff = [string]$current.Config.Labels.'com.docker.compose.oneoff'
                    config_hash = [string]$current.Config.Labels.'com.docker.compose.config-hash'
                    state = [string]$current.State.Status
                    health = if ($current.State.Health) { [string]$current.State.Health.Status } else { 'none' }
                    confined = [bool]$confined
                }
            }

            $hashes = if ($service.project -ceq $ownerProject) { $ownersHashes } else { $transportHashes }
            $expectedHash = $hashes[$service.service]
            if ($service.service -ceq 'cloudflared' -and
                $ingressCurrentId -cmatch '^[a-f0-9]{64}$') {
                # Only the connector uses the runtime-resolved ingress ID.
                # If ingress must be replaced, the dependency rule below still
                # requests a connector refresh even when its current hash fits.
                $expectedHash = Read-SiteArchitectEffectiveConnectorHash -Docker $Docker `
                    -RepoRoot $RepoRoot -RequestedSha $RequestedSha `
                    -IngressId $ingressCurrentId -TimeoutSeconds $TimeoutSeconds
            }
            $decision = Resolve-SiteArchitectPlanDecision -ExpectedImage $service.image `
                -ExpectedProject $service.project -ExpectedService $service.service `
                -ExpectedConfigHash $expectedHash -CandidateId $candidateId -Observed $observed
            $planning += [PSCustomObject]@{
                name = $service.name
                service = $service.service
                project = $service.project
                expected_image = $service.image
                installed_image = if ($observed) { $observed.image } else { $null }
                observed_id = if ($observed) { $observed.image_id } else { $null }
                candidate_id = $candidateId
                candidate_contract = $candidateContract
                action = $decision.action
                reason = $decision.reason
            }
        }

        # cloudflared shares the *exact* signed-ingress network namespace.
        # Replacing ingress requires coordinating cloudflared's namespace,
        # even if the cloudflared image and its own Compose hash did not change.
        $ingressPlan = @($planning | Where-Object { $_.service -ceq 'signed-ingress' })[0]
        $cloudflaredPlan = @($planning | Where-Object { $_.service -ceq 'cloudflared' })[0]
        if ($ingressPlan.action -eq 'replace' -and $cloudflaredPlan.action -eq 'no_op') {
            $cloudflaredPlan.action = 'replace'
            $cloudflaredPlan.reason = 'shared_ingress_network_namespace_changes'
        }
        $report.components = $planning
        $report.replace_count = @($planning | Where-Object { $_.action -eq 'replace' }).Count
        $report.no_op_count = @($planning | Where-Object { $_.action -eq 'no_op' }).Count

        $blockers = @($report.checks | Where-Object {
            $_.result -notin @('pass','planned_create_exact_catalog')
        }).Count -gt 0 -or
            @($planning | Where-Object { $_.action -eq 'blocked' }).Count -gt 0
        if ($blockers) {
            $report.status = 'plan_no_go'
            $report.next_action = 'Resolve missing volumes, foreign containers, image labels or unhealthy states; use guarded individual installers only after verified provenance.'
        } elseif ($report.replace_count -eq 0) {
            $report.status = 'plan_noop_readonly'
            $report.next_action = 'All four observed images/configs match; do not recreate unchanged containers. Independently verify authorization for any operation.'
        } else {
            $report.status = 'plan_changes_required_unverified'
            $report.next_action = 'Review exact changed containers and signed GitHub release evidence; independently guard Temporal workflows/private intents before cutover.'
        }
    } catch {
        $report.status = 'plan_no_go'
        $report.failure = $_.Exception.Message
        $report.next_action = 'No changes permitted; reconcile source, Docker API and exact owner/Compose identity before repeating the read-only plan.'
    }

    return $report
}
