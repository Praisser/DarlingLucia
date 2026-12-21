# Save as: D:\gta 6 recomp\scripts\Record-DarlingLuciaSamply.ps1
# Run from an Administrator PowerShell window AFTER playing your clean 3-min baseline in DarlingLucia.exe
param(
    [int]$RateHz = 1000,
    [string]$Distiller = "D:\gta 6 recomp\scripts\Distill-DarlingLuciaSamply.ps1"
)

$ErrorActionPreference = "Stop"

# 1. Require Administrator (Windows ETW)
if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "Run PowerShell as Administrator (required by Windows ETW)."
}

# 2. Verify samply is installed
$samplyCmd = Get-Command samply -ErrorAction SilentlyContinue
if (-not $samplyCmd) {
    throw 'samply not found. Install with: powershell -ExecutionPolicy Bypass -c "irm https://github.com/mstange/samply/releases/download/samply-v0.13.1/samply-installer.ps1 | iex"'
}

# 3. Find running DarlingLucia.exe (largest WorkingSet = game process, never Launcher)
$proc = Get-Process -Name "DarlingLucia" -ErrorAction SilentlyContinue | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
if (-not $proc) {
    throw "DarlingLucia.exe is not running! Launch the game, play your clean baseline first, then run this script."
}

$exeDir  = try { Split-Path $proc.Path -Parent } catch { "" }
$stamp   = Get-Date -Format "yyyyMMdd_HHmmss"
$outDir  = Join-Path ([Environment]::GetFolderPath("Desktop")) "DL_Samply"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

# 4. Snapshot clean pre-samply session log before ETW begins
$curLog = Get-ChildItem "C:\Users\satya\AppData\Local\DarlingLucia\Logs\session-*.log" -ErrorAction SilentlyContinue |
          Sort-Object LastWriteTime -Descending | Select-Object -First 1
if ($curLog) {
    $cleanCopy = Join-Path $outDir ("PreSamply_Clean_{0}_{1}" -f $stamp, $curLog.Name)
    Copy-Item $curLog.FullName $cleanCopy -Force
    Write-Host "Clean pre-samply log saved: $cleanCopy" -ForegroundColor Green
}

# 5. Detect supported flags & build space-safe argument string
$help = (& $samplyCmd.Source record --help 2>&1) -join "`n"
$profileOut = Join-Path $outDir ("DarlingLucia_PGO_{0}.json.gz" -f $stamp)
$parts = [System.Collections.Generic.List[string]]::new()
$parts.Add("record"); $parts.Add("-a"); $parts.Add("--save-only")
$parts.Add("-o"); $parts.Add('"' + $profileOut + '"')
$parts.Add("--rate"); $parts.Add($RateHz.ToString())

if ($help -match "--presymbolicate\b") { $parts.Add("--presymbolicate") }
elseif ($help -match "--unstable-presymbolicate\b") { $parts.Add("--unstable-presymbolicate") }

if ($help -match "--symbol-dir\b") {
    $symDirs = @("D:\gta 6 recomp\DarlingLucia\target\release", $exeDir) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -Unique
    foreach ($d in $symDirs) { $parts.Add("--symbol-dir"); $parts.Add('"' + $d + '"') }
}
if ($help -match "--windows-symbol-server\b") {
    $parts.Add("--windows-symbol-server"); $parts.Add('"https://msdl.microsoft.com/download/symbols"')
}

Write-Host ("Matched : DarlingLucia.exe (PID {0}, {1} MB RAM)" -f $proc.Id, [Math]::Round($proc.WorkingSet64 / 1MB)) -ForegroundColor Cyan
Write-Host ">>> A second samply window will open. Drive 45-60s downtown, then press Ctrl+C ONCE inside the samply window! <<<" -ForegroundColor Yellow

# 6. Run samply in its own console so Ctrl+C cleanly stops samply while keeping this script alive
Start-Process -FilePath $samplyCmd.Source -ArgumentList ($parts -join " ") -Wait

if (-not (Test-Path $profileOut)) { throw "Profile not written: $profileOut" }
& $Distiller -ProfilePath $profileOut -TargetPid $proc.Id