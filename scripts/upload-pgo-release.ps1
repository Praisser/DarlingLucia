[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Tag,

    [string]$ExePath = "target\release\DarlingLucia.exe",
    [string]$PdbPath = "target\release\DarlingLucia.pdb",
    [string]$ProfilePath = "target\pgo-data\merged.profdata",
    [switch]$CreateIfMissing,
    [switch]$Prerelease
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$resolve = {
    param([string]$p)
    if ([System.IO.Path]::IsPathRooted($p)) { $p } else { Join-Path $repoRoot $p }
}

$exe = & $resolve $ExePath
$pdb = & $resolve $PdbPath
$prof = & $resolve $ProfilePath

if (-not (Test-Path $prof)) {
    throw "PGO profile not found at '$prof'. Build with scripts/build-pgo.ps1 (-Stage MergeAndBuild) first."
}
if (-not (Test-Path $exe)) {
    throw "PGO binary not found at '$exe'. Run scripts/build-pgo.ps1 -Stage Build first."
}
if (-not (Test-Path $pdb)) {
    throw "Matching PDB not found at '$pdb'."
}

$exeItem = Get-Item $exe
$pdbItem = Get-Item $pdb
$profItem = Get-Item $prof
if ($exeItem.LastWriteTimeUtc -lt $profItem.LastWriteTimeUtc) {
    throw "Refusing upload: '$exe' ($($exeItem.LastWriteTimeUtc)) is older than '$prof' ($($profItem.LastWriteTimeUtc)); rebuild with scripts/build-pgo.ps1 -Stage Build."
}

$exeHash = (Get-FileHash -Algorithm SHA256 $exe).Hash.ToLowerInvariant()
$pdbHash = (Get-FileHash -Algorithm SHA256 $pdb).Hash.ToLowerInvariant()
$profHash = (Get-FileHash -Algorithm SHA256 $prof).Hash.ToLowerInvariant()

$sumsFile = Join-Path $repoRoot "SHA256SUMS-pgo.txt"
Set-Content -Path $sumsFile -Value @(
    "$exeHash  DarlingLucia.exe",
    "$pdbHash  DarlingLucia.pdb",
    "$profHash  merged.profdata"
) -Encoding ascii

Write-Host "Verified PGO release artifacts for tag '$Tag':" -ForegroundColor Green
Write-Host "  DarlingLucia.exe: $($exeItem.Length) bytes | SHA-256: $exeHash"
Write-Host "  DarlingLucia.pdb: $($pdbItem.Length) bytes | SHA-256: $pdbHash"
Write-Host "  merged.profdata : $($profItem.Length) bytes | SHA-256: $profHash"

& gh release view $Tag *> $null
if ($LASTEXITCODE -ne 0) {
    if (-not $CreateIfMissing) {
        throw "GitHub Release '$Tag' does not exist (pass -CreateIfMissing to create it)."
    }
    $args = @("release", "create", $Tag, $exe, $pdb, $sumsFile, "--title", "DarlingLucia $Tag (PGO)", "--generate-notes")
    if ($Prerelease) { $args += "--prerelease" }
    & gh @args
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} else {
    & gh release upload $Tag $exe $pdb $sumsFile --clobber
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
