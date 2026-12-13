[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
. (Join-Path $PSScriptRoot 'thumbnail-package.ps1')

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
    $elevated = Start-Process -FilePath 'powershell.exe' -Verb RunAs -WindowStyle Hidden -ArgumentList $arguments -Wait -PassThru
    exit $elevated.ExitCode
}

if (-not [Environment]::Is64BitProcess) { throw 'Run the 64-bit version of PowerShell.' }
Assert-PackageDirectory $installDirectory
Assert-PackageDirectory $packagesDirectory
foreach ($root in @($thumbnailBackupRoot, $legacyBackupRoot)) {
    if (!(Test-Path $root)) { continue }
    foreach ($backupKey in Get-ChildItem $root) {
        Restore-BackupKey -BackupKey $backupKey -OwnedIds ($ourClassIds + $oldPreviewClassIds)
    }
    Remove-Item -LiteralPath $root -Force -ErrorAction SilentlyContinue
}

foreach ($classId in ($ourClassIds + $oldPreviewClassIds)) {
    $classKey = "Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\CLSID\$classId"
    $inprocKey = Join-Path $classKey 'InprocServer32'
    if (Test-Path -LiteralPath $inprocKey) {
        $server = [string](Get-Item -LiteralPath $inprocKey).GetValue('')
        if (!$server.StartsWith("$installDirectory\", [StringComparison]::OrdinalIgnoreCase)) { continue }
        Remove-Item -LiteralPath $classKey -Recurse -Force
    }
    Remove-ItemProperty -LiteralPath $approvedExtensions -Name $classId -ErrorAction SilentlyContinue
}
Remove-Item -LiteralPath $uninstallKey -Recurse -Force -ErrorAction SilentlyContinue
Send-ThumbnailAssociationChange

# A locked DLL can survive until Shell releases it. Never unload it forcibly.
Remove-OldThumbnailPackages
foreach ($name in ($maintenanceFiles + $packageFiles + @('current-package.txt','extensions.txt','Explorer3DPreview.pdb'))) {
    $file = Join-Path $installDirectory $name
    if (Test-Path -LiteralPath $file -PathType Leaf) {
        Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue
    }
}
foreach ($folder in @($packagesDirectory, $installDirectory)) {
    try { [IO.Directory]::Delete($folder, $false) } catch [IO.IOException] { }
}
Write-Host 'STL, 3MF & STEP Thumbnail Preview handlers were removed.' -ForegroundColor Green
