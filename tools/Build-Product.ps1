# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param([Parameter(Mandatory=$true)][string]$Python,[switch]$MediaFoundation,[switch]$PcmCapture,[switch]$BrowserIdentity,[switch]$Wasapi,[switch]$WasapiUpmix,[switch]$SkipCroksorTests)
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/..").Path
if(-not(Test-Path -LiteralPath $Python -PathType Leaf)){throw 'An explicit Python runtime is required'}
function Build-Step([string]$Script,[string[]]$Options=@()) {
 & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root $Script) @Options
 if($LASTEXITCODE){throw "Build failed: $Script"}
}
Build-Step 'modules/native-capture/Build-NativeHook.ps1' @('-Managed','-TestFixtures')
Build-Step 'modules/native-capture/Build-NativeCapture.ps1'
Build-Step 'modules/native-capture/Build-NativeSend.ps1'
Build-Step 'modules/native-capture/Build-CaptureScheduler.ps1'
Build-Step 'modules/native-receiver/Build.ps1' @('-TargetDirectory','build/nsp-product/receiver','-Test')
Build-Step 'modules/telemetry/Build-Meter.ps1'
Build-Step 'modules/audio-backends/Build.ps1'
if($MediaFoundation){Build-Step 'modules/media-foundation/Build.ps1' @('-Python',$Python,'-Tests')}
if($PcmCapture -or $BrowserIdentity -or $WasapiUpmix){Build-Step 'modules/pcm-capture/Build.ps1' @('-Python',$Python,'-Test')}
if($BrowserIdentity){Build-Step 'modules/browser-identity/Build-Backend.ps1' @('-Python',$Python)}
if($Wasapi -or $WasapiUpmix){Build-Step 'modules/audio-backends/Build-Wasapi.ps1'}
if($WasapiUpmix){
 Build-Step 'modules/freesurround/Build.ps1' @('-TargetDirectory','build/freesurround-mature480','-Window','480','-HalfHop')
 Build-Step 'modules/semantic-separator/Build-JointLive.ps1' @('-Cpu')
}
$croksorOptions=@('-TargetDirectory','build/nsp-product/runtime','-Features','aoip-output')
if(-not $SkipCroksorTests){$croksorOptions+='-Test'}
Build-Step 'modules/croksor/Build.ps1' $croksorOptions
# The inspection CLI is a standalone Rust binary, but it ships with the
# product output so install-layout validation can use the same canonical SOFA
# classification code as the renderer. Keep the executable and its runtime
# libunwind.dll together at the canonical product root.
$savedCargoHome=$env:CARGO_HOME; $savedRustupHome=$env:RUSTUP_HOME; $savedTargetDir=$env:CARGO_TARGET_DIR; $savedPath=$env:PATH
try {
 $env:CARGO_HOME=Join-Path $root 'work/rust/cargo'
 $env:RUSTUP_HOME=Join-Path $root 'work/rust/rustup'
 $inspectTarget=Join-Path $root 'build/binaural-inspect'
 $cargo=Join-Path $env:CARGO_HOME 'bin/cargo.exe'
 if(-not(Test-Path -LiteralPath $cargo -PathType Leaf)){throw "Pinned Cargo executable is missing: $cargo"}
 $llvm=& "$root/tools/Resolve-LlvmBin.ps1" -Root $root -Tool 'clang.exe','libunwind.dll'
 $llvmBin=($llvm | Select-Object -First 1)
 $env:PATH="$llvmBin;$savedPath"
 & $cargo '+1.97.1-x86_64-pc-windows-gnullvm' build --target x86_64-pc-windows-gnullvm --target-dir $inspectTarget --release --locked --offline --manifest-path (Join-Path $root 'modules/binaural-renderer/Cargo.toml') --bin merula-binaural-inspect
 if($LASTEXITCODE){throw 'Binaural inspection CLI build failed'}
 $inspectCli=Join-Path $inspectTarget 'x86_64-pc-windows-gnullvm/release/merula-binaural-inspect.exe'
 if(-not(Test-Path -LiteralPath $inspectCli -PathType Leaf)){throw "Binaural inspection CLI artifact is missing: $inspectCli"}
 $productRoot=Join-Path $root 'build/nsp-product'
 New-Item -ItemType Directory -Force $productRoot | Out-Null
 Copy-Item -LiteralPath $inspectCli -Destination (Join-Path $productRoot 'merula-binaural-inspect.exe') -Force
 Copy-Item -LiteralPath (Join-Path $llvmBin 'libunwind.dll') -Destination (Join-Path $productRoot 'libunwind.dll') -Force
} finally {
 $env:CARGO_HOME=$savedCargoHome; $env:RUSTUP_HOME=$savedRustupHome; $env:CARGO_TARGET_DIR=$savedTargetDir; $env:PATH=$savedPath
}
$frontend=Join-Path $root 'build/nsp-product/web'
New-Item -ItemType Directory -Force $frontend | Out-Null
Copy-Item -Path "$root/modules/visualization-frontend/*" -Destination $frontend -Recurse -Force
$readobj=Join-Path (& "$root/tools/Resolve-LlvmBin.ps1" -Root $root -Tool 'llvm-readobj.exe') 'llvm-readobj.exe'
function Assert-DllExports([string]$RelativePath,[string[]]$Names) {
 $dll=Join-Path $root $RelativePath
 $exports=& $readobj --coff-exports $dll
 if($LASTEXITCODE){throw "Cannot verify DLL exports: $dll"}
 foreach($name in $Names){
  if(-not ($exports -match ('^\s*Name:\s*'+[regex]::Escape($name)+'\s*$'))){throw "Missing DLL export ${name}: $dll"}
 }
}
Assert-DllExports 'build/nsp-product/receiver/release/nsp_native_receiver.dll' @('nsp_receiver_start_priority_leased','nsp_receiver_route_snapshot','nsp_receiver_route_status')
& $Python (Join-Path $root 'modules/croksor/Check-AbiExports.py') --dll (Join-Path $root 'build/nsp-product/runtime/release/nsp_croksor.dll') --readobj $readobj --features aoip-output
if($LASTEXITCODE){throw 'Croksor DLL ABI export table verification failed'}
if($PcmCapture -or $BrowserIdentity -or $WasapiUpmix){
 Assert-DllExports 'build/pcm-capture-v1/NSP.PcmCapture.dll' @('nsp_pcm_capture_open_multi','nsp_pcm_capture_source_mask','nsp_pcm_capture_activate_source')
 Assert-DllExports 'build/pcm-capture-v1/NSP.PcmIngress.dll' @(
  'nsp_pcm_ingress_open','nsp_pcm_ingress_open_leased',
  'nsp_pcm_ingress_open_binaural','nsp_pcm_ingress_open_binaural_leased',
  'nsp_pcm_ingress_open_v2','nsp_pcm_ingress_set_stereo_gain',
  'nsp_pcm_ingress_stats','nsp_pcm_ingress_close'
 )
}
$profiles=Join-Path $root 'build/nsp-product/profiles'
New-Item -ItemType Directory -Force $profiles | Out-Null
Copy-Item -Path "$root/modules/native-capture/profiles/*" -Destination $profiles -Recurse -Force
& $Python (Join-Path $root 'modules/lsac-adapter/build_stereo_filter.py')
if($LASTEXITCODE){throw 'Stereo downmix filter generation failed'}
Build-Step 'modules/zig-scheduler/Build.ps1' @('-TargetDirectory','build/nsp-product','-SkipTests')
Copy-Item -LiteralPath (Join-Path $root 'modules/zig-scheduler/Download-SofaCatalog.ps1') -Destination (Join-Path $root 'build/nsp-product/Download-SofaCatalog.ps1') -Force
Copy-Item -LiteralPath (Join-Path $root 'tools/Merula-PathGuard.ps1') -Destination (Join-Path $root 'build/nsp-product/Merula-PathGuard.ps1') -Force
$ini=Join-Path $root 'build/fsa-integration/merula.ini'
if(-not(Test-Path -LiteralPath $ini)){
 New-Item -ItemType Directory -Force (Split-Path $ini)|Out-Null
 Copy-Item -LiteralPath "$root/modules/fsa-integration/native/merula.example.ini" -Destination $ini
}
$fsaOptions=@('-FsaOnly','-TelemetryPython',$Python);if($MediaFoundation){$fsaOptions+='-MediaFoundation'}
Build-Step 'modules/fsa-integration/Build-Integration.ps1' $fsaOptions
Build-Step 'modules/fsa-integration/Configure-Scheduler.ps1' @('-Configuration',$ini,'-TelemetryPython',$Python,'-ControlExecutable',"$root/build/nsp-product/merula-scheduler.exe")
Write-Output 'Product build complete; no audio session started and no installed user configuration deployed.'
