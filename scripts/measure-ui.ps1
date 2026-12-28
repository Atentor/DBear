[CmdletBinding()]
param(
    [string]$Executable = "$PSScriptRoot\..\target\release\examples\performance.exe",
    [ValidateSet("wgpu","glow")][string]$Renderer = "wgpu",
    [ValidateRange(1, 500)][int]$Repeat = 1,
    [switch]$Legacy
)
$ErrorActionPreference = 'Stop'
$log = [IO.Path]::GetTempFileName()
$errors = [IO.Path]::GetTempFileName()
try {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $arguments = @($Renderer,$Repeat)
    if ($Legacy) { $arguments += 'legacy' }
    $process = Start-Process -FilePath $Executable -ArgumentList $arguments -WindowStyle Hidden -PassThru -RedirectStandardOutput $log -RedirectStandardError $errors
    $handle = $process.Handle
    $previous = 0
    $cpu = 0
    while (-not $process.WaitForExit(750)) {
        $process.Refresh()
        $elapsed = $timer.Elapsed.TotalSeconds
        $total = $process.TotalProcessorTime.TotalSeconds
        $usage = ($total - $cpu) * 100 / ($elapsed - $previous)
        $cpu = $total
        $previous = $elapsed
        $gpu = Get-CimInstance -ClassName Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine -Filter "Name LIKE 'pid_$($process.Id)[_]%' " -ErrorAction SilentlyContinue |
            Where-Object Name -Match 'engtype_3D$' | Measure-Object UtilizationPercentage -Maximum
        if ($process.HasExited) { break }
        $percent = if ($null -ne $gpu.Maximum) { $gpu.Maximum } else { 'NA' }
        '{0:N2}s cpu_1core={1:N2}% rss={2:N1}MiB private={3:N1}MiB peak={4:N1}MiB gpu3d={5}' -f $elapsed,$usage,($process.WorkingSet64/1MB),($process.PrivateMemorySize64/1MB),($process.PeakWorkingSet64/1MB),$percent
        if ($elapsed -gt (30 * $Repeat + 30)) {
            $process.Kill()
            throw 'Tempo limite do cenário excedido.'
        }
    }
    Get-Content -LiteralPath $log
    Get-Content -LiteralPath $errors
    if ($process.ExitCode -ne 0) { throw "Falha do benchmark $($process.ExitCode)" }
} finally {
    Remove-Item -LiteralPath $log,$errors
}
