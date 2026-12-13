[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("Instrument", "MergeAndBuild")]
    [string]$Stage,

    [switch]$InstallTools,

    [string]$ProfileDir = "target\pgo-data"
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$absProfileDir = if ([System.IO.Path]::IsPathRooted($ProfileDir)) {
    $ProfileDir
} else {
    Join-Path $repoRoot $ProfileDir
}

function Get-LlvmProfdataPath {
    $sysroot = (& rustc --print sysroot).Trim()
    if ($LASTEXITCODE -ne 0 -or -not $sysroot) {
        throw "Failed to query rustc sysroot."
    }
    return Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\bin\llvm-profdata.exe"
}

$llvmProfdata = Get-LlvmProfdataPath
if (-not (Test-Path $llvmProfdata)) {
    if ($InstallTools) {
        Write-Host "Installing llvm-tools-preview via rustup..." -ForegroundColor Cyan
        & rustup component add llvm-tools-preview
        if ($LASTEXITCODE -ne 0) {
            throw "rustup component add llvm-tools-preview failed with exit code $LASTEXITCODE."
        }
        $llvmProfdata = Get-LlvmProfdataPath
    }
    if (-not (Test-Path $llvmProfdata)) {
        Write-Error ("llvm-profdata.exe not found at '$llvmProfdata'.`n" +
            "Install it with: rustup component add llvm-tools-preview`n" +
            "Or re-run this script with -InstallTools.")
        exit 1
    }
}

Push-Location $repoRoot
$prevRustflags = $env:RUSTFLAGS
try {
    New-Item -ItemType Directory -Force -Path $absProfileDir | Out-Null

    if ($Stage -eq "Instrument") {
        Get-ChildItem -Path $absProfileDir -Filter "*.profraw" -ErrorAction SilentlyContinue | Remove-Item -Force
        $mergedPath = Join-Path $absProfileDir "merged.profdata"
        if (Test-Path $mergedPath) {
            Remove-Item -Force $mergedPath
        }

        # Setting RUSTFLAGS overrides .cargo/config.toml, so keep -C target-cpu=x86-64-v3 explicit.
        $env:RUSTFLAGS = "-C target-cpu=x86-64-v3 -Cprofile-generate=$absProfileDir"
        Write-Host "Building instrumented release binary (Fat LTO + x86-64-v3)..." -ForegroundColor Cyan
        & cargo build --release -p larp
        if ($LASTEXITCODE -ne 0) {
            throw "Instrumented cargo build failed with exit code $LASTEXITCODE."
        }

        $exePath = Join-Path $repoRoot "target\release\larp.exe"
        Write-Host ""
        Write-Host "Instrumented build ready: $exePath" -ForegroundColor Green
        Write-Host "Next steps for 2-Pass City PGO:" -ForegroundColor Yellow
        Write-Host "  1. Copy '$exePath' to your play bin folder (e.g. G:\DarlingLucia\bin\DarlingLucia.exe)."
        Write-Host "  2. Launch with profile output enabled and drive in dense city for ~3 minutes:"
        Write-Host "     `$env:LLVM_PROFILE_FILE = `"$absProfileDir\larp-%p-%m.profraw`""
        Write-Host "     & `"G:\DarlingLucia\bin\DarlingLucia.exe`""
        Write-Host "  3. Exit the game cleanly, then run:"
        Write-Host "     .\scripts\build-pgo.ps1 -Stage MergeAndBuild"
    }
    else {
        $profrawFiles = Get-ChildItem -Path $absProfileDir -Filter "*.profraw" -ErrorAction SilentlyContinue
        if (-not $profrawFiles -or $profrawFiles.Count -eq 0) {
            throw "No .profraw files found in '$absProfileDir'. Run -Stage Instrument and collect a city gameplay trace first."
        }

        $mergedPath = Join-Path $absProfileDir "merged.profdata"
        Write-Host "Merging $($profrawFiles.Count) .profraw file(s) -> $mergedPath ..." -ForegroundColor Cyan
        & $llvmProfdata merge -o $mergedPath @($profrawFiles.FullName)
        if ($LASTEXITCODE -ne 0) {
            throw "llvm-profdata merge failed with exit code $LASTEXITCODE."
        }

        # Setting RUSTFLAGS overrides .cargo/config.toml, so keep -C target-cpu=x86-64-v3 explicit.
        $env:RUSTFLAGS = "-C target-cpu=x86-64-v3 -Cprofile-use=$mergedPath -Cllvm-args=-pgo-warn-missing-function"
        Write-Host "Building PGO-optimized release binary (Fat LTO + x86-64-v3)..." -ForegroundColor Cyan
        & cargo build --release -p larp
        if ($LASTEXITCODE -ne 0) {
            throw "PGO-use cargo build failed with exit code $LASTEXITCODE."
        }

        $exePath = Join-Path $repoRoot "target\release\larp.exe"
        $size = (Get-Item $exePath).Length
        Write-Host "PGO-optimized build complete: $exePath ($size bytes)" -ForegroundColor Green
    }
}
finally {
    if ($null -eq $prevRustflags) {
        Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
    } else {
        $env:RUSTFLAGS = $prevRustflags
    }
    Pop-Location
}
