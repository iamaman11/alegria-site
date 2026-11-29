#requires -Version 7.0
<#
Bounded native process execution shared by Docker CONTROL diagnostics and
guarded pilot lifecycle scripts. The helper itself never chooses a Docker
command, retries it, or recovers state after an unknown effect. No shell
interpolation. The caller enforces read-only versus mutating authorization.
#>

function Invoke-BoundedSiteArchitectProcess {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Executable,
        [Parameter(Mandatory)][string[]]$Arguments,
        # Optional private input (for the immutable catalog). Never put its
        # bytes on a process command line or include them in failure messages.
        [string]$StandardInput,
        [ValidateRange(1, 900)][int]$TimeoutSeconds = 10
    )

    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    $process = [System.Diagnostics.Process]::new()
    $started = $false
    $hasInput = $PSBoundParameters.ContainsKey('StandardInput')
    try {
        $start = [System.Diagnostics.ProcessStartInfo]::new()
        $start.FileName = $Executable
        $start.UseShellExecute = $false
        $start.CreateNoWindow = $true
        $start.RedirectStandardOutput = $true
        $start.RedirectStandardError = $true
        $start.RedirectStandardInput = $hasInput
        if ($hasInput) { $start.StandardInputEncoding = [Text.UTF8Encoding]::new($false, $true) }
        foreach ($argument in $Arguments) { [void]$start.ArgumentList.Add($argument) }
        $process.StartInfo = $start
        if (-not $process.Start()) { throw 'Native process could not start' }
        $started = $true

        # Drain both pipes concurrently; waiting before reading can deadlock
        # when an external CLI fills its redirected stderr pipe.
        $stdoutTask = $process.StandardOutput.ReadToEndAsync()
        $stderrTask = $process.StandardError.ReadToEndAsync()
        # A stdin-backed helper may wait forever for EOF. Write asynchronously,
        # then close its stdin, all under the same deadline as process exit.
        if ($hasInput) {
            $writeTask = $process.StandardInput.WriteAsync($StandardInput)
            $remaining = [Math]::Max(1, $TimeoutSeconds * 1000 - [int]$watch.ElapsedMilliseconds)
            if (-not $writeTask.Wait($remaining)) {
                try { $process.Kill($true); [void]$process.WaitForExit(2000) } catch {}
                return [PSCustomObject]@{
                    exit_code = $null; timed_out = $true; error_kind = 'timeout'
                    elapsed_ms = [int64]$watch.ElapsedMilliseconds
                    stdout = ''; stderr = ''
                }
            }
            $process.StandardInput.Close()
        }
        $remaining = [Math]::Max(1, $TimeoutSeconds * 1000 - [int]$watch.ElapsedMilliseconds)
        if (-not $process.WaitForExit($remaining)) {
            try {
                $process.Kill($true)
                [void]$process.WaitForExit(2000)
            } catch {
                # The engine's final state is unknown; never auto-retry.
            }
            return [PSCustomObject]@{
                exit_code = $null
                timed_out = $true
                error_kind = 'timeout'
                elapsed_ms = [int64]$watch.ElapsedMilliseconds
                stdout = ''
                stderr = ''
            }
        }

        # WaitForExit only proves that the CLI parent exited. A child process
        # can inherit redirected pipe handles and keep ReadToEndAsync pending
        # forever. Drain both streams under the SAME original deadline.
        $remaining = [Math]::Max(1, $TimeoutSeconds * 1000 - [int]$watch.ElapsedMilliseconds)
        $drainTask = [System.Threading.Tasks.Task]::WhenAll(
            [System.Threading.Tasks.Task[]]@($stdoutTask, $stderrTask))
        if (-not $drainTask.Wait($remaining)) {
            try { if (-not $process.HasExited) { $process.Kill($true); [void]$process.WaitForExit(2000) } } catch {}
            return [PSCustomObject]@{
                exit_code = $null
                timed_out = $true
                error_kind = 'timeout'
                elapsed_ms = [int64]$watch.ElapsedMilliseconds
                stdout = ''
                stderr = ''
            }
        }

        return [PSCustomObject]@{
            exit_code = $process.ExitCode
            timed_out = $false
            error_kind = $null
            elapsed_ms = [int64]$watch.ElapsedMilliseconds
            stdout = $stdoutTask.GetAwaiter().GetResult()
            stderr = $stderrTask.GetAwaiter().GetResult()
        }
    } catch {
        if ($started) {
            try { if (-not $process.HasExited) { $process.Kill($true); [void]$process.WaitForExit(2000) } } catch {}
        }
        return [PSCustomObject]@{
            exit_code = $null
            timed_out = $false
            error_kind = if ($started) { 'process_failed_unknown_effect' } else { 'start_failed' }
            elapsed_ms = [int64]$watch.ElapsedMilliseconds
            stdout = ''
            stderr = ''
        }
    } finally {
        $watch.Stop()
        $process.Dispose()
    }
}

function Resolve-SiteArchitectPilotNetwork([string]$Docker) {
    $context = @('--context', 'desktop-linux')
    $format = '{{index .Config.Labels "com.docker.compose.project"}}|{{json .NetworkSettings.Networks}}'
    $server = Invoke-BoundedSiteArchitectProcess -Executable $Docker -TimeoutSeconds 10 `
        -Arguments ($context + @('inspect','--type','container','--format',$format,'alegria_temporal'))
    if ($server.exit_code -ne 0) { throw 'Cannot inspect the installed Temporal server' }
    $project,$attached = $server.stdout.Trim() -split '\|',2
    if ($project -cnotmatch '^[a-z0-9][a-z0-9_-]+$') { throw 'Temporal server has no valid Compose project' }
    $network = "${project}_temporal_pure_control"
    if (-not ($attached | ConvertFrom-Json -AsHashtable).Contains($network)) {
        throw "Temporal server is not attached to $network"
    }
    $format = '{{.Internal}}|{{.Driver}}|{{index .Labels "com.docker.compose.project"}}|{{index .Labels "com.docker.compose.network"}}'
    $proof = Invoke-BoundedSiteArchitectProcess -Executable $Docker -TimeoutSeconds 10 `
        -Arguments ($context + @('network','inspect','--format',$format,$network))
    if ($proof.exit_code -ne 0 -or $proof.stdout.Trim() -cne "true|bridge|$project|temporal_pure_control") {
        throw "Temporal pilot network is not an internal bridge owned by $project"
    }
    return $network
}
