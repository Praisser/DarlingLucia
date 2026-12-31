# Packs the portable ZIP from the same files the installer gets.
param(
    [Parameter(Mandatory)][string]$Launcher,
    [Parameter(Mandatory)][string]$BinDir,
    [Parameter(Mandatory)][string]$OutFile
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

# Name in the ZIP = file. A list, so that no log, cache or local setting gets in.
# The launcher makes bin\victory.exe itself, as a link to DarlingLucia.exe.
$files = [ordered]@{
    'DarlingLucia Launcher.exe' = $Launcher
    'portable.txt'              = Join-Path $root 'launcher-tauri\portable\portable.txt'
    'LICENSE.txt'               = Join-Path $root 'LICENSE'
    'NOTICE.txt'                = Join-Path $root 'NOTICE'
    'bin/DarlingLucia.exe'      = Join-Path $BinDir 'DarlingLucia.exe'
    'bin/SDL3.dll'              = Join-Path $BinDir 'SDL3.dll'
}
$virageDir = Join-Path $BinDir 'virage'
if (Test-Path -LiteralPath (Join-Path $virageDir 'VIrage-App.exe')) {
    $virageRoot = (Resolve-Path -LiteralPath $virageDir).Path
    Get-ChildItem -LiteralPath $virageRoot -File -Recurse | Sort-Object FullName | ForEach-Object {
        $rel = $_.FullName.Substring($virageRoot.Length).TrimStart('\', '/').Replace('\', '/')
        $files["bin/virage/$rel"] = $_.FullName
    }
}
$hashes = @{}
foreach ($name in $files.Keys) {
    $file = Get-Item -LiteralPath $files[$name]
    if ($file.Length -eq 0) { throw "Empty input for ${name}: $file" }
    $hashes[$name] = (Get-FileHash -Algorithm SHA256 -LiteralPath $file.FullName).Hash
}

$OutFile = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutFile)
if (Test-Path -LiteralPath $OutFile) { Remove-Item -LiteralPath $OutFile }
$zip = [IO.Compression.ZipFile]::Open($OutFile, 'Create')
try {
    foreach ($name in $files.Keys) {
        $source = (Get-Item -LiteralPath $files[$name]).FullName
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $source, $name, 'Optimal')
    }
} finally { $zip.Dispose() }

# Read the ZIP back: exactly these files, byte for byte.
$zip = [IO.Compression.ZipFile]::OpenRead($OutFile)
$sha = [Security.Cryptography.SHA256]::Create()
try {
    if ($zip.Entries.Count -ne $files.Count) { throw "Expected $($files.Count) files, found $($zip.Entries.Count)" }
    foreach ($entry in $zip.Entries) {
        $stream = $entry.Open()
        try { $hash = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') } finally { $stream.Dispose() }
        if ($hash -ne $hashes[$entry.FullName]) { throw "Wrong content for $($entry.FullName)" }
    }
} finally { $sha.Dispose(); $zip.Dispose() }
Write-Output "Portable ZIP checked: $OutFile"
