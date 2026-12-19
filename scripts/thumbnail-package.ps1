# Windows PowerShell 5.1 and PowerShell 7. Pure definitions, also used by -Plan.
$packageVersion = '1.5.2'
$nativeClassId = '{A6363CB0-45E3-4E0C-B7E8-35D82D88AC72}'
$meshClassId = '{16EAEC3D-A095-4F3D-9D29-FEAC9D26520D}'
$embeddedClassId = '{961034D4-4D2D-4AD2-AE59-0672E6A3AF99}'
$oldThumbnailClassIds = @('{A3D8F82E-0B62-49C7-A20E-A1566F8B4271}','{49724923-52F5-40E4-A743-3F8904BDFF91}')
$oldPreviewClassIds = @('{F1A470E4-6AA0-45FC-BE6F-A93E420A7BD7}','{025DEA72-D29D-4DD9-8428-89BC4A2F0D0B}')
$thumbnailInterface = '{E357FCCD-A995-4576-B01F-234630154E96}'
$previewInterface = '{8895B1C6-B41F-4C1C-A562-0D564250836F}'
$installDirectory = Join-Path $env:ProgramFiles 'Explorer3DPreview'
$packagesDirectory = Join-Path $installDirectory 'packages'
$thumbnailBackupRoot = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Explorer3DPreview\ThumbnailBackup'
$legacyBackupRoot = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Explorer3DPreview\AssociationBackup'
$approvedExtensions = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Shell Extensions\Approved'
$uninstallKey = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Explorer3DPreview'
$nativeExtensions = @('.stl','.3mf','.obj','.ply','.step','.stp','.gcode','.gco')
$meshExtensions = @('.amf','.off')
$embeddedExtensions = @('.sldprt','.sdlprt','.sldasm','.slddrw','.prtdot','.asmdot','.drwdot','.eprt','.easm','.edrw')
$legacyCleanupExtensions = @(
    '.stpz','.iges','.igs','.x_t','.x_b','.xmt_txt','.xmt_bin','.sat','.sab',
    '.ifc','.vda','.wrl','.vrml','.3dxml','.jt','.3dm','.catpart','.catproduct','.ipt','.iam',
    '.prt','.asm','.neu','.xpr','.xas','.par','.psm','.pwd','.dxf','.dwg'
)
$handlers = @(
    @{ Id = $nativeClassId; Name = 'Explorer 3D Native Thumbnail Provider'; Library = 'Explorer3DPreview.Native.dll'; Extensions = $nativeExtensions },
    @{ Id = $meshClassId; Name = 'Explorer 3D Mesh Thumbnail Provider'; Library = 'Explorer3DPreview.comhost.dll'; Extensions = $meshExtensions },
    @{ Id = $embeddedClassId; Name = 'Explorer 3D Embedded Thumbnail Provider'; Library = 'Explorer3DPreview.comhost.dll'; Extensions = $embeddedExtensions }
)
$ourClassIds = @($handlers.Id) + $oldThumbnailClassIds
$allExtensions = @($nativeExtensions + $meshExtensions + $embeddedExtensions)
$packageFiles = @(
    'Explorer3DPreview.Native.dll', 'Explorer3DPreview.Worker.exe', 'Explorer3DPreview.NOTICES.txt', 'Explorer3DPreview.dll',
    'Explorer3DPreview.comhost.dll', 'Explorer3DPreview.deps.json', 'Explorer3DPreview.runtimeconfig.json',
    'Explorer3DPreview.ico'
)
$maintenanceFiles = @('uninstall.ps1', 'thumbnail-package.ps1')

function Get-ThumbnailPlan([string[]]$Extensions) {
    foreach ($extension in $Extensions) {
        foreach ($handler in $handlers) {
            if ($extension -in $handler.Extensions) {
                [PSCustomObject]@{ Extension = $extension; ClassId = $handler.Id; Library = $handler.Library }
            }
        }
    }
}

# A machine-wide ProgID can also be the default for an extension outside
# our catalogue. Read defaults and OpenWithProgids only during setup. If we
# cannot inspect the associations, use extension-specific bindings alone.
function Get-SharedThumbnailProgIds([hashtable]$ProgIds) {
    $known = @{}
    foreach ($id in $ProgIds.Values) { $known[$id] = $true }
    $shared = @{}
    $machine = $choices = $null
    try {
        $machine = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SOFTWARE\Classes')
        $choices = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts')
        foreach ($root in @($machine, [Microsoft.Win32.Registry]::ClassesRoot, $choices)) {
            if (!$root) { continue }
            foreach ($extension in $root.GetSubKeyNames()) {
                if (!$extension.StartsWith('.')) { continue }
                $isChoice = $root -eq $choices
                $sub = if ($isChoice) { "$extension\UserChoice" } else { $extension }
                $name = if ($isChoice) { 'ProgId' } else { '' }
                $key = $root.OpenSubKey($sub)
                try {
                    if ($key) {
                        $id = [string]$key.GetValue($name)
                        if ($known[$id] -and $ProgIds[$extension] -ne $id) { $shared[$id] = $true }
                    }
                } finally { if ($key) { $key.Dispose() } }
                $openWith = $root.OpenSubKey("$extension\OpenWithProgids")
                try {
                    if ($openWith) {
                        foreach ($id in $openWith.GetValueNames()) {
                            if ($known[$id] -and $ProgIds[$extension] -ne $id) { $shared[$id] = $true }
                        }
                    }
                } finally { if ($openWith) { $openWith.Dispose() } }
            }
        }
        return $shared
    } catch {
        Write-Warning 'Cannot verify shared ProgIDs. Using extension-specific thumbnail handlers only.'
        return $known
    } finally {
        if ($machine) { $machine.Dispose() }
        if ($choices) { $choices.Dispose() }
    }
}

# Decide which association paths may be changed before touching their values.
# A ProgID shared by different CAD formats cannot safely select one provider
# unless all its known extensions use it. Always keep extension-specific keys.
function Get-ThumbnailBindings([object[]]$Routes, [hashtable]$ProgIds, [scriptblock]$ReadDefault, [hashtable]$Shared = @{}) {
    $classesRoot = 'Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes'
    $planned = @{}
    foreach ($route in $Routes) {
        $extension = $route.Extension
        $progId = [string]$ProgIds[$extension]
        $targets = [ordered]@{
            extension = "$classesRoot\$extension\shellex\$thumbnailInterface"
            system = "$classesRoot\SystemFileAssociations\$extension\shellex\$thumbnailInterface"
        }
        if ($progId -match '^[a-z0-9][a-z0-9._+ -]*$') {
            $targets.progid = "$classesRoot\$progId\shellex\$thumbnailInterface"
        }
        if ($extension -in $embeddedExtensions) {
            $external = @($targets.Values | ForEach-Object { & $ReadDefault $_ } |
                Where-Object { $_ -and $_ -notin $ourClassIds })
            if ($external.Count) { continue }
        }
        $planned[$extension] = $route.ClassId
        foreach ($kind in 'extension', 'system') {
            [PSCustomObject]@{ Path = $targets[$kind]; ClassId = $route.ClassId; BackupName = "$($extension.TrimStart('.'))_$kind" }
        }
    }
    # Pick a deterministic owner for each safe shared key so changing the order
    # of the user's checklist cannot lose the previous provider on an upgrade.
    foreach ($group in @($ProgIds.Keys | Group-Object { $ProgIds[$_] })) {
        if ($group.Name -notmatch '^[a-z0-9][a-z0-9._+ -]*$') { continue }
        if ($Shared[$group.Name] -or $group.Name -in @('Folder','Directory','Drive','AllFilesystemObjects','Unknown','SystemFileAssociations')) { continue }
        $owner = @($group.Group | Sort-Object)[0]
        if (!$planned[$owner]) { continue }
        $conflicts = @($group.Group | Where-Object { $planned[$_] -ne $planned[$owner] })
        if ($conflicts.Count) { continue }
        [PSCustomObject]@{
            Path = "$classesRoot\$($group.Name)\shellex\$thumbnailInterface"
            ClassId = $planned[$owner]
            BackupName = "$($owner.TrimStart('.'))_progid"
        }
    }
}

function Set-ThumbnailBindings([object[]]$Bindings) {
    $desired = @{}
    foreach ($binding in $Bindings) { $desired[$binding.BackupName] = $binding.Path }

    # Restore deselected formats and obsolete ProgIDs, including an extension
    # whose application (and therefore default ProgID) has changed since install.
    if (Test-Path -LiteralPath $thumbnailBackupRoot) {
        foreach ($backup in Get-ChildItem -LiteralPath $thumbnailBackupRoot) {
            if ($desired[$backup.PSChildName] -ne $backup.GetValue('Path')) {
                Restore-BackupKey -BackupKey $backup -OwnedIds $ourClassIds
            }
        }
    }
    foreach ($binding in $Bindings) {
        Save-And-SetThumbnailAssociation -Path $binding.Path -ClassId $binding.ClassId -BackupName $binding.BackupName
    }
}

function Save-And-SetThumbnailAssociation {
    param([Parameter(Mandatory)][string]$Path, [Parameter(Mandatory)][string]$ClassId,
        [Parameter(Mandatory)][string]$BackupName)
    $current = if (Test-Path $Path) { (Get-Item $Path).GetValue('') } else { $null }
    $backupKey = Join-Path $thumbnailBackupRoot $BackupName
    # Retain the pre-upgrade association when moving from managed to Rust.
    # A provider selected externally since our last install is the new backup.
    if (!(Test-Path $backupKey) -or $current -notin $ourClassIds) {
        $hasPrior = $null -ne $current -and $current -notin $ourClassIds
        if (!(Test-Path $backupKey)) { New-Item -Path $backupKey -Force | Out-Null }
        New-ItemProperty -Path $backupKey -Name 'Path' -Value $Path -PropertyType String -Force | Out-Null
        New-ItemProperty -Path $backupKey -Name 'HadValue' -Value ([int]$hasPrior) -PropertyType DWord -Force | Out-Null
        if ($hasPrior) {
            New-ItemProperty -Path $backupKey -Name 'PreviousValue' -Value ([string]$current) -PropertyType String -Force | Out-Null
        }
    }
    if ($current -eq $ClassId) { return }
    if (-not (Test-Path $Path)) { New-Item -Path $Path -Force | Out-Null }
    Set-Item -Path $Path -Value $ClassId
}

function Assert-PackageDirectory([string]$Path) {
    if (Test-Path -LiteralPath $Path) {
        $item = Get-Item -LiteralPath $Path -Force
        if (!$item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Expected a plain package directory at $Path"
        }
    }
}

# Delete only files belonging to this package. Leave unknown files, links and
# loaded modules alone. No recursive deletion and no Shell process termination.
function Remove-OldThumbnailPackages([string]$Keep) {
    Assert-PackageDirectory $installDirectory
    Assert-PackageDirectory $packagesDirectory
    foreach ($parent in @($packagesDirectory, $installDirectory)) {
        $folders = @(Get-ChildItem -LiteralPath $parent -Directory -ErrorAction SilentlyContinue)
        foreach ($folder in $folders) {
            if ($folder.Name -notmatch '^\d+\.\d+\.\d+(?:-[0-9a-f]{32})?$' -or
                $folder.FullName -eq $Keep -or $folder.Parent.FullName -ne $parent -or
                ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint)) { continue }
            foreach ($name in ($packageFiles + 'Explorer3DPreview.pdb')) {
                # A loaded DLL must keep its matching helper through upgrades.
                if ($name -eq 'Explorer3DPreview.Worker.exe' -and
                    (Test-Path -LiteralPath (Join-Path $folder.FullName 'Explorer3DPreview.Native.dll'))) { continue }
                $file = Join-Path $folder.FullName $name
                if (Test-Path -LiteralPath $file -PathType Leaf) {
                    Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue
                }
            }
            try { [IO.Directory]::Delete($folder.FullName, $false) } catch [IO.IOException] { }
        }
    }
}

function Remove-ThumbnailDefault([string]$Path) {
    $key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($Path.Substring('Registry::HKEY_LOCAL_MACHINE\'.Length), $true)
    if ($null -ne $key) {
        try { $key.DeleteValue('', $false) } finally { $key.Dispose() }
    }
}

function Restore-BackupKey {
    param([Parameter(Mandatory)]$BackupKey, [Parameter(Mandatory)][string[]]$OwnedIds)
    $backup = Get-ItemProperty -LiteralPath $BackupKey.PSPath
    $path = [string]$backup.Path
    if (!$path.StartsWith('Registry::HKEY_LOCAL_MACHINE\SOFTWARE\Classes\', [StringComparison]::OrdinalIgnoreCase) -or
        $path -notmatch '\\shellex\\\{[0-9a-f-]{36}\}$') { throw 'Unexpected association backup path.' }
    $current = if (Test-Path -LiteralPath $path) { (Get-Item -LiteralPath $path).GetValue('') } else { $null }
    if ($current -in $OwnedIds) {
        if ([int]$backup.HadValue -eq 1 -and $backup.PreviousValue -notin $OwnedIds) {
            Set-Item -LiteralPath $path -Value ([string]$backup.PreviousValue)
        } else {
            Remove-ThumbnailDefault $path
        }
    }
    Remove-Item -LiteralPath $BackupKey.PSPath -Force
}

function Send-ThumbnailAssociationChange {
    if (!('Explorer3DShellNotify' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class Explorer3DShellNotify {
    [DllImport("shell32.dll")] public static extern void SHChangeNotify(uint eventId, uint flags, IntPtr item1, IntPtr item2);
}
'@
    }
    [Explorer3DShellNotify]::SHChangeNotify(0x08000000, 0x1000, [IntPtr]::Zero, [IntPtr]::Zero)
}
