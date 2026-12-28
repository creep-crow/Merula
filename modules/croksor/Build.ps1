# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param([string]$LlvmBin='',[string]$TargetDirectory='build/roar-native',[string]$Features='',[switch]$Test)
$ErrorActionPreference='Stop'
$project=if($PSScriptRoot){$PSScriptRoot}else{(Resolve-Path 'modules/croksor').Path}
$root=(Resolve-Path "$project/../..").Path
$env:CARGO_HOME=Join-Path $root 'work/rust/cargo'
$env:RUSTUP_HOME=Join-Path $root 'work/rust/rustup'
$env:CARGO_TARGET_DIR=Join-Path $root $TargetDirectory
. "$project/RoarSource.ps1"
$roarSpec=Get-RoarSourceSpec $root
if(Test-Path -LiteralPath $roarSpec.Product) {
 Sync-RoarProductTree $roarSpec $roarSpec.Product
} else {
 $stage=New-RoarStagingCheckout $roarSpec
 try {
  [IO.Directory]::Move($stage,$roarSpec.Product)
 } finally {
  if(Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
 }
}
$llvm=& "$root/tools/Resolve-LlvmBin.ps1" -Root $root -LlvmBin $LlvmBin -Tool 'clang.exe','libunwind.dll'
$env:PATH="$llvm;$env:PATH"
$cargoOptions=@()
if($Features){$cargoOptions+=@('--features',$Features)}
& "$env:CARGO_HOME/bin/cargo.exe" +1.97.1-x86_64-pc-windows-gnullvm --config "$root/tools/aoip/cargo-official-index.toml" build --release --locked --offline --manifest-path "$project/Cargo.toml" @cargoOptions
if($LASTEXITCODE){throw 'ROAR bridge build failed'}
Copy-Item -LiteralPath "$llvm/libunwind.dll" -Destination "$env:CARGO_TARGET_DIR/release/libunwind.dll" -Force
if($Test){
 & "$env:CARGO_HOME/bin/cargo.exe" +1.97.1-x86_64-pc-windows-gnullvm --config "$root/tools/aoip/cargo-official-index.toml" test --release --locked --offline --manifest-path "$project/Cargo.toml" @cargoOptions
 if($LASTEXITCODE){throw 'ROAR bridge tests failed'}
}
& "$root/tools/Stage-CargoRuntime.ps1" -Path "$env:CARGO_TARGET_DIR/release/nsp_croksor.dll"
