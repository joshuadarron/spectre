# Checks that the app has one version and, when a tag is given, that the tag
# matches it.
#
# The version lives in Cargo.toml under [workspace.package]. That is what the
# app and its telemetry report (CARGO_PKG_VERSION), and Tauri names the
# installer from it because src-tauri/tauri.conf.json has no "version" of its
# own. package.json keeps a copy, which must agree.
#
#   ./scripts/check-version.ps1              # the copies agree
#   ./scripts/check-version.ps1 -Tag v0.3.0  # and the tag matches
param(
    [string]$Tag = "",
    # Repository root; only the regression checks point this elsewhere.
    [string]$Root = (Join-Path $PSScriptRoot "..")
)
$ErrorActionPreference = "Stop"

$manifest = Join-Path $Root "Cargo.toml"
$metadataJson = cargo metadata --no-deps --format-version 1 --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed for $manifest" }
$packages = ($metadataJson | ConvertFrom-Json).packages

$app = $packages | Where-Object { $_.name -eq "spectre" }
if (-not $app) { throw "The spectre package was not found in the workspace." }
$version = $app.version

$problems = @()

# The watcher and the command-line tool ship in the same installer.
foreach ($package in $packages) {
    if ($package.version -ne $version) {
        $problems += "Crate $($package.name) is $($package.version). Give it 'version.workspace = true'."
    }
}

$tauriConf = Get-Content (Join-Path $Root "src-tauri/tauri.conf.json") -Raw | ConvertFrom-Json
if ($tauriConf.PSObject.Properties.Name -contains "version") {
    $problems += "src-tauri/tauri.conf.json has a version ($($tauriConf.version)). Remove it: Tauri takes the version from Cargo.toml."
}

$packageJson = Get-Content (Join-Path $Root "package.json") -Raw | ConvertFrom-Json
if ($packageJson.version -ne $version) {
    $problems += "package.json is $($packageJson.version). Change it to $version."
}

if ($Tag -and $Tag -ne "v$version") {
    $problems += "Tag $Tag does not match. Change the version in Cargo.toml and package.json, commit, and tag again."
}

if ($problems.Count -gt 0) {
    $problems | ForEach-Object { Write-Host $_ }
    throw "Version check failed. The app reports $version (Cargo.toml, [workspace.package])."
}
Write-Host "Version $version is consistent$(if ($Tag) { " and matches tag $Tag" })."
