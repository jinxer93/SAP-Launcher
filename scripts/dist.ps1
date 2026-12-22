# Builds the release installer into .\dist:
#   SAP-Launcher-Setup-<version>.exe   per-user NSIS installer (no admin rights needed)
# Usage (from the project root):  powershell -ExecutionPolicy Bypass -File scripts\dist.ps1 [-Personal]
#
# The default build embeds the example servers, so it can be published; it
# fails if a server from your own config\launchers.json is found in the exe.
# -Personal embeds config\launchers.json instead. That installer is named
# "...-personal" and must not be shared. It is only useful for a new PC without
# cloud sync: an existing installation keeps its own tiles and servers.
param([switch]$Personal)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# The version lives only in src-tauri\Cargo.toml (tauri.conf.json has none, so Tauri uses it too).
$cargoToml = Get-Content (Join-Path $root 'src-tauri\Cargo.toml') -Raw
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') { throw 'version not found in src-tauri\Cargo.toml' }
$version = $Matches[1]

$privateConfig = Join-Path $root 'config\launchers.json'
if ($Personal -and -not (Test-Path $privateConfig)) { throw 'A -Personal build needs config\launchers.json (see README "Personal builds").' }
$suffix = if ($Personal) { '-personal' } else { '' }

$oldPublic = $env:SAP_LAUNCHER_PUBLIC
try {
  $env:SAP_LAUNCHER_PUBLIC = if ($Personal) { $null } else { '1' }
  cargo tauri build
  if ($LASTEXITCODE -ne 0) { throw "cargo tauri build failed ($LASTEXITCODE)" }
} finally {
  $env:SAP_LAUNCHER_PUBLIC = $oldPublic
}

if (-not $Personal -and (Test-Path $privateConfig)) {
  $exe = [IO.File]::ReadAllBytes((Join-Path $root 'target\release\sap-launcher.exe'))
  $exeText = [Text.Encoding]::GetEncoding(28591).GetString($exe)
  $example = Get-Content (Join-Path $root 'config\launchers.example.json') -Raw
  $servers = [regex]::Matches((Get-Content $privateConfig -Raw), '/H/([^/"]+)/') |
    ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique | Where-Object { -not $example.Contains("/H/$_/") }
  $found = @($servers | Where-Object { $exeText.Contains($_) }).Count
  if ($found) { throw "The public build contains $found private SAP server(s) from config\launchers.json. Nothing was copied to dist." }
}

$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force $dist | Out-Null

$installer = Get-ChildItem (Join-Path $root 'target\release\bundle\nsis') -Filter "*_$($version)_x64-setup.exe" | Select-Object -First 1
if (-not $installer) { throw 'NSIS installer not found under target\release\bundle\nsis' }
Copy-Item $installer.FullName (Join-Path $dist "SAP-Launcher-Setup-$version$suffix.exe") -Force

Get-ChildItem $dist | Select-Object Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 2) } } | Format-Table -AutoSize
