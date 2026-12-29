<#
.SYNOPSIS
Query current Windows render endpoints without playing sound or changing formats.
.DESCRIPTION
This optional check runs separately from CI. wouldWarn describes the shared
binaural output policy regardless of which renderer the user is running.
The report omits names and persistent device IDs.
#>
param([string]$LlvmBin = '')
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$llvm = & "$root/tools/Resolve-LlvmBin.ps1" -Root $root -LlvmBin $LlvmBin -Tool 'clang++.exe'
$warnings = & "$root/tools/Get-NativeWarningFlags.ps1"
$src = Join-Path $root 'modules/audio-backends/src'
$out = Join-Path $root 'build/ci-test/spatial-endpoints'
New-Item -ItemType Directory -Force -Path $out | Out-Null
$probe = Join-Path $out 'Read-SpatialEndpoints.exe'
& "$llvm/clang++.exe" -std=c++20 -O2 @warnings -DUNICODE -D_UNICODE -DNOMINMAX -static "-I$src" `
    "$PSScriptRoot/Read-SpatialEndpoints.cpp" "$src/spatial_endpoint_windows.cpp" `
    "$src/spatial_endpoint_guard.cpp" -lole32 -luuid -lruntimeobject -o $probe
if ($LASTEXITCODE) { throw 'Spatial format probe build failed' }
$result = & $probe
if ($LASTEXITCODE) { throw "Spatial endpoint query failed ($LASTEXITCODE)" }
$result | ConvertFrom-Json | ConvertTo-Json -Depth 5
