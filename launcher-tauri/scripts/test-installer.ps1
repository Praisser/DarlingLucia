# Exercise the real NSIS conditions without installing anything.
param([Parameter(Mandatory)][string]$MakeNsis)
$ErrorActionPreference = 'Stop'
$scriptPath = (Resolve-Path "$PSScriptRoot/../installer/installer.nsi").Path
$bin = [IO.Directory]::CreateTempSubdirectory('dl-package-').FullName

function Assert-Payload([string]$Model) {
    $lines = & $MakeNsis '/PPO' "/DBIN_DIR=$bin" $scriptPath
    if ($LASTEXITCODE) { throw "NSIS preprocessing failed for $Model" }
    $files = @{}
    $deleted = @{}
    foreach ($line in $lines) {
        if ($line -match '^SetOutPath "\$INSTDIR(.*)"') { $folder = $Matches[1] }
        if ($line -match '^File "/oname=([^"]+)" "([^"]+)"' -and $Matches[2].StartsWith("$bin\")) {
            $files["$folder\$($Matches[1])"] = $Matches[2]
        }
        if ($line -match '^Delete "\$INSTDIR(.*)"') { $deleted[$Matches[1]] = $true }
    }
    foreach ($key in $files.Keys) {
        if (!$deleted.ContainsKey($key)) { throw "Missing uninstall rule for $key" }
    }
    if (!$files['\bin\DarlingLucia.exe'] -or $files['\bin\DarlingLucia.exe'] -ne $files['\bin\victory.exe']) {
        throw 'Runtime and alias must use the same input'
    }
    if (!$files['\bin\SDL3.dll']) { throw 'Missing SDL' }
    $sr = $files['\bin\streamline\nvngx_dlss.dll']
    if ($Model) {
        if ($sr -ne "$bin\$Model\nvngx_dlss.dll") { throw "Wrong Streamline model source for $Model" }
        if (!$files['\bin\streamline\sl.interposer.dll']) { throw 'Missing interposer' }
    } elseif ($sr) { throw 'Unexpected SR payload in a build without SDKs' }
}

$fixtures = @("$bin\streamline\sl.interposer.dll", "$bin\streamline\nvngx_dlss.dll", "$bin\dlss\nvngx_dlss.dll")
try {
    New-Item -ItemType Directory -Path "$bin\streamline","$bin\dlss" | Out-Null
    Assert-Payload ''
    New-Item -ItemType File -Path $fixtures[0],$fixtures[1] | Out-Null
    Assert-Payload 'streamline'
    New-Item -ItemType File -Path $fixtures[2] | Out-Null
    Assert-Payload 'dlss'
    Write-Output 'NSIS runtime, SDK layouts and matching uninstall rules passed'
} finally {
    foreach ($file in $fixtures) { [IO.File]::Delete($file) }
    foreach ($dir in "$bin\streamline","$bin\dlss",$bin) { [IO.Directory]::Delete($dir) }
}
