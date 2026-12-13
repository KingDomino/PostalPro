$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$srcDir = Join-Path $root 'src'
$distDir = Join-Path $root 'dist'
$outExe = Join-Path $distDir 'PostalPro.exe'

$csc = 'C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (-not (Test-Path $csc)) {
    throw "C# compiler not found at $csc"
}

$wpfDir = 'C:\Windows\Microsoft.NET\Framework64\v4.0.30319\WPF'
$uiaClient = Join-Path $wpfDir 'UIAutomationClient.dll'
$uiaTypes  = Join-Path $wpfDir 'UIAutomationTypes.dll'

New-Item -ItemType Directory -Force -Path $distDir | Out-Null

$sources = Get-ChildItem -Path $srcDir -Filter '*.cs' | ForEach-Object { $_.FullName }

$argsList = @(
    '/nologo',
    '/target:winexe',
    '/platform:x64',
    '/optimize+',
    "/out:$outExe",
    '/r:System.dll',
    '/r:System.Core.dll',
    '/r:System.Drawing.dll',
    '/r:System.Windows.Forms.dll',
    "/r:$uiaClient",
    "/r:$uiaTypes"
) + $sources

Write-Host "Compiling PostalPro.exe..."
& $csc @argsList
if ($LASTEXITCODE -ne 0) {
    throw "Compilation failed with exit code $LASTEXITCODE"
}

$fi = Get-Item $outExe
Write-Host "Built: $($fi.FullName) ($($fi.Length) bytes)"
