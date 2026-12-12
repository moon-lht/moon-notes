# Builds Moon Notes and its installer, and puts "Moon Notes Setup.exe" in the project root.
# Usage:  powershell -ExecutionPolicy Bypass -File app\build.ps1
$ErrorActionPreference = 'Stop'
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
$app = Join-Path $PSScriptRoot 'src-tauri'
$installer = Join-Path $PSScriptRoot 'installer'
# both builds share one target folder, so nothing already compiled is built twice
$env:CARGO_TARGET_DIR = Join-Path $app 'target'
# the .exe files keep build paths (in Rust's internal panic messages): replace the user's
# home folder with "~" so the Windows user name isn't published inside the binaries
$env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~"

foreach ($dir in @($app, $installer)) {
    Push-Location $dir
    # force the icon and the embedded app to be re-embedded even if only those files changed
    (Get-Item build.rs).LastWriteTime = Get-Date
    cargo build --release
    $code = $LASTEXITCODE
    Pop-Location
    if ($code -ne 0) { throw "Build failed in $dir" }
}

$output = Join-Path (Split-Path $PSScriptRoot -Parent) 'Moon Notes Setup.exe'
Copy-Item (Join-Path $env:CARGO_TARGET_DIR 'release\MoonNotesSetup.exe') $output -Force
Write-Host "Done: $output"
