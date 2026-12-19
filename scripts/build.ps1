#requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Release',
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$solution = Join-Path $root 'Explorer3DPreview.sln'
$output = Join-Path $root 'artifacts\Explorer3DPreview'
$native = Join-Path $root 'artifacts\rust-preview'
. (Join-Path $PSScriptRoot 'thumbnail-package.ps1')

& (Join-Path $PSScriptRoot 'build-native.ps1') -Offline:$Offline
if (!(Test-Path -LiteralPath (Join-Path $root 'assets\Explorer3DPreview.ico'))) {
    & (Join-Path $PSScriptRoot 'build-icon.ps1')
}
& dotnet build $solution -c $Configuration -p:Platform=x64 --nologo
if ($LASTEXITCODE -ne 0) { throw 'Build failed.' }

$buildOutput = Join-Path $root "Explorer3DPreview\bin\x64\$Configuration\net6.0-windows"
Assert-PackageDirectory $output
[void][IO.Directory]::CreateDirectory($output)
foreach ($file in $packageFiles) {
    $source = switch ($file) {
        'Explorer3DPreview.Native.dll'  { Join-Path $native 'explorer_stl.dll' }
        'Explorer3DPreview.Worker.exe'  { Join-Path $native $file }
        'Explorer3DPreview.NOTICES.txt' { Join-Path $native $file }
        'Explorer3DPreview.ico'         { Join-Path $root "assets\$file" }
        default                         { Join-Path $buildOutput $file }
    }
    Copy-Item -LiteralPath $source -Destination (Join-Path $output $file) -Force
}
foreach ($file in ($maintenanceFiles + 'install.ps1')) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination $output -Force
}

Write-Host "Package ready: $output" -ForegroundColor Green
