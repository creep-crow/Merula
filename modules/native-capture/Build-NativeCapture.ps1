# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param([switch]$TestFixtures)
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/../..").Path
$clang=Join-Path (& "$root/tools/Resolve-LlvmBin.ps1" -Root $root -Tool 'clang.exe') 'clang.exe'
$warningFlags=& "$root/tools/Get-NativeWarningFlags.ps1"
$out=Join-Path $root 'build/native-capture'
New-Item -ItemType Directory -Force -Path $out|Out-Null
& $clang -O2 -fms-extensions -shared @warningFlags "$PSScriptRoot/Native-Capture.c" -o "$out/nsp_native_capture.dll"
if($LASTEXITCODE){throw 'Native capture build failed'}
if($TestFixtures){
 & "$PSScriptRoot/Build-CaptureFixtures.ps1" -Root $root -Clang $clang -WarningFlags $warningFlags -Variants @('capture-fixture','capture-fixture-delay') -FailureMessage 'Capture test fixture build failed'
}
