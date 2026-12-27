# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/../..").Path
$clang=Join-Path (& "$root/tools/Resolve-LlvmBin.ps1" -Root $root -Tool 'clang.exe') 'clang.exe'
$warningFlags=& "$root/tools/Get-NativeWarningFlags.ps1"
$out=Join-Path $root 'build/native-send'
New-Item -ItemType Directory -Force -Path $out|Out-Null
& $clang -O2 -shared @warningFlags "$PSScriptRoot/Native-Send.c" -o "$out/nsp_native_send.dll" -ladvapi32
if($LASTEXITCODE){throw 'Native send build failed'}
