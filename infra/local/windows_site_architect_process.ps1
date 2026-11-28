#requires -Version 7.0
<#
Bounded native process execution for read-only Docker CONTROL diagnostics.
No shell interpolation, retries, automatic recovery or container mutations.
The caller decides which exact commands may run and what output is exposed.
#>

function Invoke-BoundedSiteArchitectProcess {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Executable,
        [Parameter(Mandatory)][string[]]$Arguments,
        [ValidateRange(1, 120)][int]$TimeoutSeconds = 10
    )

    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    $process = [System.Diagnostics.Process]::new()
    try {
        $start = [System.Diagnostics.ProcessStartInfo]::new()
        $start.FileName = $Executable
        $start.UseShellExecute = $false
        $start.CreateNoWindow = $true
        $start.RedirectStandardOutput = $true
        $start.RedirectStandardError = $true
        foreach ($argument in $Arguments) { [void]$start.ArgumentList.Add($argument) }
        $process.StartInfo = $start
        if (-not $process.Start()) { throw 'Native process could not start' }

        # Drain both pipes concurrently; waiting before reading can deadlock
        # when an external CLI fills its redirected stderr pipe.
        $stdoutTask = $process.StandardOutput.ReadToEndAsync()
        $stderrTask = $process.StandardError.ReadToEndAsync()
        if (-not $process.WaitForExit($TimeoutSeconds * 1000)) {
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

        return [PSCustomObject]@{
            exit_code = $process.ExitCode
            timed_out = $false
            error_kind = $null
            elapsed_ms = [int64]$watch.ElapsedMilliseconds
            stdout = $stdoutTask.GetAwaiter().GetResult()
            stderr = $stderrTask.GetAwaiter().GetResult()
        }
    } catch {
        return [PSCustomObject]@{
            exit_code = $null
            timed_out = $false
            error_kind = 'start_failed'
            elapsed_ms = [int64]$watch.ElapsedMilliseconds
            stdout = ''
            stderr = ''
        }
    } finally {
        $watch.Stop()
        $process.Dispose()
    }
}
