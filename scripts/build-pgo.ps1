[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("Instrument", "Merge", "Build", "MergeAndBuild")]
    [string]$Stage,

    [switch]$InstallTools,
    [switch]$ExportZst,
    [switch]$StageForLauncher,
    [switch]$ThinLto,
    [switch]$FatLto,

    [string]$TargetCpu = "",
    [string]$ProfileDir = "target\pgo-data",
    [string]$ProfilePath = ""
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$absProfileDir = if ([System.IO.Path]::IsPathRooted($ProfileDir)) {
    $ProfileDir
} else {
    Join-Path $repoRoot $ProfileDir
}
$mergedDefault = Join-Path $absProfileDir "merged.profdata"
$resolvedProfile = if ($ProfilePath) {
    if ([System.IO.Path]::IsPathRooted($ProfilePath)) { $ProfilePath } else { Join-Path $repoRoot $ProfilePath }
} else {
    $mergedDefault
}

function Get-LlvmProfdataPath {
    $sysroot = (& rustc --print sysroot).Trim()
    if ($LASTEXITCODE -ne 0 -or -not $sysroot) {
        throw "Failed to query rustc sysroot."
    }
    return Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\bin\llvm-profdata.exe"
}

function Build-EncodedRustflags([string[]]$ExtraArgs) {
    $sep = [char]0x1f
    $parts = New-Object System.Collections.Generic.List[string]
    if ($env:CARGO_ENCODED_RUSTFLAGS) {
        foreach ($p in ($env:CARGO_ENCODED_RUSTFLAGS -split [string]$sep)) {
            if ($p) { [void]$parts.Add($p) }
        }
    } elseif ($env:RUSTFLAGS) {
        foreach ($p in ($env:RUSTFLAGS -split '\s+')) {
            if ($p) { [void]$parts.Add($p) }
        }
    }
    $hasCpu = $false
    for ($i = 0; $i -lt $parts.Count; $i++) {
        if ($parts[$i] -like "*target-cpu=*") { $hasCpu = $true; break }
    }
    if (-not $hasCpu) {
        [void]$parts.Add("-C")
        if ($TargetCpu) {
            [void]$parts.Add("target-cpu=$TargetCpu")
        } else {
            [void]$parts.Add("target-cpu=x86-64-v3")
        }
    }
    foreach ($arg in $ExtraArgs) {
        [void]$parts.Add($arg)
    }
    return ($parts.ToArray() -join [string]$sep)
}

function Ensure-LlvmProfdata {
    $path = Get-LlvmProfdataPath
    if (-not (Test-Path $path)) {
        if ($InstallTools) {
            Write-Host "Installing llvm-tools-preview via rustup..." -ForegroundColor Cyan
            & rustup component add llvm-tools-preview
            if ($LASTEXITCODE -ne 0) {
                throw "rustup component add llvm-tools-preview failed with exit code $LASTEXITCODE."
            }
            $path = Get-LlvmProfdataPath
        }
        if (-not (Test-Path $path)) {
            throw "llvm-profdata.exe not found at '$path'. Run 'rustup component add llvm-tools-preview' or pass -InstallTools."
        }
    }
    return $path
}

function Invoke-MergeProfiles([string]$LlvmProfdata, [string]$OutPath) {
    $profrawFiles = Get-ChildItem -Path $absProfileDir -Filter "*.profraw" -ErrorAction SilentlyContinue
    if (-not $profrawFiles -or $profrawFiles.Count -eq 0) {
        throw "No .profraw files found in '$absProfileDir'. Run -Stage Instrument and collect a gameplay trace first."
    }
    Write-Host "Merging $($profrawFiles.Count) .profraw file(s) -> $OutPath ..." -ForegroundColor Cyan
    & $LlvmProfdata merge -o $OutPath @($profrawFiles.FullName)
    if ($LASTEXITCODE -ne 0) {
        throw "llvm-profdata merge failed with exit code $LASTEXITCODE."
    }
    $mergedSize = (Get-Item $OutPath).Length
    $mergedHash = (Get-FileHash -Algorithm SHA256 $OutPath).Hash.ToLowerInvariant()
    Write-Host "Merged profile: $OutPath ($mergedSize bytes)" -ForegroundColor Green
    Write-Host "SHA-256: $mergedHash"

    if ($ExportZst) {
        $zstd = Get-Command zstd -ErrorAction SilentlyContinue
        if ($zstd) {
            $outArchive = Join-Path $absProfileDir "darlinglucia-pgo.profdata.zst"
            & $zstd.Source -19 -f $OutPath -o $outArchive
            if ($LASTEXITCODE -ne 0) { throw "zstd compression failed with exit code $LASTEXITCODE." }
        } else {
            $outArchive = Join-Path $absProfileDir "darlinglucia-pgo.profdata.zip"
            Compress-Archive -Path $OutPath -DestinationPath $outArchive -Force
        }
        $archSize = (Get-Item $outArchive).Length
        $archHash = (Get-FileHash -Algorithm SHA256 $outArchive).Hash.ToLowerInvariant()
        Write-Host "Exported archive: $outArchive ($archSize bytes)" -ForegroundColor Green
        Write-Host "Archive SHA-256: $archHash"
    }
}

Push-Location $repoRoot
$prevRustflags = $env:RUSTFLAGS
$prevEncoded = $env:CARGO_ENCODED_RUSTFLAGS
try {
    New-Item -ItemType Directory -Force -Path $absProfileDir | Out-Null

    if ($ThinLto -and $FatLto) {
        throw "Specify at most one of -ThinLto or -FatLto."
    }
    $ltoArgs = @()
    if ($ThinLto) {
        $ltoArgs = @("-C", "lto=thin")
    } elseif ($FatLto) {
        $ltoArgs = @("-C", "lto=fat")
    }
    $ltoLabel = if ($ThinLto) { "Thin LTO" } elseif ($FatLto) { "Fat LTO" } else { "Default LTO" }

    if ($Stage -eq "Instrument") {
        $null = Ensure-LlvmProfdata
        Get-ChildItem -Path $absProfileDir -Filter "*.profraw" -ErrorAction SilentlyContinue | Remove-Item -Force
        if (Test-Path $mergedDefault) { Remove-Item -Force $mergedDefault }

        $encoded = Build-EncodedRustflags (@(
            "-Cprofile-generate=$absProfileDir",
            "--cfg",
            "larp_pgo_gen"
        ) + $ltoArgs)
        Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
        $env:CARGO_ENCODED_RUSTFLAGS = $encoded

        Write-Host "Building instrumented DarlingLucia.exe ($ltoLabel + x86-64-v3)..." -ForegroundColor Cyan
        & cargo build --release --locked -p larp --bin DarlingLucia
        if ($LASTEXITCODE -ne 0) {
            throw "Instrumented cargo build failed with exit code $LASTEXITCODE."
        }

        $exePath = Join-Path $repoRoot "target\release\DarlingLucia.exe"
        Write-Host ""
        Write-Host "Instrumented build ready: $exePath" -ForegroundColor Green
        Write-Host "Next steps:" -ForegroundColor Yellow
        Write-Host "  1. Copy '$exePath' into your launcher bin folder."
        Write-Host "  2. Run a 3-5 minute dense driving session and close the game cleanly so .profraw files flush into:"
        Write-Host "     $absProfileDir"
        Write-Host "  3. Merge and build the PGO-optimized binary:"
        Write-Host "     .\scripts\build-pgo.ps1 -Stage MergeAndBuild -ExportZst"
        return
    }

    if ($Stage -eq "Merge") {
        $llvmProfdata = Ensure-LlvmProfdata
        Invoke-MergeProfiles -LlvmProfdata $llvmProfdata -OutPath $resolvedProfile
        return
    }

    if ($Stage -eq "MergeAndBuild") {
        $profrawFiles = Get-ChildItem -Path $absProfileDir -Filter "*.profraw" -ErrorAction SilentlyContinue
        if ($profrawFiles -and $profrawFiles.Count -gt 0) {
            $llvmProfdata = Ensure-LlvmProfdata
            Invoke-MergeProfiles -LlvmProfdata $llvmProfdata -OutPath $resolvedProfile
        } elseif (-not (Test-Path $resolvedProfile)) {
            throw "Neither .profraw files nor existing profile '$resolvedProfile' were found."
        }
    }

    if (-not (Test-Path $resolvedProfile)) {
        throw "PGO profile not found at '$resolvedProfile'."
    }

    $buildRs = Join-Path $repoRoot "apps\larp\build.rs"
    if (Test-Path $buildRs) {
        (Get-Item $buildRs).LastWriteTime = Get-Date
    }

    $encoded = Build-EncodedRustflags (@(
        "-Cprofile-use=$resolvedProfile",
        "-Cllvm-args=-pgo-warn-missing-function",
        "-Cllvm-args=-enable-ext-tsp-block-placement=true",
        "-Cllvm-args=-hot-callsite-threshold=1000"
    ) + $ltoArgs)
    Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
    $env:CARGO_ENCODED_RUSTFLAGS = $encoded

    Write-Host "Building PGO-optimized DarlingLucia.exe ($ltoLabel + x86-64-v3 + ext-tsp)..." -ForegroundColor Cyan
    & cargo build --release --locked -p larp --bin DarlingLucia
    if ($LASTEXITCODE -ne 0) {
        throw "PGO-use cargo build failed with exit code $LASTEXITCODE."
    }

    $exePath = Join-Path $repoRoot "target\release\DarlingLucia.exe"
    $size = (Get-Item $exePath).Length
    $hash = (Get-FileHash -Algorithm SHA256 $exePath).Hash.ToLowerInvariant()
    Write-Host "PGO-optimized build complete: $exePath ($size bytes)" -ForegroundColor Green
    Write-Host "SHA-256: $hash"

    if ($StageForLauncher) {
        $stageDir = Join-Path $repoRoot "launcher-tauri\src-tauri\resources\bin"
        New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
        $stageExe = Join-Path $stageDir "DarlingLucia.exe"
        Copy-Item -Force $exePath $stageExe
        Write-Host "Staged for launcher: $stageExe" -ForegroundColor Cyan
    }
}
finally {
    if ($null -eq $prevRustflags) {
        Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
    } else {
        $env:RUSTFLAGS = $prevRustflags
    }
    if ($null -eq $prevEncoded) {
        Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
    } else {
        $env:CARGO_ENCODED_RUSTFLAGS = $prevEncoded
    }
    Pop-Location
}
