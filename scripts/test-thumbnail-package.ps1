# Run in Windows PowerShell 5.1 and pwsh. No live association changes.
[CmdletBinding()]
param([string]$Package)

$ErrorActionPreference = 'Stop'
if (!$Package) { $Package = $PSScriptRoot }
. (Join-Path $Package 'thumbnail-package.ps1')
$plans = @(& (Join-Path $Package 'install.ps1') -Plan)
if ($plans.Count -ne 20 -or $ourClassIds.Count -ne 5) { throw 'Incomplete format catalogue.' }
foreach ($plan in $plans) {
    $useNative = $plan.Extension -in @('.stl','.3mf','.obj','.ply','.stp','.step','.gcode','.gco')
    if ($useNative -ne ($plan.ClassId -eq $nativeClassId) -or
        $useNative -ne ($plan.Library -eq 'Explorer3DPreview.Native.dll')) { throw "Bad route for $($plan.Extension)" }
}

# The functions below shadow registry commands for the duration of this scope.
# Keys, default values and backup records all live in process memory.
& {
    $keys = @{}
    $thumbnailBackupRoot = Join-Path $PSScriptRoot 'test-backups'
    $keys[$thumbnailBackupRoot] = @{}
    function Test-Path([string]$Path, [string]$LiteralPath) { $keys.ContainsKey($Path + $LiteralPath) }
    function New-Item([string]$Path, [switch]$Force) {
        $key = [pscustomobject]@{ PSChildName = [IO.Path]::GetFileName($Path); PSPath = $Path; DefaultValue = $null }
        Add-Member -InputObject $key -MemberType ScriptMethod -Name GetValue -Value {
            param($Name)
            if (!$Name) { return $this.DefaultValue }
            $this.$Name
        }
        $keys[$Path] = $key
    }
    function Get-Item([string]$Path, [string]$LiteralPath) { $keys[$Path + $LiteralPath] }
    function Get-ItemProperty([string]$LiteralPath) { $keys[$LiteralPath] }
    function Get-ChildItem([string]$LiteralPath) {
        @($keys.Keys | Where-Object { $_.StartsWith("$LiteralPath\") } | ForEach-Object { $keys[$_] })
    }
    function Set-Item([string]$Path, [string]$LiteralPath, [string]$Value) { $keys[$Path + $LiteralPath].DefaultValue = $Value }
    function New-ItemProperty([string]$Path, [string]$Name, $Value, $PropertyType, [switch]$Force) {
        Add-Member -InputObject $keys[$Path] -NotePropertyName $Name -NotePropertyValue $Value -Force
    }
    function Remove-ThumbnailDefault([string]$Path) { $keys[$Path].DefaultValue = $null }
    function Remove-Item([string]$LiteralPath, [switch]$Force) { $keys.Remove($LiteralPath) }

    $read = { param($Path) $keys[$Path].DefaultValue }
    $ids = @{ '.stl' = 'CAD.Part'; '.obj' = 'Cad.Part'; '.amf' = 'Printer'; '.stp' = 'Printer' }
    $pair = @(Get-ThumbnailPlan @('.obj','.stl'))
    $subset = @(Get-ThumbnailBindings @($pair[0]) $ids $read)
    if ($subset.Count -ne 2) { throw 'An unselected file type would change.' }
    $all = @(Get-ThumbnailBindings $plans $ids $read)
    if ($all.Count -ne 41 -or @($all | Where-Object { $_.Path.Contains('\Printer\') }).Count) {
        throw 'A shared ProgID must not steal formats from another handler.'
    }
    # Generate all catalogue subsets, vary case and registration order.
    foreach ($mask in 0..7) {
        $map = @{'.stl'='Cad.Part'; '.obj'='CAD.Part'}
        if ($mask -band 4) { $map['.other'] = 'cad.part' }
        $chosen = @($pair | Where-Object { if ($_.Extension -eq '.stl') { $mask -band 1 } else { $mask -band 2 } })
        foreach ($external in @($false, $true)) {
            $shared = @{'caD.Part'=$external}
            $actual = @(Get-ThumbnailBindings $chosen $map $read $shared)
            $allow = ($mask -eq 3 -and !$external)
            if ($actual.Count -ne (2 * $chosen.Count + [int]$allow)) { throw "Unexpected ProgID assignment, mask=$mask external=$external" }
        }
    }
    foreach ($globalId in 'Folder','Directory','Drive','AllFilesystemObjects','Unknown','SystemFileAssociations') {
        $b = @(Get-ThumbnailBindings $pair @{'.stl'=$globalId} $read)
        if ($b.Count -ne 4) { throw "Global handler installed for $globalId" }
    }
    $bindings = @(Get-ThumbnailBindings $pair $ids $read)
    if ($bindings.Count -ne 5) { throw 'A safe shared ProgID should have one backup.' }
    $target = $bindings[-1].Path
    New-Item $target
    $keys[$target].DefaultValue = 'prior'
    $managed = @($bindings | ForEach-Object { [pscustomobject]@{
        Path = $_.Path; BackupName = $_.BackupName; ClassId = $meshClassId
    } })
    Set-ThumbnailBindings $managed
    if ($keys[$target].DefaultValue -ne $meshClassId) { throw 'Legacy setup failed.' }
    Set-ThumbnailBindings $bindings
    Set-ThumbnailBindings $bindings
    if ($keys[$target].DefaultValue -ne $nativeClassId) { throw 'Upgrade to native failed.' }
    Set-ThumbnailBindings $subset
    if ($keys[$target].DefaultValue -ne 'prior' -or $keys[$bindings[2].Path].DefaultValue) {
        throw 'Deselect did not restore the previous provider.'
    }
    $keys[$subset[0].Path].DefaultValue = 'replacement'
    Set-ThumbnailBindings $bindings
    $ids['.obj'] = 'Changed.App'
    $next = @(Get-ThumbnailBindings $pair $ids $read)
    Set-ThumbnailBindings $next
    $keys[$subset[1].Path].DefaultValue = 'another'
    Set-ThumbnailBindings @()
    if ($keys[$target].DefaultValue -ne 'prior' -or $keys[$subset[0].Path].DefaultValue -ne 'replacement' -or
        $keys[$subset[1].Path].DefaultValue -ne 'another' -or @(Get-ChildItem -LiteralPath $thumbnailBackupRoot).Count) { throw 'Uninstall changed unrelated values.' }

    # Upgrade both aliases from the 1.4 managed class and restore the
    # per-extension backup when the user deselects them again.
    $codes = @(Get-ThumbnailPlan @('.gcode','.gco'))
    $routes = @(Get-ThumbnailBindings $codes @{} $read)
    if ($routes.Count -ne 4 -or $nativeExtensions.Count -ne 8 -or $meshExtensions.Count -ne 2) {
        throw 'Missing G-code bindings.'
    }
    $legacy = foreach ($route in $routes) {
        New-Item $route.Path
        $keys[$route.Path].DefaultValue = 'prior-slicer'
        [pscustomobject]@{ Path = $route.Path; BackupName = $route.BackupName; ClassId = $meshClassId }
    }
    Set-ThumbnailBindings @($legacy)
    Set-ThumbnailBindings $routes
    foreach ($route in $routes) {
        if ($keys[$route.Path].DefaultValue -ne $nativeClassId) { throw 'G-code upgrade failed.' }
    }
    Set-ThumbnailBindings @()
    foreach ($route in $routes) {
        if ($keys[$route.Path].DefaultValue -ne 'prior-slicer') { throw 'G-code restore failed.' }
    }

    $cad = @(Get-ThumbnailPlan @('.sldprt'))
    $external = @(Get-ThumbnailBindings $cad @{ '.sldprt' = 'Original.CAD' } { 'third party' })
    if ($external.Count) { throw 'An existing embedded provider must be preserved.' }
}
Write-Output "Verified $($plans.Count) routes, shared ProgIDs, upgrade, deselection and restore."
