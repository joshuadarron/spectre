# Removes every trace of an installed SPECTRE from this user account, so the
# installer can be tested as if on a computer that never had it.
#
# It does the work itself instead of running the uninstaller, so it also cleans
# up after an install that is broken or half removed.
#
# What goes:
#   - running SPECTRE programs, and SPECTRE's own copy of Ollama
#   - the program folder (%LOCALAPPDATA%\SPECTRE), which also holds the
#     window's browser data
#   - the data folder (%APPDATA%\spectre): settings, knowledge base, speech
#     models, progress, traces, the install id and SPECTRE's own copy of Ollama
#   - the sign-in entry for the watcher, the "Apps" entry and the installer's
#     own registry key
#   - the Start menu and desktop shortcuts
#
# What stays unless asked for:
#   - an Ollama you installed yourself, and the models in it. With those in
#     place the installer has nothing to download for Ollama. -Models removes
#     the two models SPECTRE uses, so that download is tested too.
#
# To test the installer as on a computer with no Ollama at all, -HideOllama
# stops your Ollama and renames its program folder and its models folder out
# of the way. Nothing of it is deleted, and -RestoreOllama puts both back.
# Until then Ollama's own start-at-sign-in shortcut finds nothing to start.
#
#   ./scripts/purge.ps1             # lists what will go and asks once
#   ./scripts/purge.ps1 -WhatIf     # lists it and changes nothing
#   ./scripts/purge.ps1 -Force      # no question
#   ./scripts/purge.ps1 -KeepData   # keeps %APPDATA%\spectre
#   ./scripts/purge.ps1 -Models     # also removes SPECTRE's models from your Ollama
#   ./scripts/purge.ps1 -HideOllama     # also hides your Ollama and its models
#   ./scripts/purge.ps1 -RestoreOllama  # only puts your Ollama and its models back
[CmdletBinding(SupportsShouldProcess)]
param(
    [switch]$Force,
    [switch]$KeepData,
    [switch]$Models,
    [switch]$HideOllama,
    [switch]$RestoreOllama
)
$ErrorActionPreference = "Stop"

$runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$runValue = "SPECTRE Watcher"
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\SPECTRE"
$installerKey = "HKCU:\Software\SPECTRE"
$dataDir = Join-Path $env:APPDATA "spectre"

# The installer records where it put the program; the default is used when
# that record has already gone.
$installDir = Join-Path $env:LOCALAPPDATA "SPECTRE"
$recorded = (Get-ItemProperty $uninstallKey -ErrorAction SilentlyContinue).InstallLocation
if ($recorded) {
    $recorded = $recorded.Trim('"')
    # Only a folder that really holds SPECTRE is taken from the registry.
    if (Test-Path (Join-Path $recorded "spectre.exe")) { $installDir = $recorded }
}

# Your own Ollama: the program, and the models every Ollama of this user shares
# (SPECTRE's own copy would find them there too).
$hiddenSuffix = ".hidden-by-spectre-purge"
$ollamaProgram = Join-Path $env:LOCALAPPDATA "Programs\Ollama"
$ollamaModels = if ($env:OLLAMA_MODELS) { $env:OLLAMA_MODELS } else { Join-Path $env:USERPROFILE ".ollama\models" }
$ollamaFolders = @($ollamaProgram, $ollamaModels)

$shortcuts = @(
    (Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\SPECTRE.lnk"),
    (Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\SPECTRE"),
    (Join-Path ([Environment]::GetFolderPath("Desktop")) "SPECTRE.lnk")
)

function Test-Under([string]$Path, [string]$Folder) {
    if (-not $Path) { return $false }
    $root = $Folder.TrimEnd('\') + '\'
    return $Path.StartsWith($root, [StringComparison]::OrdinalIgnoreCase)
}

function Stop-Under([string[]]$Folders) {
    Get-Process -ErrorAction SilentlyContinue | Where-Object {
        $path = $_.Path
        ($Folders | Where-Object { Test-Under $path $_ }).Count -gt 0
    } | ForEach-Object {
        if ($PSCmdlet.ShouldProcess("$($_.Name) ($($_.Id))", "Stop")) {
            Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
            $_.WaitForExit(10000) | Out-Null
        }
    }
}

function Move-WithPatience([string]$From, [string]$To) {
    # A program that has only just stopped can hold its folder for a moment.
    foreach ($attempt in 1..5) {
        try { Move-Item -LiteralPath $From -Destination $To -ErrorAction Stop; return $true }
        catch { Start-Sleep -Milliseconds 800 }
    }
    return $false
}

if ($RestoreOllama) {
    $hidden = @($ollamaFolders | Where-Object { Test-Path ($_ + $hiddenSuffix) })
    if ($hidden.Count -eq 0) { "No hidden Ollama was found, nothing to put back."; return }

    "This puts your own Ollama back:"
    foreach ($folder in $hidden) {
        # What the test put where the hidden folder belongs, such as the
        # models SPECTRE downloaded, has to make room.
        if (Test-Path $folder) { "  delete  $folder (made during the test)" }
        "  restore $folder"
    }
    if (-not $Force -and -not $WhatIfPreference) {
        $answer = Read-Host "Go ahead? (y/n)"
        if ($answer -notmatch '^(y|yes)$') { "Nothing was changed."; return }
    }
    # SPECTRE's own Ollama would be holding the models folder.
    Stop-Under @($installDir, $dataDir)
    $failed = $false
    foreach ($folder in $hidden) {
        if (-not $PSCmdlet.ShouldProcess($folder, "Restore")) { continue }
        if (Test-Path $folder) { Remove-Item -LiteralPath $folder -Recurse -Force }
        if (-not (Move-WithPatience ($folder + $hiddenSuffix) $folder)) {
            Write-Warning "could not restore $folder (is something still using it?)"
            $failed = $true
        }
    }
    if ($WhatIfPreference) { return }
    if ($failed) { throw "Ollama was not fully restored." }
    "Your Ollama is back. Start it from the Start menu."
    return
}

$toHide = @()
if ($HideOllama) {
    foreach ($folder in $ollamaFolders) {
        if (-not (Test-Path $folder)) { continue }
        if (Test-Path ($folder + $hiddenSuffix)) {
            throw "$folder$hiddenSuffix already exists. Run -RestoreOllama first, or remove one of the two yourself."
        }
        $toHide += $folder
    }
}

# Programs that run from the two folders: SPECTRE itself, the watcher, the
# knowledge-base tool and SPECTRE's own Ollama. An Ollama installed elsewhere
# is never matched.
$folders = @($installDir)
if (-not $KeepData) { $folders += $dataDir }
$running = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
    $path = $_.Path
    ($folders | Where-Object { Test-Under $path $_ }).Count -gt 0
})

# The models are read from the settings before the settings are removed.
$modelNames = @()
if ($Models) {
    $modelNames = @("gemma4:e4b", "nomic-embed-text")
    $settingsFile = Join-Path $dataDir "settings.json"
    if (Test-Path $settingsFile) {
        try {
            $settings = Get-Content $settingsFile -Raw | ConvertFrom-Json
            $modelNames += @($settings.chat_model, $settings.embedding_model) | Where-Object { $_ }
        } catch {
            Write-Warning "Could not read $settingsFile, using the default model names."
        }
    }
    $modelNames = @($modelNames | Sort-Object -Unique)
}

$plan = @()
foreach ($process in $running) { $plan += "stop    $($process.Name) ($($process.Id))" }
if (Test-Path $installDir) { $plan += "delete  $installDir" }
if (-not $KeepData -and (Test-Path $dataDir)) { $plan += "delete  $dataDir" }
foreach ($shortcut in $shortcuts) { if (Test-Path $shortcut) { $plan += "delete  $shortcut" } }
if ((Get-ItemProperty $runKey -ErrorAction SilentlyContinue).$runValue) { $plan += "remove  sign-in entry '$runValue'" }
foreach ($key in $uninstallKey, $installerKey) { if (Test-Path $key) { $plan += "remove  $key" } }
foreach ($model in $modelNames) { $plan += "remove  Ollama model $model" }
foreach ($folder in $toHide) { $plan += "hide    $folder (renamed, -RestoreOllama puts it back)" }

if ($plan.Count -eq 0) {
    "Nothing of SPECTRE was found for this user."
    return
}

"This removes SPECTRE from this user account:"
$plan | ForEach-Object { "  $_" }
if ($KeepData -and (Test-Path $dataDir)) { "Kept: $dataDir" }

if (-not $Force -and -not $WhatIfPreference) {
    $answer = Read-Host "Go ahead? (y/n)"
    if ($answer -notmatch '^(y|yes)$') { "Nothing was changed."; return }
}

$problems = @()

foreach ($process in $running) {
    if ($PSCmdlet.ShouldProcess("$($process.Name) ($($process.Id))", "Stop")) {
        try {
            Stop-Process -Id $process.Id -Force -ErrorAction Stop
            $process.WaitForExit(10000) | Out-Null
        } catch {
            $problems += "could not stop $($process.Name) ($($process.Id)): $($_.Exception.Message)"
        }
    }
}

# The models go while SPECTRE's settings and the user's Ollama are still there.
if ($modelNames.Count -gt 0) {
    $ollama = Get-Command ollama -ErrorAction SilentlyContinue
    if (-not $ollama) {
        $problems += "ollama is not on the PATH, so no models were removed"
    } else {
        foreach ($model in $modelNames) {
            if ($PSCmdlet.ShouldProcess($model, "Remove the Ollama model")) {
                & $ollama.Source rm $model 2>&1 | Out-Null
                if ($LASTEXITCODE -ne 0) { "  $model was not in Ollama (or Ollama is not running)" }
            }
        }
    }
}

if ($toHide.Count -gt 0) {
    Stop-Under @($ollamaProgram)
    foreach ($folder in $toHide) {
        if ($PSCmdlet.ShouldProcess($folder, "Hide")) {
            if (-not (Move-WithPatience $folder ($folder + $hiddenSuffix))) {
                $problems += "could not hide $folder (is something still using it?)"
            }
        }
    }
}

$targets = @($installDir)
if (-not $KeepData) { $targets += $dataDir }
$targets += $shortcuts
foreach ($target in $targets) {
    if (-not (Test-Path $target)) { continue }
    if ($PSCmdlet.ShouldProcess($target, "Delete")) {
        # A program that has only just stopped can hold its files for a moment.
        $deleted = $false
        foreach ($attempt in 1..5) {
            try {
                Remove-Item -LiteralPath $target -Recurse -Force -ErrorAction Stop
                $deleted = $true
                break
            } catch {
                Start-Sleep -Milliseconds 800
            }
        }
        if (-not $deleted) { $problems += "could not delete $target (is something still using it?)" }
    }
}

if ((Get-ItemProperty $runKey -ErrorAction SilentlyContinue).$runValue) {
    if ($PSCmdlet.ShouldProcess("$runKey '$runValue'", "Remove")) {
        Remove-ItemProperty -Path $runKey -Name $runValue
    }
}
foreach ($key in $uninstallKey, $installerKey) {
    if ((Test-Path $key) -and $PSCmdlet.ShouldProcess($key, "Remove")) {
        Remove-Item -Path $key -Recurse -Force
    }
}

if ($WhatIfPreference) { return }
if ($problems.Count -gt 0) {
    $problems | ForEach-Object { Write-Warning $_ }
    throw "SPECTRE was not fully removed."
}
if ($HideOllama) {
    $still = Get-Command ollama -ErrorAction SilentlyContinue
    if ($still) { Write-Warning "Another Ollama is still on the PATH at $($still.Source), so SPECTRE will find it." }
}
"SPECTRE is gone. Run spectre-installer.exe to test a clean install."
