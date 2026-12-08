param([string]$OutputName = 'DarlingLucia Test Launcher.exe')

$ErrorActionPreference = 'Stop'
$framework = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
$fontResources = [IO.Path]::GetTempFileName()
$assemblyName = [IO.Path]::GetFileNameWithoutExtension($OutputName)
$compilerArgs = @(
    '/nologo', '/target:winexe', '/platform:x64', '/optimize+'
    "/out:$OutputName", '/resource:Launcher.xaml,Launcher.xaml'
    "/resource:$fontResources,$assemblyName.g.resources"
    "/reference:$framework\WPF\PresentationFramework.dll"
    "/reference:$framework\WPF\PresentationCore.dll"
    "/reference:$framework\WPF\WindowsBase.dll"
    '/reference:System.Xaml.dll', '/reference:System.Web.Extensions.dll'
    '/reference:System.Windows.Forms.dll', '/reference:System.Drawing.dll', 'Launcher.cs', 'Backdrop.cs'
)

Push-Location -LiteralPath $PSScriptRoot
try {
    $writer = [Resources.ResourceWriter]::new($fontResources)
    try {
        foreach ($name in 'Poppins-Regular.ttf', 'Poppins-SemiBold.ttf', 'OFL.txt') {
            $stream = [IO.File]::OpenRead((Join-Path $PSScriptRoot "Fonts\$name"))
            $writer.AddResource(('fonts/' + $name.ToLowerInvariant()), $stream, $true)
        }
        $writer.Generate()
    }
    finally {
        $writer.Dispose()
    }
    & (Join-Path $framework 'csc.exe') @compilerArgs
    if ($LASTEXITCODE -ne 0) {
        throw "Launcher compilation exited with code $LASTEXITCODE"
    }
}
finally {
    Pop-Location
    Remove-Item -LiteralPath $fontResources -ErrorAction SilentlyContinue
}
