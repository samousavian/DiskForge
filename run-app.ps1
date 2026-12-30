param(
    [switch]$Admin,
    [string]$Path = ""
)

$ErrorActionPreference = "Stop"
$ExePath = "D:\DevTools\cargo-target\release\diskforge.exe"
$AltExePath = "D:\DevTools\cargo-target\x86_64-pc-windows-gnullvm\release\diskforge.exe"

if ((-not (Test-Path $ExePath)) -and (Test-Path $AltExePath)) {
    $ExePath = $AltExePath
}

if (-not (Test-Path $ExePath)) {
    New-Item -ItemType Directory -Force -Path "D:\DevTools\tmp" | Out-Null
    $env:RUSTUP_HOME      = "D:\DevTools\rustup"
    $env:CARGO_HOME       = "D:\DevTools\cargo"
    $env:CARGO_TARGET_DIR = "D:\DevTools\cargo-target"
    $env:TMP              = "D:\DevTools\tmp"
    $env:TEMP             = "D:\DevTools\tmp"
    $env:PATH             = "D:\DevTools\cargo\bin;D:\DevTools\llvm-mingw\bin;$env:PATH"

    Write-Host "Building DiskForge (--release --offline)..." -ForegroundColor Cyan
    Push-Location "$PSScriptRoot\src-tauri"
    try {
        & cargo.exe build --release --offline
        if ($LASTEXITCODE -ne 0) { throw "Build failed" }
    } finally {
        Pop-Location
    }
}

if ($Admin) {
    if ($Path -ne "") {
        Start-Process -FilePath $ExePath -ArgumentList "`"$Path`"" -Verb RunAs
    } else {
        Start-Process -FilePath $ExePath -Verb RunAs
    }
} else {
    if ($Path -ne "") {
        Start-Process -FilePath $ExePath -ArgumentList "`"$Path`""
    } else {
        Start-Process -FilePath $ExePath
    }
}
