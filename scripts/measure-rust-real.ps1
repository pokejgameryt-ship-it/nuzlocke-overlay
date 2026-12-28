# Realistic measurement of the Rust/Tauri build using an ISOLATED user-data dir:
#  - copies the real settings.json and projects/*.json
#  - junctions Recursos/Sprites to the real sprites folder (read-only usage)
#  - uses a custom port to avoid conflicts
# Usage: powershell -ExecutionPolicy Bypass -File scripts/measure-rust-real.ps1 [-Exe <path>]
param([string]$Exe = "")
$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $repo "src-tauri\target\release\nuzlocke-overlay.exe" }
if (-not (Test-Path $Exe)) { throw "Exe not found: $Exe" }
$realUserData = Join-Path $env:APPDATA "nuzlocke-overlay"
$realSprites = Join-Path $realUserData "Recursos\Sprites"
if (-not (Test-Path $realSprites)) { throw "Sprites not found: $realSprites" }

$tmp = Join-Path $env:TEMP "nuzlocke-rust-real"
if (Test-Path $tmp) {
  cmd /c rmdir /s /q "$tmp" | Out-Null
}
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $tmp "projects") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $tmp "Recursos") | Out-Null
cmd /c mklink /J "$tmp\Recursos\Sprites" "$realSprites" | Out-Null

$port = 19985
'{"port":' + $port + '}' | Set-Content -Encoding ascii (Join-Path $tmp "config.json")
if (Test-Path (Join-Path $realUserData "settings.json")) {
  Copy-Item (Join-Path $realUserData "settings.json") (Join-Path $tmp "settings.json")
}
Get-ChildItem (Join-Path $realUserData "projects") -Filter *.json -ErrorAction SilentlyContinue | ForEach-Object {
  Copy-Item $_.FullName (Join-Path $tmp "projects\$($_.Name)")
}

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $Exe
$psi.UseShellExecute = $false
$psi.EnvironmentVariables["NUZLOCKE_USER_DATA"] = $tmp
$psi.EnvironmentVariables["NUZLOCKE_SPRITES_ROOT"] = $realSprites
$proc = [System.Diagnostics.Process]::Start($psi)
Write-Output "Started PID=$($proc.Id)"

$ok = $false
for ($i = 0; $i -lt 80; $i++) {
  Start-Sleep -Milliseconds 250
  try {
    $r = Invoke-WebRequest -Uri "http://127.0.0.1:$port/" -UseBasicParsing -TimeoutSec 2
    if ($r.StatusCode -eq 200) { $ok = $true; break }
  } catch {}
}
if (-not $ok) { Write-Output "SERVER DID NOT START"; try { $proc.Kill() } catch {}; exit 1 }
Write-Output "Server up on $port"

$measure = Join-Path $PSScriptRoot "measure-resources.ps1"
Write-Output "--- STARTUP ---"
Start-Sleep -Seconds 2
& powershell -NoProfile -ExecutionPolicy Bypass -File $measure -RootPid $proc.Id -Seconds 10 | Write-Output

Write-Output "--- TEAMS AFTER STARTUP ---"
Get-ChildItem (Join-Path $tmp "projects") -Filter *.json | ForEach-Object {
  $p = Get-Content $_.FullName -Raw | ConvertFrom-Json
  try {
    $t = (Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/team/$($p.id)" -UseBasicParsing -TimeoutSec 3).Content
    $arr = ($t | ConvertFrom-Json).team
    Write-Output ("{0}: {1} mons {2}" -f $p.name, $arr.Count, (($arr | ForEach-Object { "$($_.speciesId):$(Split-Path $_.spriteUrl -Leaf)" }) -join ", "))
  } catch { Write-Output ("{0}: ERROR {1}" -f $p.name, $_.Exception.Message) }
}

Write-Output "--- WINDOW OPEN / STEADY STATE (10s) ---"
& powershell -NoProfile -ExecutionPolicy Bypass -File $measure -RootPid $proc.Id -Seconds 10 | Write-Output

Write-Output "--- CLOSING WINDOW (minimize to tray) ---"
try { (Get-Process -Id $proc.Id).CloseMainWindow() | Out-Null } catch {}
Start-Sleep -Seconds 4
& powershell -NoProfile -ExecutionPolicy Bypass -File $measure -RootPid $proc.Id -Seconds 10 | Write-Output

Write-Output "--- OVERLAY STILL WORKS AFTER WINDOW CLOSED ---"
try {
  $ov = Invoke-WebRequest -Uri "http://127.0.0.1:$port/js/overlay.js" -UseBasicParsing -TimeoutSec 3
  Write-Output "overlay.js status=$($ov.StatusCode) len=$($ov.Content.Length)"
} catch { Write-Output "overlay ERROR: $($_.Exception.Message)" }

Write-Output "--- LOG SUMMARY ---"
$log = Get-ChildItem (Join-Path $tmp "logs") -Filter *.log -ErrorAction SilentlyContinue | Select-Object -First 1
if ($log) {
  $lines = Get-Content $log.FullName
  Write-Output "log lines: $($lines.Count)"
  $lines | Select-String -Pattern "Saved?Unchanged|skipping parse|Parsed \d+ Pokemon|Resolved team|ERROR|WARN|PKHeX\] Result|Native\] Found" | Select-Object -First 30 | ForEach-Object { $_.Line }
}

try { & taskkill /PID $proc.Id /T /F | Out-Null } catch {}
Start-Sleep -Milliseconds 500
Write-Output "DONE"
