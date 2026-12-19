[CmdletBinding()]
param([string]$ExtensionsFile, [switch]$Plan)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'thumbnail-package.ps1')
$selectionStore = Join-Path $installDirectory 'extensions.txt'
if (![string]::IsNullOrWhiteSpace($ExtensionsFile)) {
    $selectedExtensions = @(Get-Content -LiteralPath $ExtensionsFile)
} elseif (!$Plan -and (Test-Path -LiteralPath $selectionStore)) {
    $selectedExtensions = @(Get-Content -LiteralPath $selectionStore)
} else {
    $selectedExtensions = @($allExtensions)
}
$selectedExtensions = @($selectedExtensions | ForEach-Object { $_.Trim().ToLowerInvariant() } |
    Where-Object { $_ -in $allExtensions } | Select-Object -Unique)
if ($selectedExtensions.Count -eq 0) { throw 'No supported file extensions were selected.' }
$routes = @(Get-ThumbnailPlan $selectedExtensions)
if ($routes.Count -ne $selectedExtensions.Count) { throw 'Duplicate or missing thumbnail route.' }
if ($Plan) { return $routes }

[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
    if (-not [string]::IsNullOrWhiteSpace($ExtensionsFile)) { $arguments += " -ExtensionsFile `"$ExtensionsFile`"" }
    $elevated = Start-Process -FilePath 'powershell.exe' -Verb RunAs -WindowStyle Hidden -ArgumentList $arguments -Wait -PassThru
    exit $elevated.ExitCode
}
if (-not [Environment]::Is64BitProcess) { throw 'Run the 64-bit version of PowerShell.' }

trap {
    $details = ($_ | Format-List * -Force | Out-String)
    try { Set-Content -LiteralPath (Join-Path $PSScriptRoot 'install-error.log') -Value $details -Encoding UTF8 }
    catch { }
    Write-Error $details
    exit 1
}

$runtimeInstalled = (& dotnet --list-runtimes 2>$null) -match '^Microsoft\.WindowsDesktop\.App 6\.'
if (-not $runtimeInstalled) {
    throw '.NET 6 Desktop Runtime x64 was not found. Install it from https://dotnet.microsoft.com/download/dotnet/6.0'
}

# Verify the payload before modifying any Shell registrations.
foreach ($file in ($packageFiles + $maintenanceFiles)) {
    $source = Join-Path $PSScriptRoot $file
    if (!(Test-Path -LiteralPath $source -PathType Leaf) -or (Get-Item -LiteralPath $source).Length -eq 0) {
        throw "Missing or empty file in thumbnail package: $file"
    }
}
Assert-PackageDirectory $installDirectory
Assert-PackageDirectory $packagesDirectory
# Explorer may keep the current COM host loaded for the whole session. Deploying each
# install to a fresh directory makes repair/reinstall safe without killing Explorer.
$versionDirectory = Join-Path $packagesDirectory ("$packageVersion-$([Guid]::NewGuid().ToString('N'))")
[void][IO.Directory]::CreateDirectory($versionDirectory)
foreach ($file in $packageFiles) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination $versionDirectory
}
foreach ($file in $maintenanceFiles) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination $installDirectory -Force
}

# One apartment-threaded in-process class per handler. The Rust provider
# exports DllGetClassObject directly and needs no registration executable.
if (!(Test-Path $approvedExtensions)) { New-Item -Path $approvedExtensions -Force | Out-Null }
foreach ($handler in $handlers) {
    $classKey = "Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\CLSID\$($handler.Id)"
    if (-not (Test-Path $classKey)) { New-Item -Path $classKey -Force | Out-Null }
    Set-Item -Path $classKey -Value $handler.Name
    $inprocKey = Join-Path $classKey 'InprocServer32'
    if (-not (Test-Path $inprocKey)) { New-Item -Path $inprocKey -Force | Out-Null }
    Set-Item -Path $inprocKey -Value (Join-Path $versionDirectory $handler.Library)
    New-ItemProperty -Path $inprocKey -Name 'ThreadingModel' -Value 'Apartment' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path $approvedExtensions -Name $handler.Id -Value $handler.Name -PropertyType String -Force | Out-Null
}

# Migrate 1.0/1.1: remove the heavy Alt+P preview handlers and restore what they replaced.
if (Test-Path $legacyBackupRoot) {
    Get-ChildItem $legacyBackupRoot | ForEach-Object { Restore-BackupKey -BackupKey $_ -OwnedIds $oldPreviewClassIds }
    Remove-Item -Path $legacyBackupRoot -Recurse -Force -ErrorAction SilentlyContinue
}
$progIds = @{}
foreach ($extension in @($allExtensions + $legacyCleanupExtensions)) {
    $extensionKey = "Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\$extension"
    $progId = if (Test-Path $extensionKey) { (Get-Item $extensionKey).GetValue('') } else { $null }
    $paths = @(
        "Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\SystemFileAssociations\$extension\shellex\$previewInterface",
        "$extensionKey\shellex\$previewInterface"
    )
    if ($progId -match '^[a-z0-9][a-z0-9._+ -]*$') {
        $progIds[$extension] = [string]$progId
        $paths += "Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\$progId\shellex\$previewInterface"
    }
    foreach ($path in $paths) {
        if ((Test-Path $path) -and ((Get-Item $path).GetValue('') -in $oldPreviewClassIds)) {
            Remove-Item -Path $path -Force
        }
    }
}
$previewHandlers = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\PreviewHandlers'
if (Test-Path $previewHandlers) {
    foreach ($classId in $oldPreviewClassIds) {
        Remove-ItemProperty -Path $previewHandlers -Name $classId -ErrorAction SilentlyContinue
    }
}

$readDefault = {
    param([string]$Path)
    if (Test-Path -LiteralPath $Path) { (Get-Item -LiteralPath $Path).GetValue('') }
}
$sharedIds = Get-SharedThumbnailProgIds $progIds
$bindings = @(Get-ThumbnailBindings $routes $progIds $readDefault $sharedIds)
Set-ThumbnailBindings $bindings
$registeredCount = @($bindings | Where-Object { $_.BackupName.EndsWith('_extension') }).Count
$preservedCount = $routes.Count - $registeredCount

Set-Content -LiteralPath $selectionStore -Value $selectedExtensions -Encoding ASCII
$uninstallScript = Join-Path $installDirectory 'uninstall.ps1'
$powerShellExe = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
$uninstallCommand = "`"$powerShellExe`" -NoProfile -ExecutionPolicy Bypass -File `"$uninstallScript`""
$displayIcon = Join-Path $versionDirectory 'Explorer3DPreview.ico'
# Remember the active package, then clean up copies that are no longer loaded. A
# locked previous package is harmless and will be retried on the next install.
Set-Content -LiteralPath (Join-Path $installDirectory 'current-package.txt') -Value $versionDirectory -Encoding UTF8
Remove-OldThumbnailPackages -Keep $versionDirectory
$installedSizeKb = [Math]::Ceiling(((Get-ChildItem -LiteralPath $versionDirectory -File | Measure-Object Length -Sum).Sum) / 1KB)
New-Item -Path $uninstallKey -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'DisplayName' -Value 'STL, 3MF & STEP Thumbnail Preview for Windows' -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'DisplayVersion' -Value $packageVersion -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'Publisher' -Value 'STL, 3MF & STEP Thumbnail Preview' -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'InstallLocation' -Value $installDirectory -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'DisplayIcon' -Value $displayIcon -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'UninstallString' -Value $uninstallCommand -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'QuietUninstallString' -Value $uninstallCommand -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'InstallDate' -Value (Get-Date -Format 'yyyyMMdd') -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'EstimatedSize' -Value ([int]$installedSizeKb) -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'NoModify' -Value 1 -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'NoRepair' -Value 1 -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name 'SelectedExtensions' -Value ($selectedExtensions -join ';') -PropertyType String -Force | Out-Null

Send-ThumbnailAssociationChange
Write-Host "Installed for $registeredCount extensions. Preserved $preservedCount existing providers." -ForegroundColor Green
