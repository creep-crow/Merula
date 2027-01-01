# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param([string]$TargetDirectory='build/browser-identity-v1',[string]$LlvmBin='',[string]$Python='',[string]$Table='modules/native-capture/profiles/capture-profiles.json')
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/../..").Path
$out=if([IO.Path]::IsPathRooted($TargetDirectory)){$TargetDirectory}else{Join-Path $root $TargetDirectory}
$llvm=& "$root/tools/Resolve-LlvmBin.ps1" -Root $root -LlvmBin $LlvmBin -Tool 'clang++.exe'
$warningFlags=& "$root/tools/Get-NativeWarningFlags.ps1"
# binding_core.h shares the generated PCM profile table with the capture module.
& "$root/tools/Invoke-PcmProfileCodegen.ps1" -Root $root -Python $Python -Table $Table -OutFile "$root/modules/pcm-capture/profile.generated.h"
New-Item -ItemType Directory -Force $out|Out-Null
& "$llvm/clang++.exe" -std=c++20 -O2 @warningFlags -DUNICODE -D_UNICODE -D_WIN32_WINNT=0x0A00 -municode "$PSScriptRoot/backend.cpp" -lole32 -luuid -lbcrypt -lavrt -ladvapi32 -lws2_32 -static-libstdc++ -static-libgcc -o "$out/Merula.BrowserIdentity.exe"
if($LASTEXITCODE){throw 'Browser identity backend build failed'}
Copy-Item -LiteralPath "$llvm/libunwind.dll" -Destination $out -Force
