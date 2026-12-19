#requires -Version 7.0
[CmdletBinding()]
param(
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Release',
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'thumbnail-package.ps1')
$package = Join-Path $root 'artifacts\Explorer3DPreview'
$setupProject = Join-Path $root 'Explorer3DPreview.Setup\Explorer3DPreview.Setup.csproj'
$publishDirectory = Join-Path $root "artifacts\rust-preview\setup-$packageVersion\publish"
$verifyDirectory = Join-Path $root "artifacts\rust-preview\setup-$packageVersion\verify"
$installerPath = Join-Path $root "artifacts\STL-3MF-Thumbnail-Preview-Windows-$packageVersion.exe"

# Refuse to ship any process termination or broken PowerShell in the package.
foreach ($file in ($maintenanceFiles + 'install.ps1')) {
    $tokens = $errors = $null
    $ast = [Management.Automation.Language.Parser]::ParseFile(
        (Join-Path $PSScriptRoot $file), [ref]$tokens, [ref]$errors)
    if ($errors.Count -gt 0) { throw "$file failed to parse. $($errors[0].Message)" }
    $unsafeCommands = $ast.FindAll({
        param($node)
        $node -is [Management.Automation.Language.CommandAst] -and
            $node.GetCommandName() -match '^(Stop-Process|taskkill(?:\.exe)?|shutdown(?:\.exe)?)$'
    }, $true)
    if ($unsafeCommands.Count) { throw "Process termination detected in $file" }
}
$setupSource = Get-Content -LiteralPath (Join-Path $root 'Explorer3DPreview.Setup\Program.cs') -Raw
if ($setupSource -match '(?is)GetProcessesByName\s*\(\s*"explorer"\s*\).*?(?:Kill|CloseMainWindow)\s*\(') {
    throw 'The installer must never terminate File Explorer.'
}

& (Join-Path $PSScriptRoot 'build.ps1') -Configuration $Configuration -Offline:$Offline

# Compress both native files only in the installer. Compare each extracted
# file with the exact input below before accepting the published EXE.
$compressedBytes = 0
foreach ($binary in 'Explorer3DPreview.Native.dll','Explorer3DPreview.Worker.exe') {
    $compressed = Join-Path $root "artifacts\rust-preview\$binary.br"
    $source = [IO.File]::OpenRead((Join-Path $package $binary))
    try {
        $destination = [IO.File]::Create($compressed)
        try {
            $encoder = [IO.Compression.BrotliStream]::new($destination, [IO.Compression.CompressionLevel]::Optimal)
            try { $source.CopyTo($encoder) } finally { $encoder.Dispose() }
        } finally { $destination.Dispose() }
    } finally { $source.Dispose() }
    $compressedBytes += (Get-Item -LiteralPath $compressed).Length
}

Assert-PackageDirectory $publishDirectory
Assert-PackageDirectory $verifyDirectory
& dotnet publish $setupProject -c $Configuration -r win-x64 --self-contained false -o $publishDirectory --nologo
if ($LASTEXITCODE -ne 0) { throw 'Installer build failed.' }
$setupAssembly = Join-Path $root "Explorer3DPreview.Setup\bin\$Configuration\net6.0-windows\win-x64\Explorer3DPreview-Setup.dll"
& dotnet exec $setupAssembly --verify-package
if ($LASTEXITCODE -ne 0) { throw 'Embedded resource check failed.' }
& dotnet exec $setupAssembly --extract-payload $verifyDirectory
if ($LASTEXITCODE -ne 0) { throw 'Embedded payload extraction failed.' }

foreach ($file in ($packageFiles + $maintenanceFiles + 'install.ps1')) {
    $sourceHash = (Get-FileHash -LiteralPath (Join-Path $package $file) -Algorithm SHA256).Hash
    $embeddedHash = (Get-FileHash -LiteralPath (Join-Path $verifyDirectory $file) -Algorithm SHA256).Hash
    if ($sourceHash -ne $embeddedHash) { throw "Embedded payload is stale: $file" }
}
$routes = @(& (Join-Path $verifyDirectory 'install.ps1') -Plan)
if ($routes.Count -ne $allExtensions.Count) { throw 'Payload association plan is incomplete.' }
& (Join-Path $PSScriptRoot 'test-thumbnail-package.ps1') -Package $verifyDirectory
foreach ($route in $routes) {
    if (!(Test-Path -LiteralPath (Join-Path $verifyDirectory $route.Library) -PathType Leaf)) {
        throw "Missing COM server for $($route.Extension)"
    }
}

# Activate the exact payload through a temporary, thread-local COM manifest.
$compareProject = Join-Path $root 'native/compare/Compare.csproj'
& dotnet build $compareProject -c $Configuration -p:Platform=x64 --nologo
if ($LASTEXITCODE -ne 0) { throw 'Comparison tool build failed.' }
$runner = Join-Path $root "native/compare/bin/x64/$Configuration/net6.0-windows/Compare.dll"
& dotnet $runner --activate $verifyDirectory
if ($LASTEXITCODE -ne 0) { throw 'Staged COM activation failed.' }

$publishedExe = Join-Path $publishDirectory 'Explorer3DPreview-Setup.exe'
if ((Get-Item -LiteralPath $publishedExe).Length -lt $compressedBytes) {
    throw 'Installer is smaller than its embedded native files.'
}
Copy-Item -LiteralPath $publishedExe -Destination $installerPath -Force
$installer = Get-Item -LiteralPath $installerPath
$hash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash
Set-Content -LiteralPath "$installerPath.sha256" -Value "$hash  $($installer.Name)" -Encoding ascii
Write-Host "Verified $($routes.Count) routes. Installer ready at $installerPath ($([math]::Round($installer.Length / 1MB, 2)) MiB)." -ForegroundColor Green
