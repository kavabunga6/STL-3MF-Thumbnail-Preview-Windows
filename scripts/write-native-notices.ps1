#requires -Version 7.0
[CmdletBinding()]
param([switch]$Reference)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$output = Join-Path $root 'artifacts/rust-preview'
$manifest = Join-Path $root 'native/Cargo.toml'
$flags = @('metadata', '--format-version', '1', '--manifest-path', $manifest, '--locked',
    '--offline', '--filter-platform', 'x86_64-pc-windows-msvc')
if ($Reference) { $flags += @('--features', 'reference') }
$json = & cargo @flags
if ($LASTEXITCODE -ne 0) { throw 'Cannot read the resolved Cargo dependency list.' }
$metadata = $json | ConvertFrom-Json -AsHashtable -Depth 100

# Preserve exact attribution text and group byte-identical licenses.
$licenses = [ordered]@{}
function Add-NoticeFile([string]$Label, [string]$File) {
    $digest = (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash
    if (!$licenses.Contains($digest)) {
        $licenses[$digest] = @{ Text = [IO.File]::ReadAllText($File); Labels = [Collections.Generic.List[string]]::new() }
    }
    $licenses[$digest].Labels.Add($Label)
}

Add-NoticeFile 'Explorer3DPreview' (Join-Path $root 'LICENSE')
$revision = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'solidcraft.lock.json') -Raw | ConvertFrom-Json).revision
foreach ($file in 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'solidcore/LICENSE', 'solidcore/NOTICE', 'solidcore/ATTRIBUTION.md') {
    Add-NoticeFile "SolidCraft $revision / $file" (Join-Path $output "licenses/solidcraft/$file")
}
foreach ($package in ($metadata.packages | Sort-Object name, version)) {
    if (!$package.source) { continue } # Workspace code and the pinned SolidCraft tree above.
    $path = Split-Path -Parent $package.manifest_path
    $files = @(Get-ChildItem -LiteralPath $path -File | Where-Object Name -Match '^(license|copying|unlicense|notice|copyright)' | Sort-Object Name)
    if (!$files) { throw "No license found for $($package.name) $($package.version)" }
    foreach ($file in $files) {
        Add-NoticeFile "$($package.name) $($package.version) / $($file.Name)" $file.FullName
    }
}
$text = [Text.StringBuilder]::new()
[void]$text.AppendLine('Explorer 3D Preview for Windows | Third-party software notices')
[void]$text.AppendLine('The SolidCore tessellator uses the Explorer3DPreview scoped scheduler in place of its desktop task pool.')
foreach ($item in $licenses.Values) {
    [void]$text.AppendLine().AppendLine(('=' * 72))
    foreach ($label in $item.Labels) { [void]$text.AppendLine($label) }
    [void]$text.AppendLine().AppendLine($item.Text)
}
$filename = if ($Reference) { 'Explorer3DPreview.Reference.NOTICES.txt' } else { 'Explorer3DPreview.NOTICES.txt' }
[IO.File]::WriteAllText((Join-Path $output $filename), $text.ToString(), [Text.UTF8Encoding]::new($false))
