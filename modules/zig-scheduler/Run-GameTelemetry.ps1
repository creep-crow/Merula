# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param([Parameter(Mandatory=$true)][string]$OutputDirectory,[switch]$FullTiming,[ValidateSet('WindowsSonic','DTSXForHomeTheater','DolbyAtmosForHomeTheater','DolbyAtmosForHeadphones','DolbyAtmosForSpeakers','DTSHeadphoneX','DTSXUltra')][string]$SpatialFormat='WindowsSonic',[switch]$Managed,[int]$OwnerPid=0,[string]$Endpoint='',[string]$SchedulerExecutable='',[string]$TelemetryPython='',[int]$TelemetryPort=8866,[string]$FrontendOrigin='http://127.0.0.1:8865',[string]$PlaybackConfig='',[string]$ReadyEvent='')
$ErrorActionPreference='Stop'
$root=(Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
Set-Location -LiteralPath $root
function Test-IsProcessElevated {
 $identity=[Security.Principal.WindowsIdentity]::GetCurrent()
 $principal=[Security.Principal.WindowsPrincipal]::new($identity)
 return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}
function Initialize-MerulaPathGuardType {
 if(-not ('Merula.PathGuard' -as [type])){
  Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
namespace Merula {
 public static class PathGuard {
  private const uint FILE_READ_ATTRIBUTES = 0x0080;
  private const uint READ_CONTROL = 0x00020000;
  private const uint FILE_SHARE_READ = 0x00000001;
  private const uint FILE_SHARE_WRITE = 0x00000002;
  private const uint FILE_SHARE_DELETE = 0x00000004;
  private const uint OPEN_EXISTING = 3;
  private const uint FILE_ATTRIBUTE_NORMAL = 0x00000080;
  private const uint FILE_FLAG_BACKUP_SEMANTICS = 0x02000000;
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  private static extern IntPtr CreateFileW(string lpFileName, uint dwDesiredAccess, uint dwShareMode, IntPtr lpSecurityAttributes, uint dwCreationDisposition, uint dwFlagsAndAttributes, IntPtr hTemplateFile);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  private static extern uint GetFinalPathNameByHandleW(IntPtr hFile, StringBuilder lpszFilePath, uint cchFilePath, uint dwFlags);
  [DllImport("kernel32.dll", SetLastError = true)]
  private static extern bool CloseHandle(IntPtr hObject);
  public static string GetFinalPath(string path, bool isDir) {
   IntPtr h = CreateFileW(path, FILE_READ_ATTRIBUTES | READ_CONTROL, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, IntPtr.Zero, OPEN_EXISTING, isDir ? FILE_FLAG_BACKUP_SEMANTICS : FILE_ATTRIBUTE_NORMAL, IntPtr.Zero);
   if (h == new IntPtr(-1)) return null;
   try {
    StringBuilder sb = new StringBuilder(4096);
    uint len = GetFinalPathNameByHandleW(h, sb, (uint)sb.Capacity, 0);
    if (len == 0 || len >= sb.Capacity) return null;
    return sb.ToString();
   } finally {
    CloseHandle(h);
   }
  }
 }
}
'@
 }
}
function Test-SafeDrivePath([string]$Candidate) {
 if([string]::IsNullOrWhiteSpace($Candidate) -or $Candidate.Length -gt 1024){return $false}
 if($Candidate.IndexOf('"') -ge 0 -or $Candidate.IndexOf([char]0) -ge 0){return $false}
 if($Candidate -notmatch '^[A-Za-z]:[\\/]'){return $false}
 if($Candidate.Substring(2).IndexOf(':') -ge 0){return $false}
 foreach($seg in ($Candidate.Substring(2) -split '[\\/]+')){
  if($seg -eq '.' -or $seg -eq '..'){return $false}
 }
 return $true
}
function Resolve-CanonicalTrustedPath([string]$Candidate, [bool]$IsDirectory) {
 if(-not (Test-SafeDrivePath $Candidate)){throw "Untrusted path (must be a local absolute drive path): $Candidate"}
 Initialize-MerulaPathGuardType
 $final=[Merula.PathGuard]::GetFinalPath($Candidate, $IsDirectory)
 if(-not $final){throw "Unable to resolve canonical path: $Candidate"}
 if($final.StartsWith('\\?\UNC\',[StringComparison]::OrdinalIgnoreCase)){throw "UNC path is not allowed: $Candidate"}
 if($final.StartsWith('\\?\')){ $final=$final.Substring(4) }
 if(-not (Test-SafeDrivePath $final)){throw "Canonical path is not a safe local drive path: $final"}
 return $final.TrimEnd('\','/')
}
function Test-TrustedAdminSid([Security.Principal.SecurityIdentifier]$Sid) {
 if($null -eq $Sid){return $false}
 return $Sid.Value -in @(
  'S-1-5-32-544',
  'S-1-5-18',
  'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
 )
}
function Assert-TrustedAdminHierarchy([string]$CanonicalFile) {
 $writeMask=[int]0x500D0156
 $current=$CanonicalFile
 $isDir=$false
 while($true){
  $acl=Get-Acl -LiteralPath $current
  $owner=$acl.GetOwner([Security.Principal.SecurityIdentifier])
  if(-not (Test-TrustedAdminSid $owner)){throw "Untrusted owner ($($owner.Value)) on $current; select a machine-wide Administrator-owned runtime"}
  $rules=$acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
  if($null -eq $rules -or $rules.Count -eq 0){throw "Missing DACL on $current"}
  foreach($rule in $rules){
   if($rule.AccessControlType -ne [Security.AccessControl.AccessControlType]::Allow){continue}
   $rights=[int]$rule.FileSystemRights
   if(($rights -band $writeMask) -eq 0){continue}
   $sid=[Security.Principal.SecurityIdentifier]$rule.IdentityReference
   if(Test-TrustedAdminSid $sid){continue}
   if($isDir -and (($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -ne 0) -and $sid.Value -eq 'S-1-3-0'){continue}
   throw "Untrusted write ACL for $($sid.Value) on $current; select a machine-wide Administrator-owned runtime"
  }
  $parent=[IO.Path]::GetDirectoryName($current)
  if([string]::IsNullOrEmpty($parent) -or $parent.Length -le 3){break}
  $current=$parent
  $isDir=$true
 }
}
function Resolve-TrustedTelemetryPython([string]$Candidate, [bool]$Elevated) {
 if([string]::IsNullOrWhiteSpace($Candidate)){
  if($Elevated){throw 'Elevated sessions require an explicit Administrator-owned -TelemetryPython path (bare python.exe is not allowed)'}
  return 'python.exe'
 }
 if(-not $Elevated -and $Candidate -ieq 'python.exe'){return 'python.exe'}
 $canonical=Resolve-CanonicalTrustedPath -Candidate $Candidate -IsDirectory $false
 if($Elevated){Assert-TrustedAdminHierarchy -CanonicalFile $canonical}
 return $canonical
}
$isElevated=Test-IsProcessElevated
$TelemetryPython=Resolve-TrustedTelemetryPython -Candidate $TelemetryPython -Elevated $isElevated
if(-not $SchedulerExecutable){$SchedulerExecutable=Join-Path $root 'build/zig-scheduler/merula-scheduler.exe'}
if(-not(Test-Path -LiteralPath $SchedulerExecutable -PathType Leaf)){throw 'Build the Zig scheduler first; Python fallback is disabled'}
if(-not $Managed){$Managed=$true;if($OwnerPid -le 0){$OwnerPid=$PID}}
if($Managed -and $OwnerPid -le 0){throw 'Managed mode requires OwnerPid'}
$out=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$stopFile="$out.stop"
if(Test-Path -LiteralPath $out){throw 'Use a new output directory'}
if(([IO.DriveInfo]::new([IO.Path]::GetPathRoot($out))).AvailableFreeSpace -lt 1GB){throw 'Need 1 GiB free'}
New-Item -ItemType Directory -Path $out|Out-Null
Start-Transcript -Path "$out/orchestrator.log" | Out-Null
if($SchedulerExecutable -and -not $Managed){throw 'Zig scheduler requires managed mode'}
if(-not $Endpoint){throw 'Pass an explicitly verified -Endpoint; no device is selected automatically'}
if($Endpoint -match '^\{0\.0\.0\.00000000\}\.\{[0-9a-fA-F-]+\}$'){
 $Endpoint='\\?\SWD#MMDEVAPI#'+$Endpoint+'#{e6327cad-dcec-4949-ae8a-991e976a79d2}'
}
$endpoint=$Endpoint
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$formatType=[Windows.Media.Audio.SpatialAudioFormatSubtype,Windows.Media.Audio,ContentType=WindowsRuntime]
$frontendIds=@{WindowsSonic='{B53D940C-B846-4831-9F76-D102B9B725A0}';DolbyAtmosForHeadphones='{1459AC38-3875-49BF-BB59-0FE80F4D395D}';DolbyAtmosForSpeakers='{4C81E564-C8EF-4AD9-9F2C-9EF995533790}';DolbyAtmosForHomeTheater='{A289735D-FA3E-4E35-9D7D-B6F896ACB2E7}';DTSHeadphoneX='{4444ACB0-8DC0-4C2C-A0D8-2C76DB470F86}';DTSXUltra='{ADAFD3C6-AC4C-404A-836A-9615E9060564}';DTSXForHomeTheater='{10201B4A-3322-4967-BF40-2CAA9BAFCA44}'}
$targetFormat=$frontendIds[$SpatialFormat]
$resultType=[Windows.Media.Audio.SetDefaultSpatialAudioFormatResult,Windows.Media.Audio,ContentType=WindowsRuntime]
function Await-Format($op){
 $m=[System.WindowsRuntimeSystemExtensions].GetMethods()|Where-Object {$_.Name -eq 'AsTask' -and $_.IsGenericMethodDefinition -and $_.GetParameters().Count -eq 1}|Select-Object -First 1
 $m.MakeGenericMethod($resultType).Invoke($null,@($op)).GetAwaiter().GetResult()
}
$cfg=[Windows.Media.Audio.SpatialAudioDeviceConfiguration,Windows.Media.Audio,ContentType=WindowsRuntime]::GetForDeviceId($endpoint)
$record=[ordered]@{endpoint=$endpoint;spatialFormat=$SpatialFormat;targetFormat=$targetFormat;beforeSelected=$cfg.DefaultSpatialAudioFormat;beforeActive=$cfg.ActiveSpatialAudioFormat;startedUtc=[DateTime]::UtcNow.ToString('o')}
$record|ConvertTo-Json|Set-Content -LiteralPath "$out/endpoint-before.json" -Encoding UTF8
$hook=$null
$readyHandle=$null
try {
 if(Test-Path -LiteralPath $stopFile){throw 'Session cancelled before activation'}
 if($ReadyEvent){
  if($ReadyEvent -cnotmatch '^Local\\Merula\.Ready\.[0-9a-f]{32}$'){throw 'Invalid session ready event'}
  $readyHandle=[Threading.EventWaitHandle]::OpenExisting($ReadyEvent,[Security.AccessControl.EventWaitHandleRights]::Synchronize)
 }else{
  $ReadyEvent='Local\Merula.Ready.'+[guid]::NewGuid().ToString('N')
  $readyHandle=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,$ReadyEvent)
 }
 if(-not $cfg.IsSpatialAudioFormatSupported($targetFormat)){
  # Only a matching, fresh memory tag can waive this extra support precheck.
  # Selection and active readback below remain mandatory and unmodified.
  $initPython=Resolve-TrustedTelemetryPython -Candidate $TelemetryPython -Elevated $isElevated
  $canonicalRoot=Resolve-CanonicalTrustedPath -Candidate $root -IsDirectory $true
  $pipelineScript=Resolve-CanonicalTrustedPath -Candidate (Join-Path $root 'modules/pipeline-init/pipeline.py') -IsDirectory $false
  if(-not $pipelineScript.StartsWith($canonicalRoot+'\',[StringComparison]::OrdinalIgnoreCase)){throw "Untrusted pipeline script outside install root: $pipelineScript"}
  if($isElevated){Assert-TrustedAdminHierarchy -CanonicalFile $pipelineScript}
  $legacy=[regex]::Match($endpoint,'\{0\.0\.0\.00000000\}\.\{[0-9a-fA-F-]+\}').Value
  & $initPython $pipelineScript verify-hook --endpoint $legacy --format $SpatialFormat | Set-Content "$out/frontend-hook-verification.json" -Encoding UTF8
  if($LASTEXITCODE){throw "$SpatialFormat unsupported and no matching live enumeration hook"}
 }
 if([guid]$cfg.DefaultSpatialAudioFormat -eq $targetFormat -and [guid]$cfg.ActiveSpatialAudioFormat -eq $targetFormat){$record.setStatus='AlreadyActive'}
 else{$record.setStatus="$( (Await-Format ($cfg.SetDefaultSpatialAudioFormatAsync($targetFormat))).Status )"}
 if($record.setStatus -notin @('Succeeded','AlreadyActive')){throw "$SpatialFormat activation failed"}
 Start-Sleep -Seconds 2
 $record.selectedDuring=$cfg.DefaultSpatialAudioFormat;$record.activeDuring=$cfg.ActiveSpatialAudioFormat
 if([guid]$record.selectedDuring -ne $targetFormat -or [guid]$record.activeDuring -ne $targetFormat){throw 'Requested spatial format is not active'}
 if(Test-Path -LiteralPath $stopFile){throw 'Session cancelled before Hook startup'}
 $record|ConvertTo-Json -Depth 6|Set-Content -LiteralPath "$out/endpoint-active.json" -Encoding UTF8
 $hosts=@(Get-Process audiodg)
 if($hosts.Count -ne 1){throw 'Require exactly one audiodg'}
 $env:NSP_RENDER_MMCSS='1'
  $arguments='host --root "'+$root+'" --out "'+$out+'/observed" --pid '+$hosts[0].Id+' --owner-pid '+$OwnerPid+' --stop-file "'+$stopFile+'" --python "'+$TelemetryPython+'" --telemetry-port '+$TelemetryPort+' --origin "'+$FrontendOrigin+'"'
  $arguments+=' --active-spatial-format '+$SpatialFormat
  $arguments+=' --ready-event '+$ReadyEvent
  if($FullTiming){$arguments+=' --full-timing'}
  if($PlaybackConfig){
   if(-not [IO.Path]::IsPathRooted($PlaybackConfig) -or $PlaybackConfig.Contains('"')){throw 'Invalid playback config path'}
   $arguments+=' --playback-config "'+$PlaybackConfig+'"'
   $outputProfile=Get-Content -LiteralPath $PlaybackConfig -Raw | ConvertFrom-Json
   if($outputProfile.outputBackend -eq 'aoip'){$arguments='resident-session '+$arguments.Substring(5)}
  }
  $hostExecutable=$SchedulerExecutable
 $hook=Start-Process -FilePath $hostExecutable -ArgumentList $arguments -WorkingDirectory $root -WindowStyle Hidden -PassThru -RedirectStandardOutput "$out/host-stdout.txt" -RedirectStandardError "$out/host-stderr.txt"
 $null=$hook.Handle
 $record.hostPid=$hook.Id
 $deadline=[DateTime]::UtcNow.AddSeconds(50)
 $ready=$false
 while(-not $hook.HasExited -and -not(Test-Path -LiteralPath $stopFile) -and [DateTime]::UtcNow -lt $deadline){
  if($readyHandle.WaitOne(100)){$ready=$true;break}
 }
 if(Test-Path -LiteralPath $stopFile){throw 'Session cancelled during startup'}
 if(-not $ready -or $hook.HasExited){throw 'Observer not ready'}
 Write-Output ('FRONTEND_CONNECT '+(Get-Content "$out/observed/telemetry-service.json" -Raw -ErrorAction SilentlyContinue))
 $record.readyUtc=[DateTime]::UtcNow.ToString('o')
 while(-not $hook.HasExited){
  if(Test-Path -LiteralPath "$out/stop.txt"){'stop'|Set-Content -LiteralPath $stopFile}
  Start-Sleep -Seconds 1
 }
} catch {
 if($_.Exception.Message -like 'Session cancelled*'){$record.cancelled=$true}
 else{$record.error=$_.Exception.ToString()}
}
finally {
 if($readyHandle){$readyHandle.Dispose()}
 if($hook){'stop'|Set-Content -LiteralPath $stopFile;$record.hookCompleted=$hook.WaitForExit(30000);if($record.hookCompleted){$hook.WaitForExit();$record.hookExitCode=$hook.ExitCode}}
 else{$record.hookCompleted=$true;$record.hookExitCode=0}
 try {
  if(-not $record.hookCompleted){throw 'Hook host did not stop; endpoint restore deferred'}
  $record.restoreStatus="$( (Await-Format ($cfg.SetDefaultSpatialAudioFormatAsync($record.beforeSelected))).Status )"
  $record.finalSelected=$cfg.DefaultSpatialAudioFormat;$record.finalActive=$cfg.ActiveSpatialAudioFormat
  $record.restored=($record.finalSelected -eq $record.beforeSelected -and $record.finalActive -eq $record.beforeActive)
 }catch{$record.restoreError=$_.Exception.ToString();$record.restored=$false}
 $record.finishedUtc=[DateTime]::UtcNow.ToString('o')
 $record|ConvertTo-Json -Depth 6|Set-Content -LiteralPath "$out/endpoint.json" -Encoding UTF8
}
$record|ConvertTo-Json -Depth 6
if($record.error -or -not $record.restored -or $record.hookExitCode -ne 0){throw 'Game session failed; inspect reports'}
