# Observe an already-running Windows process without injecting, starting or stopping it.
# Example:
# powershell -NoProfile -File scripts/profile_runtime_audit.ps1 -TargetPid 1234 -Seconds 120 -Phase tray -OutputCsv tray.csv
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][int]$TargetPid,
    [ValidateRange(10,7200)][int]$Seconds = 120,
    [Parameter(Mandatory=$true)][string]$Phase,
    [Parameter(Mandatory=$true)][string]$OutputCsv
)
$ErrorActionPreference = 'Stop'
if (Test-Path -LiteralPath $OutputCsv) { throw 'Refusing to overwrite an existing sample file.' }
$p = Get-Process -Id $TargetPid
$start = $p.StartTime
$clock = [Diagnostics.Stopwatch]::StartNew()
$cpu = $p.TotalProcessorTime.TotalSeconds
$prev = $clock.Elapsed.TotalSeconds
$rows = for ($i=0; $i -lt $Seconds; $i++) {
    Start-Sleep -Milliseconds 1000
    $p = Get-Process -Id $TargetPid
    if ($p.StartTime -ne $start) { throw 'Process identity changed during sampling.' }
    $now = $clock.Elapsed.TotalSeconds
    $newCpu = $p.TotalProcessorTime.TotalSeconds
    [pscustomobject]@{
        phase = $Phase
        elapsed_s = [math]::Round($now,3)
        cpu_pct_one_core = [math]::Round(100*($newCpu-$cpu)/($now-$prev),3)
        working_set_bytes = $p.WorkingSet64
        private_bytes = $p.PrivateMemorySize64
        handles = $p.HandleCount
        threads = $p.Threads.Count
    }
    $cpu=$newCpu
    $prev=$now
}
$rows | Export-Csv -LiteralPath $OutputCsv -NoTypeInformation -Encoding UTF8
foreach ($metric in 'cpu_pct_one_core','working_set_bytes','private_bytes','handles','threads') {
    $values=@($rows | ForEach-Object { [double]$_.$metric } | Sort-Object)
    $n=$values.Count
    [pscustomobject]@{
        phase=$Phase; metric=$metric; n=$n
        mean=($values | Measure-Object -Average).Average
        p95=$values[[int][math]::Ceiling(0.95*$n)-1]
        p99=$values[[int][math]::Ceiling(0.99*$n)-1]
        max=$values[$n-1]
        first=$rows[0].$metric
        last=$rows[$n-1].$metric
    }
}
