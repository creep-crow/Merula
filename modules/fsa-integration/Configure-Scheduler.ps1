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
$nativeCandidate=if($ControlExecutable){$ControlExecutable}else{Join-Path $root 'build/nsp-product/merula-scheduler.exe'}
$path=(Resolve-Path -LiteralPath $Configuration).Path
$text=[IO.File]::ReadAllText($path)
$sections=[regex]::Matches($text,'(?ms)^\[NSP\][^\r\n]*\r?\n(?<body>.*?)(?=^\[|\z)')
if($sections.Count -gt 1){throw 'Duplicate NSP sections; preserve and repair configuration explicitly'}
$body=if($sections.Count){$sections[0].Groups['body'].Value}else{''}
function Test-IsProcessElevated {
 $identity=[Security.Principal.WindowsIdentity]::GetCurrent()
 $principal=[Security.Principal.WindowsPrincipal]::new($identity)
 return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}
function Initialize-MerulaConfigPathGuardType {
 if(-not ('Merula.PathGuard' -as [type])){
  Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;
namespace Merula {
 public static class PathGuard {
  private const uint FILE_READ_ATTRIBUTES = 0x0080;
  private const uint READ_CONTROL = 0x00020000;
  private const uint FILE_SHARE_READ = 0x00000001;
  private const uint FILE_SHARE_WRITE = 0x00000002;
  private const uint FILE_SHARE_DELETE = 0x00000004;
  private const uint OPEN_EXISTING = 3;
  private const uint FILE_ATTRIBUTE_DIRECTORY = 0x00000010;
  private const uint FILE_ATTRIBUTE_NORMAL = 0x00000080;
  private const uint FILE_ATTRIBUTE_REPARSE_POINT = 0x00000400;
  private const uint FILE_FLAG_OPEN_REPARSE_POINT = 0x00200000;
  private const uint FILE_FLAG_BACKUP_SEMANTICS = 0x02000000;
  private const uint SE_FILE_OBJECT = 1;
  private const uint OWNER_SECURITY_INFORMATION = 0x00000001;
  private const uint DACL_SECURITY_INFORMATION = 0x00000004;
  private const uint AclSizeInformation = 2;
  private const byte INHERIT_ONLY_ACE = 0x08;
  private const uint WRITE_MASK = 0x500D0156u;

  [StructLayout(LayoutKind.Sequential)]
  private struct FILETIME {
   public uint dwLowDateTime;
   public uint dwHighDateTime;
  }
  [StructLayout(LayoutKind.Sequential)]
  private struct BY_HANDLE_FILE_INFORMATION {
   public uint dwFileAttributes;
   public FILETIME ftCreationTime;
   public FILETIME ftLastAccessTime;
   public FILETIME ftLastWriteTime;
   public uint dwVolumeSerialNumber;
   public uint nFileSizeHigh;
   public uint nFileSizeLow;
   public uint nNumberOfLinks;
   public uint nFileIndexHigh;
   public uint nFileIndexLow;
  }
  [StructLayout(LayoutKind.Sequential)]
  private struct ACL_SIZE_INFORMATION {
   public uint AceCount;
   public uint AclBytesInUse;
   public uint AclBytesFree;
  }

  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  private static extern IntPtr CreateFileW(string lpFileName, uint dwDesiredAccess, uint dwShareMode, IntPtr lpSecurityAttributes, uint dwCreationDisposition, uint dwFlagsAndAttributes, IntPtr hTemplateFile);
  [DllImport("kernel32.dll", SetLastError = true)]
  private static extern bool GetFileInformationByHandle(IntPtr hFile, out BY_HANDLE_FILE_INFORMATION lpFileInformation);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  private static extern uint GetFinalPathNameByHandleW(IntPtr hFile, StringBuilder lpszFilePath, uint cchFilePath, uint dwFlags);
  [DllImport("kernel32.dll", SetLastError = true)]
  private static extern bool CloseHandle(IntPtr hObject);
  [DllImport("kernel32.dll", SetLastError = true)]
  private static extern IntPtr LocalFree(IntPtr hMem);
  [DllImport("advapi32.dll", SetLastError = true)]
  private static extern uint GetSecurityInfo(IntPtr handle, uint objectType, uint securityInfo, out IntPtr ppsidOwner, IntPtr ppsidGroup, out IntPtr ppDacl, IntPtr ppSacl, out IntPtr ppSecurityDescriptor);
  [DllImport("advapi32.dll", SetLastError = true)]
  private static extern bool GetAclInformation(IntPtr pAcl, out ACL_SIZE_INFORMATION pAclInformation, uint nAclInformationLength, uint dwAclInformationClass);
  [DllImport("advapi32.dll", SetLastError = true)]
  private static extern bool GetAce(IntPtr pAcl, uint dwAceIndex, out IntPtr pAce);

  private static bool IsTrustedAdminSid(string sid) {
   return sid == "S-1-5-32-544" ||
          sid == "S-1-5-18" ||
          sid == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
  }

  private static IntPtr OpenNonReparse(string path, bool isDir) {
   uint flags = isDir ? (FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT) : (FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT);
   IntPtr h = CreateFileW(path, FILE_READ_ATTRIBUTES | READ_CONTROL, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, IntPtr.Zero, OPEN_EXISTING, flags, IntPtr.Zero);
   if (h == new IntPtr(-1)) throw new InvalidOperationException("Unable to open path: " + path);
   BY_HANDLE_FILE_INFORMATION info;
   if (!GetFileInformationByHandle(h, out info)) {
    CloseHandle(h);
    throw new InvalidOperationException("Unable to inspect file metadata: " + path);
   }
   if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
    CloseHandle(h);
    throw new InvalidOperationException("Reparse point (symlink/junction) is not allowed: " + path);
   }
   if (isDir) {
    if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0) {
     CloseHandle(h);
     throw new InvalidOperationException("Expected directory: " + path);
    }
   } else {
    if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) {
     CloseHandle(h);
     throw new InvalidOperationException("Expected regular file: " + path);
    }
    if (info.nNumberOfLinks > 1) {
     CloseHandle(h);
     throw new InvalidOperationException("Hard-linked executable/script is not allowed: " + path);
    }
   }
   return h;
  }

  private static void VerifyHandleAcl(IntPtr handle, string label, bool isDir) {
   IntPtr ownerSid = IntPtr.Zero;
   IntPtr dacl = IntPtr.Zero;
   IntPtr sd = IntPtr.Zero;
   uint status = GetSecurityInfo(handle, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, out ownerSid, IntPtr.Zero, out dacl, IntPtr.Zero, out sd);
   if (status != 0 || sd == IntPtr.Zero) throw new InvalidOperationException("Unable to read security descriptor on " + label);
   try {
    if (ownerSid == IntPtr.Zero) throw new InvalidOperationException("Missing owner SID on " + label);
    string ownerVal = new SecurityIdentifier(ownerSid).Value;
    if (!IsTrustedAdminSid(ownerVal)) {
     throw new InvalidOperationException("Untrusted owner (" + ownerVal + ") on " + label + "; select a machine-wide Administrator-owned runtime");
    }
    if (dacl == IntPtr.Zero) throw new InvalidOperationException("Missing DACL on " + label);
    ACL_SIZE_INFORMATION aclInfo;
    if (!GetAclInformation(dacl, out aclInfo, (uint)Marshal.SizeOf(typeof(ACL_SIZE_INFORMATION)), AclSizeInformation)) {
     throw new InvalidOperationException("Unable to query DACL on " + label);
    }
    for (uint i = 0; i < aclInfo.AceCount; i++) {
     IntPtr acePtr;
     if (!GetAce(dacl, i, out acePtr) || acePtr == IntPtr.Zero) {
      throw new InvalidOperationException("Unable to inspect ACE on " + label);
     }
     byte aceType = Marshal.ReadByte(acePtr, 0);
     byte aceFlags = Marshal.ReadByte(acePtr, 1);
     ushort aceSize = (ushort)Marshal.ReadInt16(acePtr, 2);
     uint mask = 0;
     IntPtr sidPtr = IntPtr.Zero;
     if (aceType == 0x00 || aceType == 0x09) {
      if (aceSize < 12) throw new InvalidOperationException("Malformed ACE on " + label);
      mask = (uint)Marshal.ReadInt32(acePtr, 4);
      sidPtr = new IntPtr(acePtr.ToInt64() + 8);
     } else if (aceType == 0x05 || aceType == 0x0B) {
      if (aceSize < 12) throw new InvalidOperationException("Malformed object ACE on " + label);
      mask = (uint)Marshal.ReadInt32(acePtr, 4);
      uint objFlags = (uint)Marshal.ReadInt32(acePtr, 8);
      int sidOffset = 12;
      if ((objFlags & 1u) != 0) sidOffset += 16;
      if ((objFlags & 2u) != 0) sidOffset += 16;
      if (aceSize < sidOffset + 8) throw new InvalidOperationException("Malformed object ACE SID on " + label);
      sidPtr = new IntPtr(acePtr.ToInt64() + sidOffset);
     } else if (aceType == 0x01 || aceType == 0x02 || aceType == 0x03 ||
                aceType == 0x06 || aceType == 0x07 || aceType == 0x08 ||
                aceType == 0x0A || aceType == 0x0C || aceType == 0x0D ||
                aceType == 0x0E || aceType == 0x0F || aceType == 0x10 ||
                aceType == 0x11 || aceType == 0x12 || aceType == 0x13 ||
                aceType == 0x14 || aceType == 0x15) {
      continue;
     } else {
      throw new InvalidOperationException("Unsupported ACE type (" + aceType + ") on " + label);
     }
     if ((mask & WRITE_MASK) == 0) continue;
     string sidVal = new SecurityIdentifier(sidPtr).Value;
     if (IsTrustedAdminSid(sidVal)) continue;
     if (isDir && ((aceFlags & INHERIT_ONLY_ACE) != 0) && sidVal == "S-1-3-0") continue;
     throw new InvalidOperationException("Untrusted write ACL for " + sidVal + " on " + label + "; select a machine-wide Administrator-owned runtime");
    }
   } finally {
    LocalFree(sd);
   }
  }

  public static string ResolveAndVerify(string path, bool isDir, bool verifyAcl) {
   IntPtr h = OpenNonReparse(path, isDir);
   string canonical;
   try {
    StringBuilder sb = new StringBuilder(4096);
    uint len = GetFinalPathNameByHandleW(h, sb, (uint)sb.Capacity, 0);
    if (len == 0 || len >= sb.Capacity) throw new InvalidOperationException("Unable to resolve canonical path: " + path);
    string raw = sb.ToString();
    if (raw.StartsWith("\\\\?\\UNC\\", StringComparison.OrdinalIgnoreCase)) {
     throw new InvalidOperationException("UNC path is not allowed: " + path);
    }
    if (raw.StartsWith("\\\\?\\")) raw = raw.Substring(4);
    canonical = raw.TrimEnd('\\', '/');
    if (verifyAcl) {
     VerifyHandleAcl(h, canonical, isDir);
    }
   } finally {
    CloseHandle(h);
   }
   if (verifyAcl) {
    string current = canonical;
    while (true) {
     string parent = Path.GetDirectoryName(current);
     if (string.IsNullOrEmpty(parent) || parent.Length <= 3) break;
     IntPtr dh = OpenNonReparse(parent, true);
     try {
      VerifyHandleAcl(dh, parent, true);
     } finally {
      CloseHandle(dh);
     }
     current = parent;
    }
   }
   return canonical;
  }
 }
}
'@
 }
}
function Resolve-TrustedPythonPath([string]$Candidate, [bool]$Elevated) {
 if([string]::IsNullOrWhiteSpace($Candidate) -or $Candidate.Length -gt 1024 -or $Candidate.IndexOf('"') -ge 0 -or $Candidate -notmatch '^[A-Za-z]:[\\/]' -or $Candidate.Substring(2).IndexOf(':') -ge 0){
  throw "Untrusted Python path '$Candidate'. Pass -TelemetryPython pointing to a local absolute python.exe (for example C:\Program Files\Python312\python.exe) or bundled runtime."
 }
 foreach($seg in ($Candidate.Substring(2) -split '[\\/]+')){
  if($seg -eq '.' -or $seg -eq '..'){throw "Python path must not contain traversal segments: $Candidate"}
 }
 Initialize-MerulaConfigPathGuardType
 $canonical=[Merula.PathGuard]::ResolveAndVerify($Candidate, $false, $Elevated)
 foreach($userEnv in @($env:LOCALAPPDATA, $env:APPDATA, $env:USERPROFILE)){
  if(-not [string]::IsNullOrWhiteSpace($userEnv)){
   $prefix=$userEnv.TrimEnd('\','/')+'\'
   if($canonical.StartsWith($prefix,[StringComparison]::OrdinalIgnoreCase)){
    if($Elevated){
     throw "Per-user Python installation '$canonical' is not allowed for elevated Merula sessions. Select a machine-wide Administrator-owned Python (for example C:\Program Files\Python312\python.exe) or bundled runtime."
    }
    Write-Warning "Per-user Python installation '$canonical' is permitted only for non-elevated development; elevated Merula sessions require a machine-wide Administrator-owned Python."
    break
   }
  }
 }
 return $canonical
}
function Resolve-TrustedControlExecutablePath([string]$Candidate, [bool]$Elevated, [string]$ConfigurationPath) {
 if([string]::IsNullOrWhiteSpace($Candidate) -or $Candidate.Length -gt 1024 -or $Candidate.IndexOf('"') -ge 0 -or $Candidate -notmatch '^[A-Za-z]:[\\/]' -or $Candidate.Substring(2).IndexOf(':') -ge 0){
  throw "Untrusted ControlExecutable path '$Candidate'. Pass -ControlExecutable pointing to a local absolute merula-scheduler.exe."
 }
 foreach($seg in ($Candidate.Substring(2) -split '[\\/]+')){
  if($seg -eq '.' -or $seg -eq '..'){throw "ControlExecutable path must not contain traversal segments: $Candidate"}
 }
 if($Scheduler -eq 'Zig' -and -not(Test-Path -LiteralPath $Candidate -PathType Leaf)){throw 'Build the Zig scheduler first; Python fallback is disabled'}
 Initialize-MerulaConfigPathGuardType
 $canonical=[Merula.PathGuard]::ResolveAndVerify($Candidate, $false, $false)
 if($Elevated){
  try {
   return [Merula.PathGuard]::ResolveAndVerify($Candidate, $false, $true)
  } catch {
   $buildPrefix=(Join-Path $root 'build').TrimEnd('\','/')+'\'
   $defaultBuildExe=[IO.Path]::GetFullPath((Join-Path $root 'build/nsp-product/merula-scheduler.exe'))
   if($ConfigurationPath.StartsWith($buildPrefix,[StringComparison]::OrdinalIgnoreCase) -and $canonical.Equals($defaultBuildExe,[StringComparison]::OrdinalIgnoreCase)){
    Write-Warning "ControlExecutable '$canonical' is a local build-tree binary without Administrator-only ancestor ACLs; elevated Merula.exe requires installing or staging it in an Administrator-owned directory."
    return $canonical
   }
   throw
  }
 }
 return $canonical
}
$isElevated=Test-IsProcessElevated
$native=Resolve-TrustedControlExecutablePath -Candidate $nativeCandidate -Elevated $isElevated -ConfigurationPath $path
if(-not $TelemetryPython){
 $old=[regex]::Match($body,'(?mi)^Python=([^\r\n]+)')
 if($old.Success -and -not [string]::IsNullOrWhiteSpace($old.Groups[1].Value)){
  $TelemetryPython=$old.Groups[1].Value.Trim()
 }else{
  $cmd=Get-Command python.exe -ErrorAction SilentlyContinue
  $TelemetryPython=if($cmd){$cmd.Source}else{''}
 }
}
$TelemetryPython=Resolve-TrustedPythonPath -Candidate $TelemetryPython -Elevated $isElevated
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
  # Match nsp_playback.h before reading a profile or saving an unusable path.
  if($Scheduler -ne 'Zig' -or $PlaybackConfig.Length -ge 1023 -or $PlaybackConfig -notmatch '^[A-Za-z]:[\\/]' -or
     $PlaybackConfig.Substring(2) -match '[:\r\n"]|[\\/]\.\.?([\\/]|$)' -or
     -not(Test-Path -LiteralPath $PlaybackConfig -PathType Leaf) -or
     ([IO.File]::GetAttributes($PlaybackConfig) -band [IO.FileAttributes]::ReparsePoint)){
   throw 'PlaybackConfig requires Zig and an existing local absolute JSON path'
  }
  # Mirror desktop_playback.select without executing a configurable binary.
  # Only ROAR accepts a top-level mode. Nested binaural.mode is independent.
  $json=[IO.File]::ReadAllText($PlaybackConfig)
  if($json -notmatch '^\s*\{'){throw 'PlaybackConfig must be a JSON object'}
  $settings=ConvertFrom-Json -InputObject $json
  $renderer='roar'
  $selection=$settings.PSObject.Properties['renderer']
  if($null -ne $selection){
   $renderer=$selection.Value
   if(-not $selection.Name.Equals('renderer') -or $renderer -isnot [string] -or
      -not @('roar','olr','lira','binaural').Contains($renderer)){throw 'Unknown playback renderer'}
  }
  $mode=$settings.PSObject.Properties['mode']
  if($null -ne $mode){
   if(-not $mode.Name.Equals('mode') -or ($null -ne $mode.Value -and
      ($renderer -cin @('lira','binaural') -or $mode.Value -isnot [string] -or -not $mode.Value.Equals('olr')))){
    throw 'Invalid playback renderer mode'
   }
  }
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
