# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param([string]$Zig='', [switch]$SkipTests, [switch]$TestOnly, [string]$TargetDirectory='build/zig-scheduler')
$ErrorActionPreference='Stop'
if($SkipTests -and $TestOnly){throw 'Cannot specify both -SkipTests and -TestOnly'}
$root=(Resolve-Path "$PSScriptRoot/../..").Path
if(-not $Zig){$Zig=Join-Path $root 'work/zig-bootstrap/zig-windows-x86_64-0.13.0/zig.exe'}
if(-not(Test-Path -LiteralPath $Zig)){throw 'Zig 0.13.0 compiler required; pass -Zig or see README.md'}
if((& $Zig version) -ne '0.13.0'){throw 'This scheduler is pinned to Zig 0.13.0'}
$out=if([IO.Path]::IsPathRooted($TargetDirectory)){$TargetDirectory}else{Join-Path $root $TargetDirectory}
New-Item -ItemType Directory -Force $out | Out-Null
$env:ZIG_GLOBAL_CACHE_DIR=Join-Path $root 'build/zig-cache'
$env:ZIG_LOCAL_CACHE_DIR=Join-Path $out 'cache'
$flags=@('-target','x86_64-windows-gnu','-O','ReleaseSafe','-lc','-lws2_32','-ladvapi32','-luser32','-lole32','-I',"$root/modules/native-capture",'-I',"$root/modules/audio-backends/src")
if(-not $TestOnly){
 & $Zig build-exe "$PSScriptRoot/main.zig" @flags "-femit-bin=$out/merula-scheduler.exe"
 if($LASTEXITCODE){throw 'Zig scheduler build failed'}
}
if(-not $SkipTests){
 & $Zig test "$PSScriptRoot/stop_proof.zig" @flags "-femit-bin=$out/stop-proof-tests.exe"
 if($LASTEXITCODE){throw 'Unmarked startup stop-proof tests failed'}
 & $Zig test "$PSScriptRoot/host.zig" @flags "-femit-bin=$out/host-tests.exe"
 if($LASTEXITCODE){throw 'Zig telemetry lifecycle tests failed'}
 & $Zig test "$PSScriptRoot/routing.zig" -O ReleaseSafe
 if($LASTEXITCODE){throw 'Zig routing tests failed'}
 & $Zig test "$PSScriptRoot/presets.zig" -O ReleaseSafe
 if($LASTEXITCODE){throw 'Zig preset validation tests failed'}
 & $Zig test "$PSScriptRoot/http_request.zig" -O ReleaseSafe
 if($LASTEXITCODE){throw 'Zig HTTP request parser tests failed'}
 & $Zig test "$PSScriptRoot/host_teardown.zig" -O ReleaseSafe
 if($LASTEXITCODE){throw 'Zig host teardown tests failed'}
 & $Zig test "$PSScriptRoot/control.zig" @flags "-femit-bin=$out/control-tests.exe"
 if($LASTEXITCODE){throw 'Zig orphan recovery tests failed'}
 & $Zig test "$PSScriptRoot/backend.zig" @flags "-femit-bin=$out/backend-tests.exe"
 if($LASTEXITCODE){throw 'Zig backend recovery and state readback tests failed'}
 & $Zig test "$PSScriptRoot/endpoint_retirement.zig" @flags "-femit-bin=$out/endpoint-retirement-tests.exe"
 if($LASTEXITCODE){throw 'Zig endpoint retirement tests failed'}
 & $Zig test "$PSScriptRoot/output_control_tests.zig" -target x86_64-windows-gnu -O ReleaseSafe -lc -I "$root/modules/audio-backends/src" "-femit-bin=$out/output-control-tests.exe"
 if($LASTEXITCODE){throw 'Output control worker tests failed'}
 & $Zig test "$PSScriptRoot/output_processing_config_tests.zig" -target x86_64-windows-gnu -O ReleaseSafe "-femit-bin=$out/output-processing-config-tests.exe"
 if($LASTEXITCODE){throw 'Common output processing tests failed'}
 & $Zig test "$PSScriptRoot/aoip_config_tests.zig" -target x86_64-windows-gnu -O ReleaseSafe "-femit-bin=$out/aoip-config-tests.exe"
 if($LASTEXITCODE){throw 'AoIP configuration tests failed'}
 & $Zig test "$PSScriptRoot/aoip_resident.zig" @flags "-femit-bin=$out/aoip-resident-tests.exe"
 if($LASTEXITCODE){throw 'AoIP resident standby status tests failed'}
 & $Zig test "$PSScriptRoot/output_stream_tests.zig" -target x86_64-windows-gnu -O ReleaseSafe "-femit-bin=$out/output-stream-tests.exe"
 if($LASTEXITCODE){throw 'Reliable output stream tests failed'}
 & $Zig test "$PSScriptRoot/output_layout_tests.zig" -target x86_64-windows-gnu -O ReleaseSafe "-femit-bin=$out/output-layout-tests.exe"
 if($LASTEXITCODE){throw 'Output speaker mapping tests failed'}
 & $Zig test "$PSScriptRoot/pcm_capture_tests.zig" @flags "-femit-bin=$out/pcm-capture-tests.exe"
 if($LASTEXITCODE){throw 'PCM source attachment tests failed'}
 & $Zig test "$PSScriptRoot/desktop_playback_tests.zig" @flags "-femit-bin=$out/desktop-playback-tests.exe"
 if($LASTEXITCODE){throw 'Playback configuration tests failed'}
 & $Zig test "$PSScriptRoot/profile_refresh_tests.zig" @flags "-femit-bin=$out/profile-refresh-tests.exe"
 if($LASTEXITCODE){throw 'Capture profile refresh tests failed'}
 & $Zig test "$PSScriptRoot/profile_cli_tests.zig" @flags "-femit-bin=$out/profile-cli-tests.exe"
 if($LASTEXITCODE){throw 'Capture profile command tests failed'}
 & $Zig test "$PSScriptRoot/media_foundation.zig" @flags "-femit-bin=$out/media-foundation-tests.exe"
 if($LASTEXITCODE){throw 'Media Foundation controller guard tests failed'}
 & $Zig test "$PSScriptRoot/module_guard.zig" @flags "-femit-bin=$out/module-guard-tests.exe"
 if($LASTEXITCODE){throw 'Module guard path and ACL tests failed'}
 & $Zig test "$PSScriptRoot/pcm_window_identity.zig" @flags "-femit-bin=$out/pcm-window-identity-tests.exe"
 if($LASTEXITCODE){throw 'PCM window identity tests failed'}
 & $Zig test "$PSScriptRoot/primary_election.zig" -target x86_64-windows-gnu -O ReleaseSafe "-femit-bin=$out/primary-election-tests.exe"
 if($LASTEXITCODE){throw 'Primary election tests failed'}
 & $Zig build-exe "$PSScriptRoot/native_library_probe.zig" @flags "-femit-bin=$out/native_library_probe.exe"
 if($LASTEXITCODE){throw 'Native library probe build failed'}
}
if($TestOnly){
 Write-Output "Completed native scheduler unit tests in: $out"
}else{
 Write-Output "Built native scheduler: $out/merula-scheduler.exe"
}
