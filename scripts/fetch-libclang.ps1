# Fetches libclang into .tools/ for the whisper.cpp binding build.
#
# bindgen needs libclang.dll to generate bindings. The official route is a
# system-wide LLVM install; this gets just the one library from PyPI into the
# repository instead, with no administrator rights. Needs Python.
$ErrorActionPreference = "Stop"
$target = Join-Path $PSScriptRoot "..\.tools\libclang"
python -m pip install --quiet --disable-pip-version-check --upgrade --target $target libclang
if ($LASTEXITCODE -ne 0) { throw "pip could not install libclang" }
$dll = Join-Path $target "clang\native\libclang.dll"
if (-not (Test-Path $dll)) { throw "libclang.dll was not found at $dll" }
Write-Host "libclang ready at $dll"
