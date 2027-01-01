# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param(
 [Parameter(Mandatory=$true)][string]$Python,
 [ValidateSet('All','Core','Wasapi','SincResampler','NativeCapture','Asio','SpatialRenderer','FreeSurround','LsacAdapter','Binaural','MediaFoundationDecoder','PackageRelease')]
 [string[]]$Suite = @('All'),
 [switch]$ReuseBuiltScheduler,
 [switch]$SkipCrossPlatform
)
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/../..").Path
Set-Location -LiteralPath $root
New-Item -ItemType Directory -Force build/ci-logs | Out-Null
New-Item -ItemType Directory -Force build/zig-scheduler | Out-Null
New-Item -ItemType Directory -Force build/ci-test | Out-Null

function Test-ShouldRun([string]$Name) {
 return ($Suite -contains 'All') -or ($Suite -contains $Name)
}

function Test-IsElevated {
 $identity=[Security.Principal.WindowsIdentity]::GetCurrent()
 $principal=[Security.Principal.WindowsPrincipal]::new($identity)
 return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Invoke-WithElevatedInstallStage([scriptblock]$Action, [string[]]$RelativePaths) {
 $stageParent="$($env:SystemDrive)\MerulaCiStage"
 try {
  New-Item -ItemType Directory -Path $stageParent -Force | Out-Null
  & icacls.exe $stageParent /setowner '*S-1-5-32-544' /Q
  if($LASTEXITCODE){throw 'Failed to set owner on elevated CI stage parent'}
  & icacls.exe $stageParent /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-32-545:(OI)(CI)RX' /Q
  if($LASTEXITCODE){throw 'Failed to lock ACL on elevated CI stage parent'}
  if ($PSBoundParameters.ContainsKey('RelativePaths')) {
   & "$root/tools/ci/Invoke-InstallLayoutStage.ps1" -RepoRoot $root -StageParent $stageParent -RelativePaths $RelativePaths -Action $Action
  } else {
   & "$root/tools/ci/Invoke-InstallLayoutStage.ps1" -RepoRoot $root -StageParent $stageParent -Action $Action
  }
 } finally {
  if((Test-Path -LiteralPath $stageParent) -and @(Get-ChildItem -LiteralPath $stageParent -Force).Count -eq 0){
   Remove-Item -LiteralPath $stageParent -Force -ErrorAction SilentlyContinue
  }
 }
}

Start-Transcript build/ci-logs/contracts.txt
try {
 $needsCargo = (Test-ShouldRun 'Core') -or (Test-ShouldRun 'LsacAdapter') -or (Test-ShouldRun 'Binaural') -or (Test-ShouldRun 'MediaFoundationDecoder')
 $needsLlvm = $needsCargo -or (Test-ShouldRun 'Wasapi') -or (Test-ShouldRun 'SincResampler') -or (Test-ShouldRun 'NativeCapture') -or (Test-ShouldRun 'Asio') -or (Test-ShouldRun 'SpatialRenderer') -or (Test-ShouldRun 'FreeSurround')

 if (Test-ShouldRun 'Core') {
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/Test-ResolveLlvmBin.ps1
  if($LASTEXITCODE){throw 'LLVM toolchain resolver regression tests failed'}
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/Test-MinHookSource.ps1
  if($LASTEXITCODE){throw 'MinHook source and build helper regression tests failed'}
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/Test-DownloadSofaCatalog.ps1
  if($LASTEXITCODE){throw 'SOFA catalog downloader regression tests failed'}
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/Test-InvokePcmProfileCodegen.ps1 -Python $Python
  if($LASTEXITCODE){throw 'PCM profile codegen helper regression tests failed'}
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File modules/semantic-separator/Test-StageOpenVinoRuntime.ps1
  if($LASTEXITCODE){throw 'OpenVINO runtime staging helper regression tests failed'}
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File modules/native-capture/Test-BuildCaptureFixtures.ps1
  if($LASTEXITCODE){throw 'Capture fixture build helper regression tests failed'}
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/ci/Test-PrepareWindows.ps1
  if($LASTEXITCODE){throw 'Windows toolchain preparation cleanup regression tests failed'}
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/ci/Test-InstallLayoutStage.ps1 -Python $Python
  if($LASTEXITCODE){throw 'Disposable install-layout staging regression tests failed'}
 }

 $cargoBin = $null
 if ($needsCargo) {
  $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { 'work/rust/cargo' }
  $cargoBin = if ([IO.Path]::IsPathRooted($cargoHome)) { Join-Path $cargoHome 'bin/cargo.exe' } else { Join-Path $root (Join-Path $cargoHome 'bin/cargo.exe') }
  if (-not (Test-Path -LiteralPath $cargoBin)) { throw "Cargo binary not found: $cargoBin" }
 }

 $llvmPath = $null
 $clangExe = $null
 $clangxxExe = $null
 $warningFlags = @()
 if ($needsLlvm) {
  $llvmPath = & "$root/tools/Resolve-LlvmBin.ps1" -Root $root -Tool 'clang.exe','clang++.exe','libunwind.dll'
  $env:PATH = "$llvmPath;$env:PATH"
  $clangExe = Join-Path $llvmPath 'clang.exe'
  $clangxxExe = Join-Path $llvmPath 'clang++.exe'
  $warningFlags = & "$root/tools/Get-NativeWarningFlags.ps1"
  $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = $clangExe
 }

 if (Test-ShouldRun 'Core') {
  # Run full Croksor unit + integration tests once with aoip-output under
  # [profile.test] (opt-level=3, debug-assertions, overflow-checks), plus a
  # focused default-feature --lib --no-run build check in an isolated target
  # directory so default-feature compilation and #[cfg(test)] code remain
  # guarded without rebuilding build/ci-test/croksor or repeating integration tests.
  $croksorTestArgs = @(
   '+1.97.1-x86_64-pc-windows-gnullvm', 'test',
   '--config', "$root/tools/aoip/cargo-official-index.toml",
   '--locked', '--offline',
   '--target', 'x86_64-pc-windows-gnullvm',
   '--manifest-path', 'modules/croksor/Cargo.toml',
   '--features', 'aoip-output',
   '--target-dir', (Join-Path $root 'build/ci-test/croksor')
  )
  & $cargoBin @croksorTestArgs
  if($LASTEXITCODE){throw 'Croksor Rust unit tests failed'}
  & $Python modules/croksor/Test-GainReuse.py
  if($LASTEXITCODE){throw 'ROAR object metadata and gain cache contract failed'}
  & $Python modules/croksor/Test-ZeroGain.py --kernel-only
  if($LASTEXITCODE){throw 'ROAR silence kernel differs from the pinned reference'}
  $croksorDefaultCheckArgs = @(
   '+1.97.1-x86_64-pc-windows-gnullvm', 'test',
   '--config', "$root/tools/aoip/cargo-official-index.toml",
   '--lib', '--no-run', '--locked', '--offline',
   '--target', 'x86_64-pc-windows-gnullvm',
   '--manifest-path', 'modules/croksor/Cargo.toml',
   '--target-dir', (Join-Path $root 'build/ci-test/croksor-default')
  )
  & $cargoBin @croksorDefaultCheckArgs
  if($LASTEXITCODE){throw 'Croksor default-feature Rust library build check failed'}
  & $Python tools/ci/Check-BinauralStack.py --dll (Join-Path $root 'build/nsp-product/runtime/release/nsp_croksor.dll') --llvm-bin $llvmPath
  if($LASTEXITCODE){throw 'Compiled binaural render chain stack check failed'}
  $asioRuntimeDir = Join-Path $root 'build/backend-relocation-20261022/asio'
  $asioModuleDll = Join-Path $asioRuntimeDir 'NSP.AsioOutput.dll'
  if (-not (Test-Path -LiteralPath $asioModuleDll -PathType Leaf)) {
   throw "Expected built ASIO module: $asioModuleDll (run modules/audio-backends/Build.ps1 first)"
  }
  if(Test-IsElevated) {
   # Stage elevated runtime tests in a disposable temp directory with install-layout
   # ACLs so module_guard.zig exercises the real admin-owned boundary without ever
   # altering the repository root or existing build tree.
   $savedTestRoot=$env:NSP_SCHEDULER_TEST_ROOT
   $savedTestExe=$env:NSP_SCHEDULER_TEST_EXE
   $savedBridgeDll=$env:NSP_RENDER_BRIDGE_TEST_DLL
   try {
    Invoke-WithElevatedInstallStage -Action {
     param($stageRoot)
     $stagedSchedulerExe = Join-Path $stageRoot 'build/nsp-product/merula-scheduler.exe'
     $stagedProbeExe = Join-Path $stageRoot 'build/nsp-product/native_library_probe.exe'
     $zigBuildArgs = @('-TargetDirectory', (Join-Path $stageRoot 'build/nsp-product'))
     if ($ReuseBuiltScheduler) {
      if (-not (Test-Path -LiteralPath $stagedSchedulerExe -PathType Leaf)) {
       throw "Expected prebuilt merula-scheduler.exe in install stage: $stagedSchedulerExe"
      }
      $zigBuildArgs += '-TestOnly'
     }
     Push-Location -LiteralPath $stageRoot
     try {
      $env:NSP_RENDER_BRIDGE_TEST_DLL=Join-Path $stageRoot 'build/nsp-product/runtime/release/nsp_croksor.dll'
      & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'modules/zig-scheduler/Build.ps1') @zigBuildArgs
      if($LASTEXITCODE){throw 'Zig unit tests failed'}
     } finally { Pop-Location }
     if (-not $ReuseBuiltScheduler) {
      New-Item -ItemType Directory -Force (Join-Path $root 'build/nsp-product') | Out-Null
      Copy-Item -LiteralPath $stagedSchedulerExe -Destination (Join-Path $root 'build/nsp-product/merula-scheduler.exe') -Force
     }
     $env:NSP_SCHEDULER_TEST_ROOT=$stageRoot
     $env:NSP_SCHEDULER_TEST_EXE=$stagedSchedulerExe
     & $Python (Join-Path $root 'modules/zig-scheduler/Test-Scheduler.py')
     if($LASTEXITCODE){throw 'Scheduler lifecycle contracts failed'}
     & $Python (Join-Path $root 'modules/zig-scheduler/Test-NativeLibrary.py') --probe $stagedProbeExe --module $asioModuleDll --runtime-dir $asioRuntimeDir --work-dir (Join-Path $stageRoot 'build') --report (Join-Path $root 'build/ci-logs/native-library.json')
     if($LASTEXITCODE){throw 'Native library loader contracts failed'}
    }
   } finally {
    $env:NSP_SCHEDULER_TEST_ROOT=$savedTestRoot
    $env:NSP_SCHEDULER_TEST_EXE=$savedTestExe
    $env:NSP_RENDER_BRIDGE_TEST_DLL=$savedBridgeDll
   }
   $env:NSP_SCHEDULER_TEST_EXE=Join-Path $root 'build/nsp-product/merula-scheduler.exe'
   $env:NSP_RENDER_BRIDGE_TEST_DLL=Join-Path $root 'build/nsp-product/runtime/release/nsp_croksor.dll'
  } else {
   $schedulerExe = Join-Path $root 'build/nsp-product/merula-scheduler.exe'
   $probeExe = Join-Path $root 'build/nsp-product/native_library_probe.exe'
   $zigBuildArgs = @('-TargetDirectory', 'build/nsp-product')
   if ($ReuseBuiltScheduler) {
    if (-not (Test-Path -LiteralPath $schedulerExe -PathType Leaf)) {
     throw "Expected prebuilt merula-scheduler.exe: $schedulerExe"
    }
    $zigBuildArgs += '-TestOnly'
   }
   $env:NSP_RENDER_BRIDGE_TEST_DLL=Join-Path $root 'build/nsp-product/runtime/release/nsp_croksor.dll'
   & powershell.exe -NoProfile -ExecutionPolicy Bypass -File modules/zig-scheduler/Build.ps1 @zigBuildArgs
   if($LASTEXITCODE){throw 'Zig unit tests failed'}
   $env:NSP_SCHEDULER_TEST_EXE=$schedulerExe
   & $Python modules/zig-scheduler/Test-Scheduler.py
   if($LASTEXITCODE){throw 'Scheduler lifecycle contracts failed'}
   & $Python modules/zig-scheduler/Test-NativeLibrary.py --probe $probeExe --module $asioModuleDll --runtime-dir $asioRuntimeDir --report (Join-Path $root 'build/ci-logs/native-library.json')
   if($LASTEXITCODE){throw 'Native library loader contracts failed'}
  }
  & powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/ci/Test-WebHostUser.ps1 -Python $Python -HostExecutable $env:NSP_SCHEDULER_TEST_EXE
  if($LASTEXITCODE){throw 'Web host contracts failed'}
 }

 if (Test-ShouldRun 'LsacAdapter') {
  Write-Output 'Running offline suite: LsacAdapter'
  $lsacTestArgs = @(
   '+1.97.1-x86_64-pc-windows-gnullvm', 'test',
   '--lib', '--locked', '--offline',
   '--target', 'x86_64-pc-windows-gnullvm',
   '--manifest-path', 'modules/lsac-adapter/Cargo.toml',
   '--target-dir', (Join-Path $root 'build/ci-test/lsac-adapter')
  )
  & $cargoBin @lsacTestArgs
  if($LASTEXITCODE){throw 'Offline suite failed: LsacAdapter (modules/lsac-adapter/Cargo.toml)'}
 }

 if (Test-ShouldRun 'Binaural') {
  Write-Output 'Running offline suite: Binaural'
  $binauralTestArgs = @(
   '+1.97.1-x86_64-pc-windows-gnullvm', 'test',
   '--locked', '--offline',
   '--target', 'x86_64-pc-windows-gnullvm',
   '--manifest-path', 'modules/binaural-renderer/Cargo.toml',
   '--target-dir', (Join-Path $root 'build/ci-test/binaural-renderer')
  )
  & $cargoBin @binauralTestArgs
  if($LASTEXITCODE){throw 'Offline suite failed: Binaural (modules/binaural-renderer/Cargo.toml)'}
  & $cargoBin '+1.97.1-x86_64-pc-windows-gnullvm' test --locked --offline --target x86_64-pc-windows-gnullvm --manifest-path modules/binaural-renderer/profile-windows/Cargo.toml --target-dir (Join-Path $root 'build/ci-test/profile-windows')
  if($LASTEXITCODE){throw 'Offline suite failed: Binaural Windows profile access'}
  $vectorTestArgs = @(
   '+1.97.1-x86_64-pc-windows-gnullvm', 'test', '--locked', '--offline',
   '--target', 'x86_64-pc-windows-gnullvm',
   '--manifest-path', 'modules/binaural-renderer/vector/Cargo.toml',
   '--target-dir', (Join-Path $root 'build/ci-test/vector')
  )
  & $cargoBin @vectorTestArgs
  if($LASTEXITCODE){throw 'Offline suite failed: Binaural instruction selection'}
  & $cargoBin @vectorTestArgs --features force-portable
  if($LASTEXITCODE){throw 'Offline suite failed: Binaural portable instruction selection'}
  & $cargoBin @binauralTestArgs --lib --features nsp-vector/force-portable
  if($LASTEXITCODE){throw 'Offline suite failed: Binaural portable kernels'}
 }

 if (Test-ShouldRun 'MediaFoundationDecoder') {
  Write-Output 'Running offline suite: MediaFoundationDecoder'
  $savedOmniphonyCommit = [Environment]::GetEnvironmentVariable('HARLETTY_BUILD_OMNIPHONY_COMMIT', 'Process')
  [Environment]::SetEnvironmentVariable('HARLETTY_BUILD_OMNIPHONY_COMMIT', 'nsp-vendored-bridge-api-0.6.0', 'Process')
  try {
   $mfDecoderTargetDir = Join-Path $root 'build/ci-test/media-foundation-decoder'
   $mfDecoderTestArgs = @(
    '+1.97.1-x86_64-pc-windows-gnullvm', 'test',
    '--lib', '--locked', '--offline',
    '--target', 'x86_64-pc-windows-gnullvm',
    '--manifest-path', 'modules/media-foundation/decoder/Cargo.toml',
    '--target-dir', $mfDecoderTargetDir
   )
   & $cargoBin @mfDecoderTestArgs
   if($LASTEXITCODE){throw 'Offline suite failed: MediaFoundationDecoder (nsp-mf-decoder)'}
   $dolbyBridgeTestArgs = $mfDecoderTestArgs + @('-p', 'bridge-family-dolby')
   & $cargoBin @dolbyBridgeTestArgs
   if($LASTEXITCODE){throw 'Offline suite failed: MediaFoundationDecoder (bridge-family-dolby)'}
  } finally {
   [Environment]::SetEnvironmentVariable('HARLETTY_BUILD_OMNIPHONY_COMMIT', $savedOmniphonyCommit, 'Process')
  }
 }

 if (Test-ShouldRun 'Wasapi') {
  Write-Output 'Running offline suite: Wasapi'
  $wasapiOut = Join-Path $root 'build/ci-test/wasapi'
  New-Item -ItemType Directory -Force $wasapiOut | Out-Null
  $wasapiExe = Join-Path $wasapiOut 'wasapi_pool_tests.exe'
  & $clangxxExe -std=c++20 -O2 @warningFlags -DNSP_WASAPI_MOCK_TEST -DNOMINMAX `
   -Imodules/audio-backends/src -Imodules/audio-backends/tests `
   modules/audio-backends/tests/wasapi_pool_tests.cpp `
   modules/audio-backends/src/wasapi_pool.cpp `
   modules/audio-backends/src/sinc_resampler.cpp `
   -o $wasapiExe
  if($LASTEXITCODE){throw 'Offline suite build failed: Wasapi (wasapi_pool_tests.cpp)'}
  & $wasapiExe
  if($LASTEXITCODE){throw 'Offline suite failed: Wasapi (wasapi_pool_tests.exe)'}
  $wasapiGuardExe = Join-Path $wasapiOut 'spatial_endpoint_guard_tests.exe'
  & $clangxxExe -std=c++20 -O2 @warningFlags -DNOMINMAX -Imodules/audio-backends/src `
   modules/audio-backends/tests/spatial_endpoint_guard_tests.cpp `
   modules/audio-backends/src/spatial_endpoint_guard.cpp -o $wasapiGuardExe
  if($LASTEXITCODE){throw 'Offline suite build failed: Wasapi (spatial_endpoint_guard_tests.cpp)'}
  & $wasapiGuardExe
  if($LASTEXITCODE){throw 'Offline suite failed: Wasapi (spatial_endpoint_guard_tests.exe)'}
  $wasapiMonitorExe = Join-Path $wasapiOut 'spatial_endpoint_windows_tests.exe'
  & $clangxxExe -std=c++20 -O2 @warningFlags -DUNICODE -D_UNICODE -DNOMINMAX -DNSP_SPATIAL_ENDPOINT_TEST `
   -Imodules/audio-backends/src modules/audio-backends/tests/spatial_endpoint_windows_tests.cpp `
   modules/audio-backends/src/spatial_endpoint_windows.cpp modules/audio-backends/src/spatial_endpoint_guard.cpp `
   -lole32 -luuid -lruntimeobject -o $wasapiMonitorExe
  if($LASTEXITCODE){throw 'Offline suite build failed: Wasapi (spatial_endpoint_windows_tests.cpp)'}
  & $wasapiMonitorExe
  if($LASTEXITCODE){throw 'Offline suite failed: Wasapi (spatial_endpoint_windows_tests.exe)'}
 }

 if (Test-ShouldRun 'SincResampler') {
  Write-Output 'Running offline suite: SincResampler'
  $sincOut = Join-Path $root 'build/ci-test/sinc-resampler'
  New-Item -ItemType Directory -Force $sincOut | Out-Null
  $sincExe = Join-Path $sincOut 'sinc_resampler_tests.exe'
  & $clangxxExe -std=c++20 -O2 @warningFlags -DNOMINMAX `
   -Imodules/audio-backends/src `
   modules/audio-backends/tests/sinc_resampler_tests.cpp `
   modules/audio-backends/src/sinc_resampler.cpp `
   -o $sincExe
  if($LASTEXITCODE){throw 'Offline suite build failed: SincResampler (sinc_resampler_tests.cpp)'}
  & $sincExe --deterministic
  if($LASTEXITCODE){throw 'Offline suite failed: SincResampler (sinc_resampler_tests.exe)'}
 }

 if (Test-ShouldRun 'NativeCapture') {
  Write-Output 'Running offline suite: NativeCapture'
  $captureOut = Join-Path $root 'build/ci-test/native-capture'
  New-Item -ItemType Directory -Force $captureOut | Out-Null
  $captureExe = Join-Path $captureOut 'test_capture_recovery.exe'
  & $clangExe -O2 -fms-extensions @warningFlags -Imodules/native-capture `
   modules/native-capture/test_capture_recovery.c `
   -o $captureExe
  if($LASTEXITCODE){throw 'Offline suite build failed: NativeCapture (test_capture_recovery.c)'}
  & $captureExe
  if($LASTEXITCODE){throw 'Offline suite failed: NativeCapture (test_capture_recovery.exe)'}
 }

 if (Test-ShouldRun 'Asio') {
  Write-Output 'Running offline suite: Asio'
  $asioOut = Join-Path $root 'build/ci-test/asio'
  New-Item -ItemType Directory -Force $asioOut | Out-Null
  & $Python tools/asio-output/Test-DeviceModule.py --compiler $clangxxExe --output $asioOut --host-abi
  if($LASTEXITCODE){throw 'Offline suite failed: Asio (tools/asio-output/Test-DeviceModule.py)'}
  if (Test-IsElevated) {
   Invoke-WithElevatedInstallStage -RelativePaths @() -Action {
    param($stageRoot)
    & $Python tools/asio-output/Test-ControlWorker.py --stage-root $stageRoot
    if($LASTEXITCODE){throw 'Offline suite failed: Asio (tools/asio-output/Test-ControlWorker.py)'}
   }
  } else {
   & $Python tools/asio-output/Test-ControlWorker.py
   if($LASTEXITCODE){throw 'Offline suite failed: Asio (tools/asio-output/Test-ControlWorker.py)'}
  }
 }

 if (Test-ShouldRun 'SpatialRenderer') {
  Write-Output 'Running offline suite: SpatialRenderer'
  $spatialOut = Join-Path $root 'build/ci-test/spatial-renderer'
  New-Item -ItemType Directory -Force $spatialOut | Out-Null
  $spatialExe = Join-Path $spatialOut 'native_scene_gain_ramp_tests.exe'
  & $clangxxExe -std=c++20 -O2 @warningFlags -DUNICODE -D_UNICODE -DNOMINMAX `
   -Imodules/audio-backends/src `
   modules/audio-backends/tests/native_scene_gain_ramp_tests.cpp `
   modules/audio-backends/src/native_scene.cpp `
   modules/audio-backends/src/metadata_renderer.cpp `
   modules/audio-backends/src/point_geometry.cpp `
   modules/audio-backends/src/speaker_identity.cpp `
   -o $spatialExe
  if($LASTEXITCODE){throw 'Offline suite build failed: SpatialRenderer (native_scene_gain_ramp_tests.cpp)'}
  & $spatialExe
  if($LASTEXITCODE){throw 'Offline suite failed: SpatialRenderer (native_scene_gain_ramp_tests.exe)'}
  $spatialPlanarExe = Join-Path $spatialOut 'spatial_renderer_planar_soa_tests.exe'
  & $clangxxExe -std=c++20 -O2 @warningFlags -DUNICODE -D_UNICODE -DNOMINMAX -DNSP_SPATIAL_BUILD `
   -Imodules/audio-backends/src `
   modules/audio-backends/tests/spatial_renderer_planar_soa_tests.cpp `
   modules/audio-backends/src/spatial_renderer_c.cpp `
   modules/audio-backends/src/native_scene.cpp `
   modules/audio-backends/src/metadata_renderer.cpp `
   modules/audio-backends/src/point_geometry.cpp `
   modules/audio-backends/src/speaker_identity.cpp `
   -o $spatialPlanarExe
  if($LASTEXITCODE){throw 'Offline suite build failed: SpatialRenderer (spatial_renderer_planar_soa_tests.cpp)'}
  & $spatialPlanarExe
  if($LASTEXITCODE){throw 'Offline suite failed: SpatialRenderer (spatial_renderer_planar_soa_tests.exe)'}
 }

 if (Test-ShouldRun 'FreeSurround') {
  Write-Output 'Running offline suite: FreeSurround'
  $fsOut = Join-Path $root 'build/ci-test/freesurround'
  New-Item -ItemType Directory -Force $fsOut | Out-Null
  $fftObj = Join-Path $fsOut 'fft.o'
  $fftrObj = Join-Path $fsOut 'fftr.o'
  $decoderObj = Join-Path $fsOut 'freesurround_decoder.o'
  $channelMapsObj = Join-Path $fsOut 'channel_maps.o'
  $fsExe = Join-Path $fsOut 'test_fidelity.exe'
  & $clangExe -O2 -c modules/freesurround/vendor/kissfft/kiss_fft.c -o $fftObj
  if($LASTEXITCODE){throw 'Offline suite build failed: FreeSurround (kiss_fft.c)'}
  & $clangExe -O2 -c modules/freesurround/vendor/kissfft/kiss_fftr.c -o $fftrObj
  if($LASTEXITCODE){throw 'Offline suite build failed: FreeSurround (kiss_fftr.c)'}
  & $clangxxExe -std=c++20 -O2 -DTARGET_WINDOWS -DNSP_FS_WINDOW=480 -DNSP_FS_HALF_HOP -c modules/freesurround/vendor/FreeSurroundDecoder.cpp -o $decoderObj
  if($LASTEXITCODE){throw 'Offline suite build failed: FreeSurround (FreeSurroundDecoder.cpp)'}
  & $clangxxExe -std=c++20 -O2 -DTARGET_WINDOWS -DNSP_FS_WINDOW=480 -DNSP_FS_HALF_HOP -c modules/freesurround/vendor/ChannelMaps.cpp -o $channelMapsObj
  if($LASTEXITCODE){throw 'Offline suite build failed: FreeSurround (ChannelMaps.cpp)'}
  & $clangxxExe -std=c++20 -O2 @warningFlags -DTARGET_WINDOWS -DNSP_FS_WINDOW=480 -DNSP_FS_HALF_HOP `
   -isystem modules/freesurround/vendor `
   modules/freesurround/test_fidelity.cpp `
   modules/freesurround/freesurround.cpp `
   $decoderObj $channelMapsObj $fftObj $fftrObj `
   -o $fsExe
  if($LASTEXITCODE){throw 'Offline suite build failed: FreeSurround (test_fidelity.cpp)'}
  & $fsExe
  if($LASTEXITCODE){throw 'Offline suite failed: FreeSurround (test_fidelity.exe)'}
 }

 $pythonTestDirs = @()
 if (Test-ShouldRun 'Core') {
  $pythonTestDirs += @('modules/pipeline-init','modules/telemetry')
  if (-not $SkipCrossPlatform) {
   $pythonTestDirs += @('modules/croksor','tools/edid-probe','modules/visualization-contract')
  } else {
   # Linux discovers the portable Croksor contracts but cannot execute
   # these release DLL tests. Fail on a missing artifact before unittest
   # can classify every native check as skipped.
   foreach ($dll in @(
    'build/nsp-product/runtime/release/nsp_croksor.dll',
    'build/pcm-capture-v1/NSP.PcmIngress.dll',
    'build/backend-relocation-20261022/lira/NSP.SpatialRenderer.dll'
   )) {
    if (-not (Test-Path -LiteralPath $dll -PathType Leaf)) { throw "Missing Core artifact: $dll" }
   }
   foreach ($pattern in @('test_binaural_output.py','test_pcm_ingress_unified.py','test_lira_discontinuity.py')) {
    & $Python -m unittest discover -s modules/croksor -p $pattern -v
    if($LASTEXITCODE){throw "Windows Croksor DLL regression failed: $pattern"}
   }
  }
 }
 if (Test-ShouldRun 'PackageRelease') {
  $pythonTestDirs += 'tools/ci'
 }
 foreach($directory in $pythonTestDirs){
  & $Python -m unittest discover -s $directory -p 'test_*.py' -v
  if($LASTEXITCODE){throw "Python contracts failed: $directory"}
 }

 if (Test-ShouldRun 'Core') {
  $nativeSendDll = Join-Path $root 'build/native-send/nsp_native_send.dll'
  $nativeReceiverDll = Join-Path $root 'build/nsp-product/receiver/release/nsp_native_receiver.dll'
  $croksorDll = Join-Path $root 'build/nsp-product/runtime/release/nsp_croksor.dll'
  foreach ($dll in @($nativeSendDll, $nativeReceiverDll, $croksorDll)) {
   if (-not (Test-Path -LiteralPath $dll -PathType Leaf)) { throw "Missing Core DLL artifact: $dll" }
  }
  & $Python tools/endpoint-probe/Test-NativeSend.py
  if($LASTEXITCODE){throw 'Native send ring contract failed'}
  & $Python tools/endpoint-probe/Test-NativeReceiver.py --receiver-dll $nativeReceiverDll
  if($LASTEXITCODE){throw 'Native receiver ring contract failed'}
  & $Python tools/endpoint-probe/Test-Telemetry.py --dll $croksorDll
  if($LASTEXITCODE){throw 'Croksor raw-tap telemetry contract failed'}
  & $Python modules/croksor/Test-RecordingIsolation.py --bridge $croksorDll --lira (Join-Path $root 'build/backend-relocation-20261022/lira/NSP.SpatialRenderer.dll') --report (Join-Path $root 'build/ci-logs/recording-isolation.json')
  if($LASTEXITCODE){throw 'Live recording isolation contract failed'}
  & $Python tools/spatial-renderer/Test-Load.py (Join-Path $root 'build/backend-relocation-20261022/lira')
  if($LASTEXITCODE){throw 'Standalone spatial renderer load contract failed'}
  & $Python tools/capture-profile/test_extract.py
  if($LASTEXITCODE){throw 'Synthetic capture-profile extraction failed'}
  & $Python tools/capture-profile/test_resolve.py
  if($LASTEXITCODE){throw 'Capture-profile resolution contract failed'}
  if (-not $SkipCrossPlatform) {
   & $Python -m unittest discover -s tools/capture-profile -p 'test_pe_helpers.py' -v
   if($LASTEXITCODE){throw 'Capture-profile PE helper contracts failed'}
   Push-Location modules/visualization-frontend
   try {
    $env:NPM_CONFIG_UPDATE_NOTIFIER='false'
    & npm run test:offline
    if($LASTEXITCODE){throw 'Frontend offline contracts failed'}
   } finally { Pop-Location }
   & node --test modules/browser-identity/atomic-file.test.mjs modules/browser-identity/media-internals-cache.test.mjs modules/browser-identity/worker-agent.test.mjs
   if($LASTEXITCODE){throw 'Browser identity Node contract failed'}
  }
 }
 Write-Output 'Public candidate source/build/isolated checks completed; no device playback or package acceptance claimed.'
} finally { Stop-Transcript }
