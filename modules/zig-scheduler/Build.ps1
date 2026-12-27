# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param([string]$Zig='', [switch]$SkipTests, [switch]$TestOnly, [string]$TargetDirectory='build/zig-scheduler', [ValidateSet('Debug','ReleaseSafe')][string]$TestOptimize='Debug')
$ErrorActionPreference='Stop'
if($SkipTests -and $TestOnly){throw 'Cannot specify both -SkipTests and -TestOnly'}
$root=(Resolve-Path "$PSScriptRoot/../..").Path
if(-not $Zig){$Zig=Join-Path $root 'work/zig-bootstrap/zig-windows-x86_64-0.13.0/zig.exe'}
if(-not(Test-Path -LiteralPath $Zig)){throw 'Zig 0.13.0 compiler required; pass -Zig or see README.md'}
if((& $Zig version) -ne '0.13.0'){throw 'This scheduler is pinned to Zig 0.13.0'}
$out=if([IO.Path]::IsPathRooted($TargetDirectory)){$TargetDirectory}else{Join-Path $root $TargetDirectory}
New-Item -ItemType Directory -Force $out | Out-Null
$env:ZIG_GLOBAL_CACHE_DIR=Join-Path $root 'build/zig-cache'
$env:ZIG_LOCAL_CACHE_DIR=Join-Path $root 'build/zig-local-cache'
$commonFlags=@('-target','x86_64-windows-gnu','-lc','-lws2_32','-ladvapi32','-luser32','-lole32','-I',"$root/modules/native-capture",'-I',"$root/modules/audio-backends/src")
$buildFlags=@('-O','ReleaseSafe') + $commonFlags
$testFlags=@('-O',$TestOptimize) + $commonFlags
if(-not $TestOnly){
 & $Zig build-exe "$PSScriptRoot/main.zig" @buildFlags "-femit-bin=$out/merula-scheduler.exe"
 if($LASTEXITCODE){throw 'Zig scheduler build failed'}
}
if(-not $SkipTests){
 & $Zig test "$PSScriptRoot/tests_root.zig" @testFlags "-femit-bin=$out/scheduler-unit-tests.exe"
 if($LASTEXITCODE){throw 'Zig scheduler unit tests failed'}
 & $Zig build-exe "$PSScriptRoot/native_library_probe.zig" @buildFlags "-femit-bin=$out/native_library_probe.exe"
 if($LASTEXITCODE){throw 'Native library probe build failed'}
}
if($TestOnly){
 Write-Output "Completed native scheduler unit tests in: $out"
}else{
 Write-Output "Built native scheduler: $out/merula-scheduler.exe"
}
