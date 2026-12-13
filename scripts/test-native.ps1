#requires -Version 7.0
# Build the deliverable and verify it without installing or registering it.
[CmdletBinding()]
param(
    [switch]$Offline,
    [ValidateRange(1, 1000000)][int]$Renders = 1000,
    [string[]]$Models = @()
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'thumbnail-package.ps1')
$native = Join-Path $root 'native'
$cache = Join-Path $root 'artifacts/rust-preview'
$package = Join-Path $cache "setup-$packageVersion/verify"
$manifest = Join-Path $native 'Cargo.toml'
$runner = Join-Path $native 'compare/bin/x64/Release/net6.0-windows/Compare.dll'

& (Join-Path $PSScriptRoot 'build-installer.ps1') -Offline:$Offline
foreach ($project in 'Explorer3DPreview.Tests', 'Explorer3DPreview.Benchmarks') {
    $assembly = Join-Path $root "$project/bin/x64/Release/net6.0-windows/$project.dll"
    $flags = @()
    if ($project -eq 'Explorer3DPreview.Benchmarks') { $flags += '--self-test' }
    & dotnet $assembly @flags
    if ($LASTEXITCODE -ne 0) { throw "$project failed." }
}

& cargo fmt --manifest-path $manifest --check
if ($LASTEXITCODE -ne 0) { throw 'Check Rust formatting.' }
& rustfmt --edition 2024 --check (Join-Path $native 'tess/build.rs') (Join-Path $native 'tess/src/scoped.rs') (Join-Path $native 'tess/src/lib.rs')
if ($LASTEXITCODE -ne 0) { throw 'Check scheduler formatting.' }
foreach ($mode in 'default', 'reference') {
    $flags = @('--manifest-path', $manifest, '--locked', '--config', 'profile.dev.debug=0')
    if ($Offline) { $flags += '--offline' }
    if ($mode -eq 'reference') { $flags += @('--features', 'reference') }
    & cargo test @flags
    if ($LASTEXITCODE -ne 0) { throw "Rust tests failed ($mode)." }
    & cargo clippy @flags --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { throw "Clippy failed ($mode)." }
}

if (!$Models.Count) {
    $Models = @(
        (Join-Path $native 'tests/fixtures/flange-pair.stp')
        (Join-Path $native 'tests/fixtures/arc.gcode')
        (Join-Path $cache 'solidcraft-src/solidcore/crates/solidcore-step/tests/fixtures/closed-spline-cylinder.step')
    )
}
$server = Join-Path $package 'Explorer3DPreview.Native.dll'
$results = Join-Path $cache 'checks'
[void][IO.Directory]::CreateDirectory($results)
& dotnet $runner --stress $server $Renders @Models | Tee-Object -FilePath (Join-Path $results 'stress.csv')
if ($LASTEXITCODE -ne 0) { throw 'COM resource check failed.' }
Write-Host "Verified Windows x64 package $packageVersion without installing. See $results."
