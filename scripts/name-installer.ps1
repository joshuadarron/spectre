# Gives the built installer its fixed name, spectre-installer.exe.
#
# Tauri names the file from the product and version (SPECTRE_0.2.0_x64-setup.exe)
# and has no setting for it. The download links need a name that never changes,
# so `pnpm bundle` runs this after the build. The copy sits beside the original.
#
#   ./scripts/name-installer.ps1
param(
    # Where Tauri puts the NSIS installer.
    [string]$BundleDir = (Join-Path $PSScriptRoot "..\target\release\bundle\nsis")
)
$ErrorActionPreference = "Stop"

# The newest one: earlier versions' installers stay in the folder between builds.
$built = Get-ChildItem (Join-Path $BundleDir "*-setup.exe") -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending |
    Select-Object -First 1
if (-not $built) { throw "No installer was produced in $BundleDir" }

$named = Join-Path $built.DirectoryName "spectre-installer.exe"
Copy-Item $built.FullName $named -Force
"$($built.Name) -> $named ($([math]::Round($built.Length / 1MB, 1)) MB)"
