# Fails unless every whisper.cpp build under a cargo build folder was
# configured with the fixed CPU baseline from whisper-cpu-baseline.cmake.
#
# The release workflow runs this after building the installer, so an
# installer whose speech code was tuned to the build machine's CPU is never
# published. To check a local build: ./scripts/check-whisper-cpu-baseline.ps1
param(
    # Cargo's build-script folder for the profile that was built.
    [string]$BuildDir = (Join-Path $PSScriptRoot "..\target\release\build")
)
$ErrorActionPreference = "Stop"

$expected = [ordered]@{
    GGML_NATIVE      = "OFF"
    GGML_AVX         = "ON"
    GGML_AVX2        = "ON"
    GGML_FMA         = "ON"
    GGML_F16C        = "ON"
    GGML_AVX_VNNI    = "OFF"
    GGML_AVX512      = "OFF"
    GGML_AVX512_VBMI = "OFF"
    GGML_AVX512_VNNI = "OFF"
    GGML_AVX512_BF16 = "OFF"
}

if (-not (Test-Path $BuildDir)) { throw "Build folder $BuildDir does not exist. Build first." }

# Cargo has used both build/whisper-rs-sys-<hash>/out and
# build/whisper-rs-sys/<hash>/out, so search below anything with the name.
$caches = @(Get-ChildItem $BuildDir -Directory -Filter "whisper-rs-sys*" |
    ForEach-Object { Get-ChildItem $_.FullName -Recurse -Depth 3 -Filter CMakeCache.txt } |
    Where-Object { (Split-Path $_.DirectoryName -Leaf) -eq "build" -and
                   (Split-Path (Split-Path $_.DirectoryName -Parent) -Leaf) -eq "out" })
if ($caches.Count -eq 0) {
    throw "No whisper-rs-sys CMakeCache.txt was found under $BuildDir, so the CPU baseline cannot be confirmed."
}

$problems = @()
foreach ($cache in $caches) {
    $values = @{}
    foreach ($line in Get-Content $cache.FullName) {
        if ($line -match '^(GGML_[A-Z0-9_]+):[A-Z]+=(.*)$') { $values[$Matches[1]] = $Matches[2].Trim().ToUpper() }
    }
    foreach ($name in $expected.Keys) {
        $actual = if ($values.ContainsKey($name)) { $values[$name] } else { "(not set)" }
        if ($actual -ne $expected[$name]) {
            $problems += "$($cache.FullName): $name is $actual, expected $($expected[$name])"
        }
    }
}

if ($problems.Count -gt 0) {
    $problems | ForEach-Object { Write-Host $_ }
    throw "whisper.cpp was not built with the fixed CPU baseline. Either CMAKE_PROJECT_INCLUDE from .cargo/config.toml did not reach the build, or this is a whisper build left over from before the baseline (delete its folder, or change the cache key in the workflow)."
}
Write-Host "CPU baseline confirmed in $($caches.Count) whisper.cpp build(s): GGML_NATIVE=OFF, AVX2/FMA/F16C on, AVX-512 off."
