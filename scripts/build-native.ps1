#requires -Version 7.0
[CmdletBinding()]
param(
    [switch]$Reference,
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$output = Join-Path $root 'artifacts/rust-preview'
$cache = Join-Path $output 'solidcraft-src'
$lock = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'solidcraft.lock.json') -Raw | ConvertFrom-Json -AsHashtable
$archive = Join-Path $output "solidcraft-$($lock.revision).tar.gz"
$source = "https://codeload.github.com/tangency-labs/solidcraft/tar.gz/$($lock.revision)"

# Hash every file, including unexpected ones such as an injected build.rs.
# The digest covers each ordinal-sorted UTF-8 path, NUL, then its raw SHA-256.
function Get-SolidCraftTreeHash([string]$Directory) {
    $entries = @(Get-Item -LiteralPath $Directory -Force) + @(Get-ChildItem -LiteralPath $Directory -Force -Recurse)
    [string[]]$paths = @(foreach ($entry in $entries) {
        $relative = [IO.Path]::GetRelativePath($Directory, $entry.FullName).Replace('\', '/')
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            # The full upstream crate also has three documentation symlinks.
            # Never follow them. New Windows caches omit them entirely.
            if (!$entry.PSIsContainer -and $entry.LinkType -eq 'SymbolicLink' -and
                $relative -cmatch '^solidcore/crates/solidcore/(ATTRIBUTION\.md|LICENSE|NOTICE)$' -and
                $entry.Target -ceq "..\..\$($entry.Name)") {
                continue
            }
            throw "Unexpected link in SolidCraft cache: $($entry.FullName)"
        }
        if (!$entry.PSIsContainer) { $relative }
    })
    [Array]::Sort($paths, [StringComparer]::Ordinal)
    $hash = [Security.Cryptography.IncrementalHash]::CreateHash([Security.Cryptography.HashAlgorithmName]::SHA256)
    $fileHash = [Security.Cryptography.SHA256]::Create()
    try {
        foreach ($name in $paths) {
            $hash.AppendData([Text.Encoding]::UTF8.GetBytes("$name`0"))
            $bytes = [IO.File]::ReadAllBytes([IO.Path]::Combine($Directory, $name))
            $hash.AppendData($fileHash.ComputeHash($bytes))
        }
        [BitConverter]::ToString($hash.GetHashAndReset()).Replace('-', '')
    }
    finally {
        $fileHash.Dispose()
        $hash.Dispose()
    }
}

function Confirm-SolidCraftArchive {
    if (!(Test-Path -LiteralPath $archive -PathType Leaf)) {
        if ($Offline) {
            throw "SolidCraft sources are incomplete or modified. Offline archive missing at $archive"
        }
        $partial = "$archive.partial"
        Write-Host "Downloading SolidCraft revision $($lock.revision)"
        Invoke-WebRequest -Uri $source -OutFile $partial -TimeoutSec 600 -MaximumRetryCount 2
        if ((Get-FileHash -LiteralPath $partial -Algorithm SHA256).Hash -ne $lock.archiveSHA256) {
            throw 'Unexpected SolidCraft download hash.'
        }
        Move-Item -LiteralPath $partial -Destination $archive
    }
    elseif ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $lock.archiveSHA256) {
        throw "Unexpected SolidCraft archive hash at $archive"
    }
}

[void][IO.Directory]::CreateDirectory($cache)
if ((Get-SolidCraftTreeHash $cache) -ne $lock.treeSHA256) {
    Confirm-SolidCraftArchive
    # Extract only the required crates and licenses. Preserve any cached files.
    $members = @($lock.paths | ForEach-Object { "solidcraft-$($lock.revision)/$_" })
    & tar.exe -xkzf $archive -C $cache --strip-components 1 @members
    if ($LASTEXITCODE -ne 0) { throw 'SolidCraft extraction failed.' }
    if ((Get-SolidCraftTreeHash $cache) -ne $lock.treeSHA256) {
        throw "Unexpected SolidCraft source files. Move $cache aside and rebuild to restore the pinned sources."
    }
}

# A DLL-only link lets LLVM eliminate the modelling operations not used by
# thumbnails. Keep it separate from the rlib used by tests and the reference.
$target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) }
          else { Join-Path $root 'native/target/dist' }
$build = @('rustc', '--manifest-path', (Join-Path $root 'native/Cargo.toml'),
    '--release', '--lib', '--crate-type', 'cdylib', '--locked', '--target-dir', $target,
    '--config', 'profile.release.lto="fat"', '--config', 'profile.release.codegen-units=16')
if ($Reference) { $build += @('--features', 'reference') }
if ($Offline) { $build += '--offline' }
$build += @('--', '-C', 'target-feature=+crt-static')
& cargo @build
if ($LASTEXITCODE -ne 0) { throw 'Native build failed.' }

$filename = if ($Reference) { 'explorer_stl_reference.dll' } else { 'explorer_stl.dll' }
$destination = Join-Path $output $filename
Copy-Item -LiteralPath (Join-Path $target 'release/explorer_stl.dll') -Destination $destination -Force
# Use the same pinned dependencies and rendering feature for the isolated process.
$worker = @('rustc', '--manifest-path', (Join-Path $root 'native/Cargo.toml'),
    '--release', '--bin', 'preview-worker', '--locked', '--target-dir', $target)
if ($Offline) { $worker += '--offline' }
if ($Reference) { $worker += @('--features', 'reference') }
$worker += @('--', '-C', 'target-feature=+crt-static')
& cargo @worker
if ($LASTEXITCODE -ne 0) { throw 'Worker build failed.' }
$workerName = if ($Reference) { 'Explorer3DPreview.ReferenceWorker.exe' } else { 'Explorer3DPreview.Worker.exe' }
Copy-Item -LiteralPath (Join-Path $target 'release/preview-worker.exe') -Destination (Join-Path $output $workerName) -Force
foreach ($name in 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'solidcore/LICENSE', 'solidcore/NOTICE') {
    $notice = Join-Path $output "licenses/solidcraft/$name"
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($notice))
    Copy-Item -LiteralPath (Join-Path $cache $name) -Destination $notice -Force
}
# SolidCore's NOTICE also points at an attribution document outside the
# crates. Keep it with the notices, separate from the verified source tree.
$licenseDir = Join-Path $output 'licenses/solidcraft/solidcore'
if (!(Test-Path -LiteralPath "$licenseDir/ATTRIBUTION.md")) {
    Confirm-SolidCraftArchive
    & tar.exe -xkzf $archive -C $licenseDir --strip-components 2 "solidcraft-$($lock.revision)/solidcore/ATTRIBUTION.md"
    if ($LASTEXITCODE -ne 0) { throw 'SolidCore attribution extraction failed.' }
}
if ((Get-FileHash -LiteralPath "$licenseDir/ATTRIBUTION.md" -Algorithm SHA256).Hash -ne $lock.attributionSHA256) {
    throw 'Unexpected SolidCore attribution file.'
}
& (Join-Path $PSScriptRoot 'write-native-notices.ps1') -Reference:$Reference
Write-Host "Native library ready at $destination"
