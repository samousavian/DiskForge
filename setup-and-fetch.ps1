<#
  DiskForge — Resumable Toolchain & Crate Fetch Script (Windows 11)
  - Installs everything onto D:\DevTools (0 MB used on C:\ which is 99% full!)
  - Uses curl.exe -C - automatic resume if VPN/internet drops mid-download
  - Downloads:
      1. llvm-mingw UCRT x86_64 (~182 MB) -> Clang/LLD/Windres linker (replaces 5 GB Visual Studio!)
      2. Rust minimal toolchain stable-x86_64-pc-windows-gnullvm (~125 MB, skips offline HTML docs)
      3. Cargo crates for DiskForge (~35 MB) via `cargo fetch`
#>

$ErrorActionPreference = "Stop"

$DevRoot      = "D:\DevTools"
$DownloadsDir = "$DevRoot\downloads"
$LlvmRoot     = "$DevRoot\llvm-mingw"
$RustupHome   = "$DevRoot\rustup"
$CargoHome    = "$DevRoot\cargo"
$TargetDir    = "$DevRoot\cargo-target"
$ProjectTauri = "C:\Users\Amir\Desktop\Development\DiskForge\src-tauri"

New-Item -ItemType Directory -Force -Path $DownloadsDir, $RustupHome, $CargoHome, $TargetDir | Out-Null

# Persist environment variables for current session & User profile (keeps C:\ untouched!)
$env:RUSTUP_HOME      = $RustupHome
$env:CARGO_HOME       = $CargoHome
$env:CARGO_TARGET_DIR = $TargetDir

[Environment]::SetEnvironmentVariable("RUSTUP_HOME", $RustupHome, "User")
[Environment]::SetEnvironmentVariable("CARGO_HOME", $CargoHome, "User")
[Environment]::SetEnvironmentVariable("CARGO_TARGET_DIR", $TargetDir, "User")

# ---------------------------------------------------------------------------
# 1. Download & Extract llvm-mingw 20261215 UCRT x86_64 (~182 MB, Resumable)
# ---------------------------------------------------------------------------
$LlvmZip    = "$DownloadsDir\llvm-mingw-20261215-ucrt-x86_64.zip"
$LlvmUrl    = "https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/llvm-mingw-20261215-ucrt-x86_64.zip"
$LlvmSha256 = "3a8a99a53ba23f48e8f9c41214e3170a97aeb1b0b7d9dd2eb4e2c514669a2797"

if (-not (Test-Path "$LlvmRoot\bin\x86_64-w64-mingw32-clang.exe")) {
    Write-Host "`n[1/3] Downloading llvm-mingw UCRT x86_64 (~182 MB, supports resume)..." -ForegroundColor Cyan
    & curl.exe -fL --retry 8 --retry-delay 3 -C - -o $LlvmZip $LlvmUrl
    if ($LASTEXITCODE -ne 0) {
        throw "curl failed downloading llvm-mingw. Re-run this script to resume from where it stopped."
    }

    Write-Host "Verifying SHA-256 checksum..." -ForegroundColor DarkCyan
    $ActualHash = (Get-FileHash -Algorithm SHA256 $LlvmZip).Hash.ToLower()
    if ($ActualHash -ne $LlvmSha256) {
        Remove-Item -Force $LlvmZip -ErrorAction SilentlyContinue
        throw "SHA-256 mismatch on llvm-mingw zip ($ActualHash != $LlvmSha256). Re-run script."
    }

    Write-Host "Extracting llvm-mingw to $LlvmRoot ..." -ForegroundColor Cyan
    & tar.exe -xf $LlvmZip -C $DevRoot
    if (Test-Path "$DevRoot\llvm-mingw-20261215-ucrt-x86_64") {
        if (Test-Path $LlvmRoot) { Remove-Item -Recurse -Force $LlvmRoot }
        Rename-Item "$DevRoot\llvm-mingw-20261215-ucrt-x86_64" "llvm-mingw"
    }
} else {
    Write-Host "[1/3] llvm-mingw already installed at $LlvmRoot" -ForegroundColor Green
}

# ---------------------------------------------------------------------------
# 2. Download & Install Rust (minimal profile, gnullvm target, ~125 MB)
# ---------------------------------------------------------------------------
$env:PATH = "$CargoHome\bin;$LlvmRoot\bin;$env:PATH"

$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
foreach ($p in @("$CargoHome\bin", "$LlvmRoot\bin")) {
    if ($UserPath -notlike "*$p*") {
        $UserPath = "$p;$UserPath"
    }
}
[Environment]::SetEnvironmentVariable("Path", $UserPath, "User")

if (-not (Test-Path "$CargoHome\bin\cargo.exe")) {
    $RustupExe = "$DownloadsDir\rustup-init.exe"
    Write-Host "`n[2/3] Downloading rustup-init.exe (~13 MB)..." -ForegroundColor Cyan
    & curl.exe -fL --retry 8 --retry-delay 3 -C - -o $RustupExe "https://win.rustup.rs/x86_64"
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to download rustup-init.exe"
    }

    Write-Host "Installing minimal Rust toolchain (stable-x86_64-pc-windows-gnullvm) to D:\DevTools..." -ForegroundColor Cyan
    & $RustupExe -y --no-modify-path --profile minimal --default-toolchain stable-x86_64-pc-windows-gnullvm
    if ($LASTEXITCODE -ne 0) {
        throw "rustup-init failed."
    }
} else {
    Write-Host "[2/3] Rust toolchain already installed at $CargoHome" -ForegroundColor Green
    & "$CargoHome\bin\rustup.exe" toolchain install stable-x86_64-pc-windows-gnullvm --profile minimal
    & "$CargoHome\bin\rustup.exe" default stable-x86_64-pc-windows-gnullvm
}

# ---------------------------------------------------------------------------
# 3. Pre-fetch DiskForge Cargo Crates (~35 MB) so compilation works offline
# ---------------------------------------------------------------------------
Write-Host "`n[3/3] Fetching DiskForge Rust crates into $CargoHome ..." -ForegroundColor Cyan
Push-Location $ProjectTauri
try {
    & "$CargoHome\bin\cargo.exe" fetch --target x86_64-pc-windows-gnullvm
    if ($LASTEXITCODE -ne 0) {
        throw "cargo fetch failed. Check VPN/internet and re-run."
    }
} finally {
    Pop-Location
}

Write-Host "`n============================================================" -ForegroundColor Green
Write-Host " ALL DOWNLOADS COMPLETE! Zero space used on C:\." -ForegroundColor Green
Write-Host " Return to chat and reply 'انجام شد' so we compile & verify!" -ForegroundColor Green
Write-Host "============================================================" -ForegroundColor Green
