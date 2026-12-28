# Smoke test for the Rust/Tauri build using an isolated temp user-data dir.
# Usage: powershell -ExecutionPolicy Bypass -File scripts/smoke-rust.ps1 [-Exe <path>]
param(
  [string]$Exe = ""
)
$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $repo "src-tauri\target\debug\nuzlocke-overlay.exe" }
if (-not (Test-Path $Exe)) { throw "Exe not found: $Exe" }

$tmp = Join-Path $env:TEMP "nuzlocke-rust-smoke"
if (Test-Path $tmp) { Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue }
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $tmp "projects") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $tmp "save") | Out-Null

$port = 19977
'{"port":' + $port + '}' | Set-Content -Encoding ascii (Join-Path $tmp "config.json")

$rr = "D:\Roms\Roms GBA\ROMHACKS\Pokemon - FireRed Version (USA) (patched).sav"
$savePath = Join-Path $tmp "save\rr.sav"
if (Test-Path -LiteralPath $rr) { Copy-Item -LiteralPath $rr -Destination $savePath -Force } else { throw "RR save not found: $rr" }

$projectId = "smoketest0000001"
$project = @{
  id = $projectId; name = "Smoke Test"; inputMode = "auto"; savePath = $savePath;
  game = @{ generation = 3; saveType = "gen3"; version = "radicalred"; fangame = $true };
  spriteStyle = "gen8-gen8-sprites-de-pokemon-home-3d-estaticos-1-8-gen"; spriteStylePath = "Gen8/Sprites de Pokemon HOME 3D Estaticos 1-8 Gen";
  showNames = $true; usePlaceholder = $false; placeholderSpriteId = "";
  manualTeam = @(); slots = @(); createdAt = "2026-01-01T00:00:00.000Z"; updatedAt = "2026-01-01T00:00:00.000Z"
} | ConvertTo-Json -Depth 10
[System.IO.File]::WriteAllText((Join-Path $tmp "projects\$projectId.json"), $project, (New-Object System.Text.UTF8Encoding($false)))

$spritesRoot = Join-Path $env:APPDATA "nuzlocke-overlay\Recursos\Sprites"
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $Exe
$psi.UseShellExecute = $false
$psi.EnvironmentVariables["NUZLOCKE_USER_DATA"] = $tmp
$psi.EnvironmentVariables["NUZLOCKE_SPRITES_ROOT"] = $spritesRoot
$proc = [System.Diagnostics.Process]::Start($psi)
Write-Output "Started PID=$($proc.Id)"

$ok = $false
for ($i = 0; $i -lt 60; $i++) {
  Start-Sleep -Milliseconds 250
  try {
    $r = Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/projects/$projectId" -UseBasicParsing -TimeoutSec 2
    if ($r.StatusCode -eq 200) { $ok = $true; break }
  } catch {}
}
if (-not $ok) { Write-Output "SERVER DID NOT START"; try { $proc.Kill() } catch {}; exit 1 }
Write-Output "Server up on $port"

# wait for initial parse (2s delay + parse)
Start-Sleep -Seconds 5
$team = (Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/team/$projectId" -UseBasicParsing).Content
Write-Output "TEAM: $team"
$ov = Invoke-WebRequest -Uri "http://127.0.0.1:$port/overlay/$projectId" -UseBasicParsing
Write-Output "OVERLAY status=$($ov.StatusCode) length=$($ov.Content.Length)"

Start-Sleep -Seconds 6
$measure = Join-Path $PSScriptRoot "measure-resources.ps1"
Write-Output "--- PROCESS TREE (window open, after initial scan) ---"
& powershell -NoProfile -ExecutionPolicy Bypass -File $measure -RootPid $proc.Id -Seconds 5 | Write-Output

# Close the main window: with backgroundMode=true it should be destroyed and the
# WebView2 children released (state lives in Rust).
try { $gp = Get-Process -Id $proc.Id -ErrorAction Stop; $gp.CloseMainWindow() | Out-Null } catch {}
Start-Sleep -Seconds 4
Write-Output "--- PROCESS TREE (window closed / tray only) ---"
& powershell -NoProfile -ExecutionPolicy Bypass -File $measure -RootPid $proc.Id -Seconds 5 | Write-Output

# Re-open window via tray is GUI-only; instead check /api still responds (server alive)
$team2 = (Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/team/$projectId" -UseBasicParsing).Content
Write-Output ("TEAM after window closed: " + $team2.Substring(0, [Math]::Min(120, $team2.Length)))

# cleanup
try { & taskkill /PID $proc.Id /T /F | Out-Null } catch {}
Start-Sleep -Milliseconds 500
Get-Process | Where-Object { $_.ProcessName -match 'nuzlocke-overlay' } | Stop-Process -Force -ErrorAction SilentlyContinue
Write-Output "DONE"
