# Baseline measurement of the Electron build (installed app, real user data).
# Usage: powershell -ExecutionPolicy Bypass -File scripts/measure-electron-real.ps1
$ErrorActionPreference = "Stop"
$installed = Join-Path $env:LOCALAPPDATA "Programs\Nuzlocke Overlay\Nuzlocke Overlay.exe"
if (-not (Test-Path $installed)) { throw "Electron app not installed at $installed" }
$port = 19876

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $installed
$psi.UseShellExecute = $false
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$proc = New-Object System.Diagnostics.Process
$proc.StartInfo = $psi
$proc.Start() | Out-Null
$proc.BeginOutputReadLine()
$proc.BeginErrorReadLine()
Write-Output "Started PID=$($proc.Id)"

$ok = $false
for ($i = 0; $i -lt 120; $i++) {
  Start-Sleep -Milliseconds 250
  try {
    $r = Invoke-WebRequest -Uri "http://127.0.0.1:$port/" -UseBasicParsing -TimeoutSec 2
    if ($r.StatusCode -eq 200) { $ok = $true; break }
  } catch {}
}
if (-not $ok) { Write-Output "SERVER DID NOT START"; try { & taskkill /PID $proc.Id /T /F | Out-Null } catch {}; exit 1 }
Write-Output "Server up on $port"

$measure = Join-Path $PSScriptRoot "measure-resources.ps1"
Write-Output "--- STARTUP ---"
Start-Sleep -Seconds 2
& powershell -NoProfile -ExecutionPolicy Bypass -File $measure -RootPid $proc.Id -Seconds 10 | Write-Output

Write-Output "--- TEAMS AFTER STARTUP ---"
Get-ChildItem (Join-Path $env:APPDATA "nuzlocke-overlay\projects") -Filter *.json | ForEach-Object {
  $p = Get-Content $_.FullName -Raw | ConvertFrom-Json
  try {
    $t = (Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/team/$($p.id)" -UseBasicParsing -TimeoutSec 3).Content
    $arr = ($t | ConvertFrom-Json).team
    Write-Output ("{0}: {1} mons" -f $p.name, $arr.Count)
  } catch { Write-Output ("{0}: ERROR {1}" -f $p.name, $_.Exception.Message) }
}

Write-Output "--- WINDOW OPEN / STEADY STATE (10s) ---"
& powershell -NoProfile -ExecutionPolicy Bypass -File $measure -RootPid $proc.Id -Seconds 10 | Write-Output

Write-Output "--- CLOSING WINDOW (minimize to tray) ---"
$closed = $false
try { $closed = (Get-Process -Id $proc.Id).CloseMainWindow() } catch {}
Write-Output "CloseMainWindow=$closed"
Start-Sleep -Seconds 4
& powershell -NoProfile -ExecutionPolicy Bypass -File $measure -RootPid $proc.Id -Seconds 10 | Write-Output

try { & taskkill /PID $proc.Id /T /F | Out-Null } catch {}
Start-Sleep -Milliseconds 500
Write-Output "DONE"
