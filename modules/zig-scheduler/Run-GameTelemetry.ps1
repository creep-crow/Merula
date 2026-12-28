# Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
param([Parameter(Mandatory=$true)][string]$OutputDirectory,[switch]$FullTiming,[ValidateSet('WindowsSonic','DTSXForHomeTheater','DolbyAtmosForHomeTheater','DolbyAtmosForHeadphones','DolbyAtmosForSpeakers','DTSHeadphoneX','DTSXUltra')][string]$SpatialFormat='WindowsSonic',[switch]$Managed,[int]$OwnerPid=0,[string]$Endpoint='',[string]$SchedulerExecutable='',[string]$TelemetryPython='',[int]$TelemetryPort=8866,[string]$FrontendOrigin='http://127.0.0.1:8865',[string]$PlaybackConfig='',[string]$ReadyEvent='')
$ErrorActionPreference='Stop'
$root=(Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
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
function Resolve-CanonicalTrustedPath([string]$Candidate, [bool]$IsDirectory, [bool]$VerifyAcl=$false) {
 if(-not (Test-SafeDrivePath $Candidate)){throw "Untrusted path (must be a local absolute drive path): $Candidate"}
 Initialize-MerulaPathGuardType
 $final=[Merula.PathGuard]::ResolveAndVerify($Candidate, $IsDirectory, $VerifyAcl)
 if(-not (Test-SafeDrivePath $final)){throw "Canonical path is not a safe local drive path: $final"}
 return $final
}
function Resolve-TrustedTelemetryPython([string]$Candidate, [bool]$Elevated) {
 if([string]::IsNullOrWhiteSpace($Candidate)){
  if($Elevated){throw 'Elevated sessions require an explicit Administrator-owned -TelemetryPython path (bare python.exe is not allowed)'}
  return 'python.exe'
 }
 if(-not $Elevated -and $Candidate -ieq 'python.exe'){return 'python.exe'}
 return Resolve-CanonicalTrustedPath -Candidate $Candidate -IsDirectory $false -VerifyAcl $Elevated
}
if(-not $SchedulerExecutable){$SchedulerExecutable=Join-Path $root 'build/zig-scheduler/merula-scheduler.exe'}
if(-not(Test-Path -LiteralPath $SchedulerExecutable -PathType Leaf)){throw 'Build the Zig scheduler first; Python fallback is disabled'}
$isElevated=Test-IsProcessElevated
$TelemetryPython=Resolve-TrustedTelemetryPython -Candidate $TelemetryPython -Elevated $isElevated
if(-not $Managed){$Managed=$true;if($OwnerPid -le 0){$OwnerPid=$PID}}
if($Managed -and $OwnerPid -le 0){throw 'Managed mode requires OwnerPid'}
$out=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$stopFile="$out.stop"
$principal=New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
$isElevated=$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if(-not ('MerulaPathGuard' -as [type])){
 Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Text;

public static class MerulaPathGuard {
    private const uint FILE_READ_ATTRIBUTES = 0x0080;
    private const uint READ_CONTROL = 0x00020000;
    private const uint FILE_SHARE_READ = 0x00000001;
    private const uint FILE_SHARE_WRITE = 0x00000002;
    private const uint FILE_SHARE_DELETE = 0x00000004;
    private const uint OPEN_EXISTING = 3;
    private const uint FILE_FLAG_OPEN_REPARSE_POINT = 0x00200000;
    private const uint FILE_FLAG_BACKUP_SEMANTICS = 0x02000000;
    private const uint FILE_ATTRIBUTE_DIRECTORY = 0x00000010;
    private const uint FILE_ATTRIBUTE_REPARSE_POINT = 0x00000400;
    private const uint INVALID_FILE_ATTRIBUTES = 0xFFFFFFFF;
    private const uint SE_FILE_OBJECT = 1;
    private const uint OWNER_SECURITY_INFORMATION = 0x00000001;
    private const uint DACL_SECURITY_INFORMATION = 0x00000004;
    private static readonly IntPtr INVALID_HANDLE_VALUE = new IntPtr(-1);
    private const string SID_ADMIN = "S-1-5-32-544";
    private const string SID_SYSTEM = "S-1-5-18";
    private const string SID_TRUSTED_INSTALLER = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

    [StructLayout(LayoutKind.Sequential)]
    private struct FILETIME { public uint dwLowDateTime; public uint dwHighDateTime; }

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

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetFileAttributesW(string lpFileName);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateFileW(
        string lpFileName, uint dwDesiredAccess, uint dwShareMode,
        IntPtr lpSecurityAttributes, uint dwCreationDisposition,
        uint dwFlagsAndAttributes, IntPtr hTemplateFile);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetFileInformationByHandle(IntPtr hFile, out BY_HANDLE_FILE_INFORMATION lpFileInformation);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint GetFinalPathNameByHandleW(IntPtr hFile, StringBuilder lpszFilePath, uint cchFilePath, uint dwFlags);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(IntPtr hObject);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LocalFree(IntPtr hMem);

    [DllImport("advapi32.dll", SetLastError = true)]
    private static extern uint GetSecurityInfo(
        IntPtr handle, uint objectType, uint securityInfo,
        out IntPtr ppsidOwner, out IntPtr ppsidGroup,
        out IntPtr ppDacl, out IntPtr ppSacl,
        out IntPtr ppSecurityDescriptor);

    [DllImport("advapi32.dll", SetLastError = true)]
    private static extern uint GetSecurityDescriptorLength(IntPtr pSecurityDescriptor);

    [StructLayout(LayoutKind.Sequential)]
    private struct SECURITY_ATTRIBUTES {
        public uint nLength;
        public IntPtr lpSecurityDescriptor;
        public int bInheritHandle;
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool CreateDirectoryW(string path, ref SECURITY_ATTRIBUTES security);

    public static void CreateProtectedDirectory(string path) {
        // Match the scheduler's non-inheriting DACL and inheritable ACEs.
        // CreateDirectoryW refuses an existing leaf and never exposes a
        // partially configured output directory to another process.
        string owner = "BA";
        using (System.Security.Principal.WindowsIdentity token = System.Security.Principal.WindowsIdentity.GetCurrent()) {
            if (token.IsSystem) owner = "SY";
        }
        RawSecurityDescriptor sd = new RawSecurityDescriptor("O:" + owner + "D:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)");
        byte[] data = new byte[sd.BinaryLength];
        sd.GetBinaryForm(data, 0);
        GCHandle pinned = GCHandle.Alloc(data, GCHandleType.Pinned);
        try {
            SECURITY_ATTRIBUTES sa = new SECURITY_ATTRIBUTES();
            sa.nLength = (uint)Marshal.SizeOf(typeof(SECURITY_ATTRIBUTES));
            sa.lpSecurityDescriptor = pinned.AddrOfPinnedObject();
            if (!CreateDirectoryW(path, ref sa)) {
                int error = Marshal.GetLastWin32Error();
                throw new IOException("CreateDirectoryW failed (" + error + ") for session output: " + path);
            }
        } finally {
            pinned.Free();
        }
    }

    private static bool IsTrustedAdminSid(string sid) {
        return string.Equals(sid, SID_ADMIN, StringComparison.OrdinalIgnoreCase) ||
            string.Equals(sid, SID_SYSTEM, StringComparison.OrdinalIgnoreCase) ||
            string.Equals(sid, SID_TRUSTED_INSTALLER, StringComparison.OrdinalIgnoreCase);
    }

    private static bool IsDenyAceType(AceType aceType) {
        return aceType == AceType.AccessDenied ||
            aceType == AceType.AccessDeniedObject ||
            aceType == AceType.AccessDeniedCallback ||
            aceType == AceType.AccessDeniedCallbackObject;
    }

    private static void VerifyAdminOnlyHandleAcl(IntPtr handle, string label) {
        IntPtr ownerPtr, groupPtr, daclPtr, saclPtr, sdPtr;
        uint status = GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            out ownerPtr, out groupPtr, out daclPtr, out saclPtr, out sdPtr);
        if (status != 0 || sdPtr == IntPtr.Zero) {
            throw new IOException("GetSecurityInfo failed for runtime directory: " + label);
        }
        try {
            uint sdLen = GetSecurityDescriptorLength(sdPtr);
            if (sdLen == 0) {
                throw new IOException("Empty security descriptor for runtime directory: " + label);
            }
            byte[] sdBytes = new byte[sdLen];
            Marshal.Copy(sdPtr, sdBytes, 0, (int)sdLen);
            RawSecurityDescriptor rsd = new RawSecurityDescriptor(sdBytes, 0);
            if ((rsd.ControlFlags & ControlFlags.DiscretionaryAclProtected) == 0) {
                throw new IOException("Runtime directory DACL is not protected: " + label);
            }
            if (rsd.Owner == null || !IsTrustedAdminSid(rsd.Owner.Value)) {
                string actualOwner = rsd.Owner != null ? rsd.Owner.Value : "<null>";
                throw new IOException("Runtime directory owner is untrusted (" + actualOwner + "): " + label);
            }
            if (rsd.DiscretionaryAcl == null) {
                throw new IOException("Runtime directory has null DACL: " + label);
            }
            bool hasAdminAllow = false;
            foreach (GenericAce ace in rsd.DiscretionaryAcl) {
                if (IsDenyAceType(ace.AceType)) continue;
                if (ace.AceType != AceType.AccessAllowed) {
                    throw new IOException("Runtime directory has unsupported allow ACE type (" + ace.AceType + "): " + label);
                }
                CommonAce common = ace as CommonAce;
                if (common == null || common.SecurityIdentifier == null) {
                    throw new IOException("Runtime directory has malformed allow ACE: " + label);
                }
                string sid = common.SecurityIdentifier.Value;
                if (!IsTrustedAdminSid(sid)) {
                    throw new IOException("Runtime directory has untrusted ACE (" + sid + "): " + label);
                }
                hasAdminAllow = true;
            }
            if (!hasAdminAllow) {
                throw new IOException("Runtime directory lacks Administrators/SYSTEM ACE: " + label);
            }
        } finally {
            LocalFree(sdPtr);
        }
    }

    public static bool ExistsOrReparse(string path) {
        return GetFileAttributesW(path) != INVALID_FILE_ATTRIBUTES;
    }

    public static void AssertNotReparseIfExists(string path) {
        uint attrs = GetFileAttributesW(path);
        if (attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
            throw new IOException("Refusing reparse point: " + path);
        }
    }

    public static string VerifyDirectoryNoReparse(string path, string requiredRoot, bool requireAdminOnlyAcl) {
        string normalized = Path.GetFullPath(path).TrimEnd('\\');
        string probe = normalized;
        while (!string.IsNullOrEmpty(probe) && probe.Length > 3) {
            uint attrs = GetFileAttributesW(probe);
            if (attrs == INVALID_FILE_ATTRIBUTES) {
                throw new IOException("Directory does not exist: " + probe);
            }
            if ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
                throw new IOException("Reparse point rejected in ancestor path: " + probe);
            }
            if ((attrs & FILE_ATTRIBUTE_DIRECTORY) == 0) {
                throw new IOException("Expected directory: " + probe);
            }
            string parent = Path.GetDirectoryName(probe);
            if (string.IsNullOrEmpty(parent) || string.Equals(parent, probe, StringComparison.OrdinalIgnoreCase)) break;
            probe = parent.TrimEnd('\\');
        }
        uint access = FILE_READ_ATTRIBUTES | (requireAdminOnlyAcl ? READ_CONTROL : 0);
        IntPtr handle = CreateFileW(
            normalized,
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            IntPtr.Zero,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            IntPtr.Zero);
        if (handle == INVALID_HANDLE_VALUE) {
            throw new IOException("Failed to open directory for verification: " + normalized);
        }
        try {
            BY_HANDLE_FILE_INFORMATION info;
            if (!GetFileInformationByHandle(handle, out info)) {
                throw new IOException("GetFileInformationByHandle failed: " + normalized);
            }
            if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 ||
                (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0) {
                throw new IOException("Directory failed reparse-point verification: " + normalized);
            }
            StringBuilder sb = new StringBuilder(1024);
            uint len = GetFinalPathNameByHandleW(handle, sb, (uint)sb.Capacity, 0);
            if (len == 0 || len >= sb.Capacity) {
                throw new IOException("GetFinalPathNameByHandleW failed: " + normalized);
            }
            string finalPath = sb.ToString();
            if (finalPath.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase)) {
                throw new IOException("UNC runtime paths are rejected: " + finalPath);
            }
            if (finalPath.StartsWith(@"\\?\", StringComparison.Ordinal)) {
                finalPath = finalPath.Substring(4);
            }
            finalPath = finalPath.TrimEnd('\\');
            if (!string.IsNullOrEmpty(requiredRoot)) {
                string rootClean = requiredRoot.TrimEnd('\\');
                bool inside = string.Equals(finalPath, rootClean, StringComparison.OrdinalIgnoreCase) ||
                    (finalPath.Length > rootClean.Length &&
                     finalPath.StartsWith(rootClean, StringComparison.OrdinalIgnoreCase) &&
                     finalPath[rootClean.Length] == '\\');
                if (!inside) {
                    throw new IOException("Path escaped verified runtime root: " + finalPath);
                }
            }
            if (requireAdminOnlyAcl) {
                VerifyAdminOnlyHandleAcl(handle, finalPath);
            }
            return finalPath;
        } finally {
            CloseHandle(handle);
        }
    }
}
'@
}
if($out -notmatch '^[A-Za-z]:\\'){throw 'OutputDirectory must be a local drive path'}
if($out.Substring(2).Contains(':') -or $out -match '(^|[\\/])\.\.([\\/]|$)'){throw 'OutputDirectory contains disallowed path syntax'}
$parentDir=[IO.Path]::GetDirectoryName($out)
if(-not $parentDir){throw 'OutputDirectory must have a parent directory'}
$verifiedRoot=$null
if($isElevated){
 $runtimeRoot=if([IO.Path]::GetFileName($parentDir) -ieq 'sessions'){[IO.Path]::GetDirectoryName($parentDir)}else{$parentDir}
 if(-not $runtimeRoot){throw 'Unable to resolve Administrator-only runtime root'}
 $verifiedRoot=[MerulaPathGuard]::VerifyDirectoryNoReparse($runtimeRoot,$null,$true)
}
$verifiedParent=[MerulaPathGuard]::VerifyDirectoryNoReparse($parentDir,$verifiedRoot,$isElevated)
if([MerulaPathGuard]::ExistsOrReparse($out)){throw 'Use a new output directory'}
[MerulaPathGuard]::AssertNotReparseIfExists($stopFile)
if(([IO.DriveInfo]::new([IO.Path]::GetPathRoot($verifiedParent))).AvailableFreeSpace -lt 1GB){throw 'Need 1 GiB free'}
if($isElevated){
 [MerulaPathGuard]::CreateProtectedDirectory($out)
}else{
 New-Item -ItemType Directory -Path $out|Out-Null
}
$out=[MerulaPathGuard]::VerifyDirectoryNoReparse($out,$verifiedParent,$isElevated)
$stopFile="$out.stop"
[MerulaPathGuard]::AssertNotReparseIfExists($stopFile)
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
  $rights=[Security.AccessControl.EventWaitHandleRights]::Synchronize
  if('System.Threading.EventWaitHandleAcl' -as [type]){
   $readyHandle=[Threading.EventWaitHandleAcl]::OpenExisting($ReadyEvent,$rights)
  }else{
   $readyHandle=[Threading.EventWaitHandle]::OpenExisting($ReadyEvent,$rights)
  }
 }else{
  $ReadyEvent='Local\Merula.Ready.'+[guid]::NewGuid().ToString('N')
  $readyHandle=[Threading.EventWaitHandle]::new($false,[Threading.EventResetMode]::ManualReset,$ReadyEvent)
 }
 if(-not $cfg.IsSpatialAudioFormatSupported($targetFormat)){
  # Only a matching, fresh memory tag can waive this extra support precheck.
  # Selection and active readback below remain mandatory and unmodified.
  $initPython=Resolve-TrustedTelemetryPython -Candidate $TelemetryPython -Elevated $isElevated
  $canonicalRoot=Resolve-CanonicalTrustedPath -Candidate $root -IsDirectory $true
  $pipelineScript=Resolve-CanonicalTrustedPath -Candidate (Join-Path $root 'modules/pipeline-init/pipeline.py') -IsDirectory $false -VerifyAcl $isElevated
  if(-not $pipelineScript.StartsWith($canonicalRoot+'\',[StringComparison]::OrdinalIgnoreCase)){throw "Untrusted pipeline script outside install root: $pipelineScript"}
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
   # The scheduler writes UTF-8 without a BOM. Windows PowerShell otherwise
   # decodes with the machine code page, potentially losing JSON delimiters.
   $outputProfile=Get-Content -LiteralPath $PlaybackConfig -Encoding UTF8 -Raw | ConvertFrom-Json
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
