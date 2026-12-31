# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param([switch]$TestFixtures,[switch]$Managed=$true,[ValidateSet('Auto','Legacy','Lnl20261102')][string]$AudiodgProfile='Auto',[string]$MinHookDirectory='')
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/../..").Path
. "$root/tools/MinHookSource.ps1"
$clang=Join-Path (& "$root/tools/Resolve-LlvmBin.ps1" -Root $root -Tool 'clang.exe') 'clang.exe'
$warningFlags=& "$root/tools/Get-NativeWarningFlags.ps1"
$mh=Resolve-MinHookDirectory -Root $root -MinHookDirectory $MinHookDirectory
$out=Join-Path $root 'build/native-hook'
$hookName='nsp_native_hook.dll'
if($Managed){$out=Join-Path $root 'build/native-hook-managed-v2';$hookName='nsp_managed_hook_v2.dll'}
if($AudiodgProfile -eq 'Auto'){
 $hash=(Get-FileHash -LiteralPath "$env:windir/System32/audiodg.exe" -Algorithm SHA256).Hash
 $AudiodgProfile=if($hash -eq '4B5981CF6BDFAC2F7BE0C3314FB1EB12F6075083F11316C6CC15C63B697AEAE7'){'Lnl20261102'}else{'Legacy'}
}
$profileFlags=@()
if($AudiodgProfile -eq 'Lnl20261102'){$profileFlags+= '-DNSP_AUDIODG_LNL_20261102'}
New-Item -ItemType Directory -Force -Path $out|Out-Null
$mhObjs=Build-MinHookObjects -MinHookDirectory $mh -OutputDirectory $out -Clang $clang
& $clang @profileFlags -O2 -fms-extensions -shared @warningFlags -isystem "$mh/include" "$PSScriptRoot/Native-Hook.c" @mhObjs -o "$out/$hookName"
if($LASTEXITCODE){throw 'Hook build failed'}
& $clang @profileFlags -O2 -municode @warningFlags "$PSScriptRoot/Native-Hook-Control.c" -ladvapi32 -o "$out/nsp_hook_control.exe"
if($LASTEXITCODE){throw 'Controller build failed'}
& $clang -O2 -municode @warningFlags "$root/tools/endpoint-probe/Native-FixtureHost.c" -o "$out/nsp_fixture_host.exe"
if($LASTEXITCODE){throw 'Fixture host build failed'}

if($TestFixtures){
 foreach($kind in @('capture-fixture','capture-fixture-delay','capture-fixture-abi')){
  $fixture=Join-Path $root ('build/'+$kind)
  New-Item -ItemType Directory -Force -Path $fixture|Out-Null
  $flags=@('-O2','-shared') + $warningFlags
  if($kind -eq 'capture-fixture-delay'){$flags+='-DNSP_TEST_BOUNDARY_DELAY'}
  if($kind -eq 'capture-fixture-abi'){$flags+='-DNSP_TEST_HOOK_ABI'}
  & $clang @flags "$root/tools/endpoint-probe/Capture-Fixture.c" -o "$fixture/nsp_fixture.dll"
  if($LASTEXITCODE){throw 'Native hook fixture build failed'}
 }
}
