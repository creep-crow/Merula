# Modified by the Merula project, 2026-12-28. See MODIFICATIONS.md.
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
using System.Security.AccessControl;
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
  private const uint INVALID_FILE_ATTRIBUTES = 0xFFFFFFFF;
  private const uint SE_FILE_OBJECT = 1;
  private const uint OWNER_SECURITY_INFORMATION = 0x00000001;
  private const uint DACL_SECURITY_INFORMATION = 0x00000004;
  private const uint AclSizeInformation = 2;
  private const byte INHERIT_ONLY_ACE = 0x08;
  private const uint WRITE_MASK = 0x500D0156u;
  private static readonly IntPtr INVALID_HANDLE_VALUE = new IntPtr(-1);
  private const string SID_ADMIN = "S-1-5-32-544";
  private const string SID_SYSTEM = "S-1-5-18";
  private const string SID_TRUSTED_INSTALLER = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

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
  [StructLayout(LayoutKind.Sequential)]
  private struct SECURITY_ATTRIBUTES {
   public uint nLength;
   public IntPtr lpSecurityDescriptor;
   public int bInheritHandle;
  }

  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  private static extern uint GetFileAttributesW(string lpFileName);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  private static extern bool CreateDirectoryW(string path, ref SECURITY_ATTRIBUTES security);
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
  private static extern uint GetSecurityDescriptorLength(IntPtr pSecurityDescriptor);
  [DllImport("advapi32.dll", SetLastError = true)]
  private static extern bool GetAclInformation(IntPtr pAcl, out ACL_SIZE_INFORMATION pAclInformation, uint nAclInformationLength, uint dwAclInformationClass);
  [DllImport("advapi32.dll", SetLastError = true)]
  private static extern bool GetAce(IntPtr pAcl, uint dwAceIndex, out IntPtr pAce);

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

  private static IntPtr OpenNonReparse(string path, bool isDir) {
   uint flags = isDir ? (FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT) : (FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT);
   IntPtr h = CreateFileW(path, FILE_READ_ATTRIBUTES | READ_CONTROL, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, IntPtr.Zero, OPEN_EXISTING, flags, IntPtr.Zero);
   if (h == INVALID_HANDLE_VALUE) throw new InvalidOperationException("Unable to open path: " + path);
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

  private static void VerifyAdminOnlyHandleAcl(IntPtr handle, string label) {
   IntPtr ownerPtr;
   IntPtr daclPtr;
   IntPtr sdPtr;
   uint status = GetSecurityInfo(
    handle,
    SE_FILE_OBJECT,
    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
    out ownerPtr, IntPtr.Zero, out daclPtr, IntPtr.Zero, out sdPtr);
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

  public static void CreateProtectedDirectory(string path) {
   // Match the scheduler's non-inheriting DACL and inheritable ACEs.
   // CreateDirectoryW refuses an existing leaf and never exposes a
   // partially configured output directory to another process.
   string owner = "BA";
   using (WindowsIdentity token = WindowsIdentity.GetCurrent()) {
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
