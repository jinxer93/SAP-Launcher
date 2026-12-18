# Builds the release artifacts into .\dist:
#   SAP-Launcher-Setup-<version>.exe   per-user NSIS installer
#   SAP-Launcher-<version>.7z          portable build (falls back to .zip without 7-Zip)
# Usage (from the project root):  powershell -ExecutionPolicy Bypass -File scripts\dist.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# The version lives only in src-tauri\Cargo.toml (tauri.conf.json has none, so Tauri uses it too).
$cargoToml = Get-Content (Join-Path $root 'src-tauri\Cargo.toml') -Raw
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') { throw 'version not found in src-tauri\Cargo.toml' }
$version = $Matches[1]

cargo tauri build
if ($LASTEXITCODE -ne 0) { throw "cargo tauri build failed ($LASTEXITCODE)" }

$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force $dist | Out-Null

$installer = Get-ChildItem (Join-Path $root 'target\release\bundle\nsis') -Filter "*_$($version)_x64-setup.exe" | Select-Object -First 1
if (-not $installer) { throw 'NSIS installer not found under target\release\bundle\nsis' }
Copy-Item $installer.FullName (Join-Path $dist "SAP-Launcher-Setup-$version.exe") -Force

# Portable: the single exe (defaults are embedded) plus the licence.
$stage = Join-Path $env:TEMP "sap-launcher-portable-$version"
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item (Join-Path $root 'target\release\sap-launcher.exe') (Join-Path $stage 'SAP Launcher.exe')
Copy-Item (Join-Path $root 'LICENSE') $stage

$sevenZip = (Get-Command 7z -ErrorAction SilentlyContinue).Source
if (-not $sevenZip -and (Test-Path "$env:ProgramFiles\7-Zip\7z.exe")) { $sevenZip = "$env:ProgramFiles\7-Zip\7z.exe" }
if ($sevenZip) {
  $archive = Join-Path $dist "SAP-Launcher-$version.7z"
  Remove-Item $archive -Force -ErrorAction SilentlyContinue
  & $sevenZip a -t7z -mx=9 $archive (Join-Path $stage '*') | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "7-Zip failed ($LASTEXITCODE)" }
} else {
  $archive = Join-Path $dist "SAP-Launcher-$version.zip"
  Write-Warning '7-Zip not found; creating a .zip instead.'
  Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $archive -Force
}
Remove-Item $stage -Recurse -Force

Get-ChildItem $dist | Select-Object Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 2) } } | Format-Table -AutoSize
