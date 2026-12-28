# Measures RAM / CPU / GPU of the Nuzlocke Overlay process tree (root + descendants).
# Usage: powershell -ExecutionPolicy Bypass -File scripts/measure-resources.ps1 -RootPid <pid> [-Seconds 5]
param(
  [Parameter(Mandatory=$true)][int]$RootPid,
  [int]$Seconds = 5,
  [switch]$Json
)

function Get-TreeIds([int]$rootPid) {
  $all = Get-CimInstance Win32_Process
  $ids = New-Object System.Collections.Generic.List[int]
  $ids.Add($rootPid)
  $queue = New-Object System.Collections.Queue
  $queue.Enqueue($rootPid)
  while ($queue.Count -gt 0) {
    $cur = $queue.Dequeue()
    foreach ($p in $all | Where-Object { $_.ParentProcessId -eq $cur }) {
      if (-not $ids.Contains([int]$p.ProcessId)) {
        $ids.Add([int]$p.ProcessId)
        $queue.Enqueue([int]$p.ProcessId)
      }
    }
  }
  return $ids
}

function Get-Snapshot([int]$rootPid) {
  $ids = Get-TreeIds $rootPid
  $rows = @()
  $all = Get-CimInstance Win32_Process
  foreach ($id in $ids) {
    $p = Get-Process -Id $id -ErrorAction SilentlyContinue
    if (-not $p) { continue }
    $cim = $all | Where-Object { $_.ProcessId -eq $id } | Select-Object -First 1
    $type = ""
    if ($cim -and $cim.CommandLine -match '--type=([a-zA-Z-]+)') { $type = $Matches[1] }
    $rows += [pscustomobject]@{
      Id = $p.Id
      Name = $p.ProcessName
      Type = $type
      WS_MB = [math]::Round($p.WorkingSet64 / 1MB, 1)
      Private_MB = [math]::Round($p.PrivateMemorySize64 / 1MB, 1)
      CPU_s = $p.CPU
    }
  }
  return $rows
}

$snap0 = Get-Snapshot $RootPid
Start-Sleep -Seconds $Seconds
$snap1 = Get-Snapshot $RootPid

$rows = @()
$totalDelta = 0.0
$totalWs = 0.0
$totalPrivate = 0.0
foreach ($p in $snap1) {
  $prev = $snap0 | Where-Object { $_.Id -eq $p.Id } | Select-Object -First 1
  $c0 = if ($prev) { $prev.CPU_s } else { $p.CPU_s }
  $delta = $p.CPU_s - $c0
  $totalDelta += $delta
  $totalWs += $p.WS_MB
  $totalPrivate += $p.Private_MB
  $rows += [pscustomobject]@{
    Id = $p.Id
    Name = $p.Name
    Type = $p.Type
    WS_MB = $p.WS_MB
    Private_MB = $p.Private_MB
    dCPU_s = [math]::Round($delta, 3)
    CPU_pct = [math]::Round(($delta / $Seconds / [Environment]::ProcessorCount) * 100, 2)
  }
}

# GPU engine utilization (sum of 3D engines for processes in the tree, best effort)
$gpuInfo = ""
try {
  $ids = (Get-TreeIds $RootPid) -join ","
  $gpu = (Get-Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction Stop).CounterSamples |
    Where-Object { $_.InstanceName -match 'engtype_3D' } |
    Measure-Object -Property CookedValue -Average
  if ($gpu) { $gpuInfo = "System 3D GPU avg: " + [math]::Round($gpu.Average, 2) + "%" }
} catch { $gpuInfo = "GPU counter not available" }

if ($Json) {
  [pscustomobject]@{
    rootPid = $RootPid
    processes = $rows
    totalWsMB = [math]::Round($totalWs, 1)
    totalPrivateMB = [math]::Round($totalPrivate, 1)
    totalCpuPct = [math]::Round(($totalDelta / $Seconds / [Environment]::ProcessorCount) * 100, 2)
    cpuSeconds = [math]::Round($totalDelta, 3)
    seconds = $Seconds
    gpu = $gpuInfo
  } | ConvertTo-Json -Depth 5
  exit 0
}

$rows | Select-Object Id, Name, Type, WS_MB, Private_MB, dCPU_s, CPU_pct | Format-Table -AutoSize | Out-String -Width 200 | Write-Output
Write-Output ("TOTAL processes={0} WS={1} MB Private={2} MB CPU={3}% ({4}s over {5}s) {6}" -f $rows.Count, [math]::Round($totalWs,1), [math]::Round($totalPrivate,1), [math]::Round(($totalDelta / $Seconds / [Environment]::ProcessorCount) * 100, 2), [math]::Round($totalDelta,3), $Seconds, $gpuInfo)
