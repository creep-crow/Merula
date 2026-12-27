# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
param(
 [Parameter(Mandatory=$true)][string]$Configuration,
 [ValidateSet('Zig')][string]$Scheduler='Zig',
 [string]$TelemetryPython='',
 [string]$ControlExecutable='',
 [string]$PlaybackConfig,
 [bool]$StartOnLaunch,
 [string]$FrontendFormat
)
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/../..").Path
$native=if($ControlExecutable){[IO.Path]::GetFullPath($ControlExecutable)}else{Join-Path $root 'build/nsp-product/merula-scheduler.exe'}
if($Scheduler -eq 'Zig' -and -not(Test-Path -LiteralPath $native -PathType Leaf)){throw 'Build the Zig scheduler first; Python fallback is disabled'}
$path=(Resolve-Path -LiteralPath $Configuration).Path
$text=[IO.File]::ReadAllText($path)
$sections=[regex]::Matches($text,'(?ms)^\[NSP\][^\r\n]*\r?\n(?<body>.*?)(?=^\[|\z)')
if($sections.Count -gt 1){throw 'Duplicate NSP sections; preserve and repair configuration explicitly'}
$body=if($sections.Count){$sections[0].Groups['body'].Value}else{''}
function Initialize-MerulaConfigPathGuardType {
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
function Test-TrustedAdminSid([Security.Principal.SecurityIdentifier]$Sid) {
 if($null -eq $Sid){return $false}
 return $Sid.Value -in @(
  'S-1-5-32-544',
  'S-1-5-18',
  'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
 )
}
function Resolve-TrustedPythonPath([string]$Candidate) {
 if([string]::IsNullOrWhiteSpace($Candidate) -or $Candidate.Length -gt 1024 -or $Candidate.IndexOf('"') -ge 0 -or $Candidate -notmatch '^[A-Za-z]:[\\/]' -or $Candidate.Substring(2).IndexOf(':') -ge 0){
  throw "Untrusted Python path '$Candidate'. Pass -TelemetryPython pointing to a machine-wide Administrator-owned python.exe (for example C:\Program Files\Python312\python.exe) or bundled runtime."
 }
 foreach($seg in ($Candidate.Substring(2) -split '[\\/]+')){
  if($seg -eq '.' -or $seg -eq '..'){throw "Python path must not contain traversal segments: $Candidate"}
 }
 Initialize-MerulaConfigPathGuardType
 $final=[Merula.PathGuard]::GetFinalPath($Candidate, $false)
 if(-not $final){throw "Python interpreter does not exist or cannot be resolved: $Candidate"}
 if($final.StartsWith('\\?\UNC\',[StringComparison]::OrdinalIgnoreCase)){throw "UNC Python paths are not allowed: $Candidate"}
 if($final.StartsWith('\\?\')){$final=$final.Substring(4)}
 $canonical=$final.TrimEnd('\','/')
 foreach($userEnv in @($env:LOCALAPPDATA, $env:APPDATA, $env:USERPROFILE)){
  if(-not [string]::IsNullOrWhiteSpace($userEnv)){
   $prefix=$userEnv.TrimEnd('\','/')+'\'
   if($canonical.StartsWith($prefix,[StringComparison]::OrdinalIgnoreCase)){
    throw "Per-user Python installation '$canonical' is not allowed for elevated Merula sessions. Select a machine-wide Administrator-owned Python (for example C:\Program Files\Python312\python.exe) or bundled runtime."
   }
  }
 }
 $writeMask=[int]0x500D0156
 $current=$canonical
 $isDir=$false
 while($true){
  $acl=Get-Acl -LiteralPath $current
  $owner=$acl.GetOwner([Security.Principal.SecurityIdentifier])
  if(-not (Test-TrustedAdminSid $owner)){throw "Python path '$canonical' is not Administrator-owned ($($owner.Value) owns '$current'). Select a machine-wide Administrator-owned Python or bundled runtime."}
  $rules=$acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
  if($null -eq $rules -or $rules.Count -eq 0){throw "Missing DACL on '$current'"}
  foreach($rule in $rules){
   if($rule.AccessControlType -ne [Security.AccessControl.AccessControlType]::Allow){continue}
   $rights=[int]$rule.FileSystemRights
   if(($rights -band $writeMask) -eq 0){continue}
   $sid=[Security.Principal.SecurityIdentifier]$rule.IdentityReference
   if(Test-TrustedAdminSid $sid){continue}
   if($isDir -and (($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -ne 0) -and $sid.Value -eq 'S-1-3-0'){continue}
   throw "Python path '$canonical' is writable by non-administrator $($sid.Value) at '$current'. Select a machine-wide Administrator-owned Python or bundled runtime."
  }
  $parent=[IO.Path]::GetDirectoryName($current)
  if([string]::IsNullOrEmpty($parent) -or $parent.Length -le 3){break}
  $current=$parent
  $isDir=$true
 }
 return $canonical
}
if(-not $TelemetryPython){
 $old=[regex]::Match($body,'(?mi)^Python=([^\r\n]+)')
 if($old.Success -and -not [string]::IsNullOrWhiteSpace($old.Groups[1].Value)){
  $TelemetryPython=$old.Groups[1].Value.Trim()
 }else{
  $cmd=Get-Command python.exe -ErrorAction SilentlyContinue
  $TelemetryPython=if($cmd){$cmd.Source}else{''}
 }
}
$TelemetryPython=Resolve-TrustedPythonPath -Candidate $TelemetryPython
# Retired Python control hosts are not a selectable runtime. Remove their
# stale key while preserving Python for endpoint preparation and telemetry.
$body=[regex]::Replace($body,'(?mi)^ControlScript=[^\r\n]*(?:\r?\n|$)','')
$values=[ordered]@{Scheduler=$Scheduler;ControlExecutable=$native;Python=$TelemetryPython;PipelineInitScript=(Join-Path $root 'modules/pipeline-init/pipeline.py')}
if($PSBoundParameters.ContainsKey('StartOnLaunch')){$values.StartOnLaunch=[int]$StartOnLaunch}
if($PSBoundParameters.ContainsKey('FrontendFormat')){
 if($FrontendFormat -notin @('WindowsSonic','DTSXForHomeTheater','DolbyAtmosForHomeTheater','DolbyAtmosForHeadphones','DolbyAtmosForSpeakers','DTSHeadphoneX','DTSXUltra')){throw 'Unknown spatial frontend'}
 $values.FrontendFormat=$FrontendFormat
}
if($PSBoundParameters.ContainsKey('PlaybackConfig')){
 if($PlaybackConfig){
  if($Scheduler -ne 'Zig' -or -not [IO.Path]::IsPathRooted($PlaybackConfig) -or -not(Test-Path -LiteralPath $PlaybackConfig -PathType Leaf)){throw 'PlaybackConfig requires Zig and an existing absolute JSON path'}
  $settings=[IO.File]::ReadAllText($PlaybackConfig)|ConvertFrom-Json
  if($settings.renderer -and $settings.renderer -notin @('roar','olr','lira')){throw 'Unknown playback renderer'}
  if($null -ne $settings.mode -and ($settings.renderer -eq 'lira' -or $settings.mode -ne 'olr')){throw 'Invalid playback renderer mode'}
 }
 $values.PlaybackConfig=$PlaybackConfig
}
foreach($key in $values.Keys){
 $value=[string]$values[$key]
 if($value -match '[\r\n"]'){throw 'Invalid scheduler configuration value'}
 $pattern='(?mi)^'+[regex]::Escape($key)+'=[^\r\n]*(?:\r?\n|$)'
 $line=$key+'='+$value+"`r`n"
 if([regex]::IsMatch($body,$pattern)){$body=[regex]::Replace($body,$pattern,[Text.RegularExpressions.MatchEvaluator]{param($m)$line})}
 else{$body=$body.TrimEnd("`r","`n")+"`r`n"+$line}
}
$replacement="[NSP]`r`n"+$body
if($sections.Count){$section=$sections[0];$text=$text.Substring(0,$section.Index)+$replacement+$text.Substring($section.Index+$section.Length)}
else{$text=$text.TrimEnd("`r","`n")+"`r`n`r`n"+$replacement}
[IO.File]::WriteAllText($path,$text,[Text.Encoding]::Unicode)
Write-Output "Configured Merula scheduler: $Scheduler"
