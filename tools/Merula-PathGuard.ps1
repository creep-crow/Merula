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
using Microsoft.Win32.SafeHandles;
namespace Merula {
 internal static class Win32PathHelper {
  internal const uint GENERIC_READ = 0x80000000;
  internal const uint GENERIC_WRITE = 0x40000000;
  internal const uint FILE_LIST_DIRECTORY = 0x0001;
  internal const uint FILE_READ_ATTRIBUTES = 0x0080;
  internal const uint READ_CONTROL = 0x00020000;
  internal const uint FILE_SHARE_READ = 0x00000001;
  internal const uint FILE_SHARE_WRITE = 0x00000002;
  internal const uint FILE_SHARE_DELETE = 0x00000004;
  internal const uint OPEN_EXISTING = 3;
  internal const uint OPEN_ALWAYS = 4;
  internal const uint FILE_ATTRIBUTE_DIRECTORY = 0x00000010;
  internal const uint FILE_ATTRIBUTE_NORMAL = 0x00000080;
  internal const uint FILE_ATTRIBUTE_REPARSE_POINT = 0x00000400;
  internal const uint INVALID_FILE_ATTRIBUTES = 0xFFFFFFFF;
  internal const uint FILE_FLAG_OPEN_REPARSE_POINT = 0x00200000;
  internal const uint FILE_FLAG_BACKUP_SEMANTICS = 0x02000000;
  internal const uint MOVEFILE_REPLACE_EXISTING = 0x00000001;
  internal const uint FILE_BEGIN = 0;
  internal const int ERROR_FILE_NOT_FOUND = 2;
  internal const int ERROR_PATH_NOT_FOUND = 3;
  internal const int ERROR_ALREADY_EXISTS = 183;
  internal static readonly IntPtr INVALID_HANDLE_VALUE = new IntPtr(-1);

  [StructLayout(LayoutKind.Sequential)]
  internal struct FILETIME {
   public uint dwLowDateTime;
   public uint dwHighDateTime;
  }
  [StructLayout(LayoutKind.Sequential)]
  internal struct BY_HANDLE_FILE_INFORMATION {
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
  internal struct SECURITY_ATTRIBUTES {
   public uint nLength;
   public IntPtr lpSecurityDescriptor;
   public int bInheritHandle;
  }

  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  internal static extern uint GetFileAttributesW(string lpFileName);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  internal static extern bool CreateDirectoryW(string lpPathName, IntPtr lpSecurityAttributes);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  internal static extern IntPtr CreateFileW(string lpFileName, uint dwDesiredAccess, uint dwShareMode, IntPtr lpSecurityAttributes, uint dwCreationDisposition, uint dwFlagsAndAttributes, IntPtr hTemplateFile);
  [DllImport("kernel32.dll", SetLastError = true)]
  internal static extern bool GetFileInformationByHandle(IntPtr hFile, out BY_HANDLE_FILE_INFORMATION lpFileInformation);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  internal static extern uint GetFinalPathNameByHandleW(IntPtr hFile, StringBuilder lpszFilePath, uint cchFilePath, uint dwFlags);
  [DllImport("kernel32.dll", SetLastError = true)]
  internal static extern bool SetFilePointerEx(IntPtr hFile, long liDistanceToMove, out long lpNewFilePointer, uint dwMoveMethod);
  [DllImport("kernel32.dll", SetLastError = true)]
  internal static extern bool SetEndOfFile(IntPtr hFile);
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
  internal static extern bool MoveFileExW(string lpExistingFileName, string lpNewFileName, uint dwFlags);
  [DllImport("kernel32.dll", SetLastError = true)]
  internal static extern bool CloseHandle(IntPtr hObject);
  [DllImport("kernel32.dll", SetLastError = true)]
  internal static extern IntPtr LocalFree(IntPtr hMem);

  internal static bool IsSafeDrivePath(string path) {
   if (string.IsNullOrWhiteSpace(path) || path.Length < 3 || path.Length > 1024) return false;
   if (path.IndexOf('"') >= 0 || path.IndexOf('\0') >= 0) return false;
   char drive = path[0];
   bool isAlpha = (drive >= 'A' && drive <= 'Z') || (drive >= 'a' && drive <= 'z');
   if (!isAlpha || path[1] != ':' || (path[2] != '\\' && path[2] != '/')) return false;
   if (path.IndexOf(':', 2) >= 0) return false;
   string[] segs = path.Substring(2).Split(new[] { '\\', '/' }, StringSplitOptions.RemoveEmptyEntries);
   foreach (string seg in segs) {
    if (seg == "." || seg == "..") return false;
   }
   return true;
  }

  internal static string CanonicalizeLexical(string path) {
   if (!IsSafeDrivePath(path)) throw new IOException("Untrusted local drive path: " + path);
   StringBuilder sb = new StringBuilder();
   sb.Append(char.ToUpperInvariant(path[0]));
   sb.Append(":\\");
   string[] segs = path.Substring(2).Split(new[] { '\\', '/' }, StringSplitOptions.RemoveEmptyEntries);
   for (int i = 0; i < segs.Length; i++) {
    if (i > 0) sb.Append('\\');
    sb.Append(segs[i]);
   }
   return sb.ToString();
  }

  internal static bool IsWithinRoot(string root, string candidate, bool allowEqual) {
   if (string.IsNullOrEmpty(root) || string.IsNullOrEmpty(candidate)) return false;
   string rootClean = root.TrimEnd('\\');
   string candidateClean = candidate.TrimEnd('\\');
   if (string.IsNullOrEmpty(rootClean) || string.IsNullOrEmpty(candidateClean)) return false;
   if (allowEqual && string.Equals(candidateClean, rootClean, StringComparison.OrdinalIgnoreCase)) {
    return true;
   }
   if (candidateClean.Length <= rootClean.Length) return false;
   if (!candidateClean.StartsWith(rootClean, StringComparison.OrdinalIgnoreCase)) return false;
   return candidateClean[rootClean.Length] == '\\';
  }

  internal static string FinalPathFromHandle(
   IntPtr handle,
   bool lexicalCanonicalize,
   Func<string, Exception> exceptionFactory,
   string failureMessage,
   string uncErrorPrefix,
   string uncSubjectOverride) {
   StringBuilder sb = new StringBuilder(4096);
   uint len = GetFinalPathNameByHandleW(handle, sb, (uint)sb.Capacity, 0);
   if (len == 0 || len >= sb.Capacity) {
    throw exceptionFactory(failureMessage);
   }
   string raw = sb.ToString();
   if (raw.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase)) {
    throw exceptionFactory(uncErrorPrefix + (uncSubjectOverride ?? raw));
   }
   if (raw.StartsWith(@"\\?\", StringComparison.Ordinal)) {
    raw = raw.Substring(4);
   }
   if (lexicalCanonicalize) {
    return CanonicalizeLexical(raw);
   }
   return raw.TrimEnd('\\', '/');
  }

  internal static void AssertNoReparseAncestors(string path, bool allowMissingLeaf) {
   string probe = path.TrimEnd('\\');
   while (!string.IsNullOrEmpty(probe) && probe.Length > 3) {
    uint attrs = GetFileAttributesW(probe);
    if (attrs != INVALID_FILE_ATTRIBUTES) {
     if ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
      throw new IOException(allowMissingLeaf
       ? ("Reparse point rejected in path: " + probe)
       : ("Reparse point rejected in ancestor path: " + probe));
     }
     if (!allowMissingLeaf && (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0) {
      throw new IOException("Expected directory: " + probe);
     }
    } else if (!allowMissingLeaf) {
     throw new IOException("Directory does not exist: " + probe);
    } else {
     int err = Marshal.GetLastWin32Error();
     if (err != ERROR_FILE_NOT_FOUND && err != ERROR_PATH_NOT_FOUND) {
      throw new IOException("Unable to inspect path attributes: " + probe);
     }
    }
    string parent = Path.GetDirectoryName(probe);
    if (string.IsNullOrEmpty(parent) || string.Equals(parent, probe, StringComparison.OrdinalIgnoreCase)) break;
    probe = parent.TrimEnd('\\');
   }
  }
 }

 public static class PathGuard {
  private const uint SE_FILE_OBJECT = 1;
  private const uint OWNER_SECURITY_INFORMATION = 0x00000001;
  private const uint DACL_SECURITY_INFORMATION = 0x00000004;
  private const uint AclSizeInformation = 2;
  private const byte INHERIT_ONLY_ACE = 0x08;
  private const uint WRITE_MASK = 0x500D0156u;
  private const string SID_ADMIN = "S-1-5-32-544";
  private const string SID_SYSTEM = "S-1-5-18";
  private const string SID_TRUSTED_INSTALLER = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

  [StructLayout(LayoutKind.Sequential)]
  private struct ACL_SIZE_INFORMATION {
   public uint AceCount;
   public uint AclBytesInUse;
   public uint AclBytesFree;
  }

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
   uint flags = isDir
    ? (Win32PathHelper.FILE_FLAG_BACKUP_SEMANTICS | Win32PathHelper.FILE_FLAG_OPEN_REPARSE_POINT)
    : (Win32PathHelper.FILE_ATTRIBUTE_NORMAL | Win32PathHelper.FILE_FLAG_OPEN_REPARSE_POINT);
   IntPtr h = Win32PathHelper.CreateFileW(
    path,
    Win32PathHelper.FILE_READ_ATTRIBUTES | Win32PathHelper.READ_CONTROL,
    Win32PathHelper.FILE_SHARE_READ | Win32PathHelper.FILE_SHARE_WRITE | Win32PathHelper.FILE_SHARE_DELETE,
    IntPtr.Zero,
    Win32PathHelper.OPEN_EXISTING,
    flags,
    IntPtr.Zero);
   if (h == Win32PathHelper.INVALID_HANDLE_VALUE) throw new InvalidOperationException("Unable to open path: " + path);
   Win32PathHelper.BY_HANDLE_FILE_INFORMATION info;
   if (!Win32PathHelper.GetFileInformationByHandle(h, out info)) {
    Win32PathHelper.CloseHandle(h);
    throw new InvalidOperationException("Unable to inspect file metadata: " + path);
   }
   if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
    Win32PathHelper.CloseHandle(h);
    throw new InvalidOperationException("Reparse point (symlink/junction) is not allowed: " + path);
   }
   if (isDir) {
    if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_DIRECTORY) == 0) {
     Win32PathHelper.CloseHandle(h);
     throw new InvalidOperationException("Expected directory: " + path);
    }
   } else {
    if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_DIRECTORY) != 0) {
     Win32PathHelper.CloseHandle(h);
     throw new InvalidOperationException("Expected regular file: " + path);
    }
    if (info.nNumberOfLinks > 1) {
     Win32PathHelper.CloseHandle(h);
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
    Win32PathHelper.LocalFree(sd);
   }
  }

  public static string ResolveAndVerify(string path, bool isDir, bool verifyAcl) {
   IntPtr h = OpenNonReparse(path, isDir);
   string canonical;
   try {
    canonical = Win32PathHelper.FinalPathFromHandle(
     h,
     false,
     msg => new InvalidOperationException(msg),
     "Unable to resolve canonical path: " + path,
     "UNC path is not allowed: ",
     path);
    if (verifyAcl) {
     VerifyHandleAcl(h, canonical, isDir);
    }
   } finally {
    Win32PathHelper.CloseHandle(h);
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
      Win32PathHelper.CloseHandle(dh);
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
    Win32PathHelper.LocalFree(sdPtr);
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
    Win32PathHelper.SECURITY_ATTRIBUTES sa = new Win32PathHelper.SECURITY_ATTRIBUTES();
    sa.nLength = (uint)Marshal.SizeOf(typeof(Win32PathHelper.SECURITY_ATTRIBUTES));
    sa.lpSecurityDescriptor = pinned.AddrOfPinnedObject();
    GCHandle saPinned = GCHandle.Alloc(sa, GCHandleType.Pinned);
    try {
     if (!Win32PathHelper.CreateDirectoryW(path, saPinned.AddrOfPinnedObject())) {
      int error = Marshal.GetLastWin32Error();
      throw new IOException("CreateDirectoryW failed (" + error + ") for session output: " + path);
     }
    } finally {
     saPinned.Free();
    }
   } finally {
    pinned.Free();
   }
  }

  public static bool ExistsOrReparse(string path) {
   return Win32PathHelper.GetFileAttributesW(path) != Win32PathHelper.INVALID_FILE_ATTRIBUTES;
  }

  public static void AssertNotReparseIfExists(string path) {
   uint attrs = Win32PathHelper.GetFileAttributesW(path);
   if (attrs != Win32PathHelper.INVALID_FILE_ATTRIBUTES && (attrs & Win32PathHelper.FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
    throw new IOException("Refusing reparse point: " + path);
   }
  }

  public static string VerifyDirectoryNoReparse(string path, string requiredRoot, bool requireAdminOnlyAcl) {
   string normalized = Path.GetFullPath(path).TrimEnd('\\');
   Win32PathHelper.AssertNoReparseAncestors(normalized, false);
   uint access = Win32PathHelper.FILE_READ_ATTRIBUTES | (requireAdminOnlyAcl ? Win32PathHelper.READ_CONTROL : 0);
   IntPtr handle = Win32PathHelper.CreateFileW(
    normalized,
    access,
    Win32PathHelper.FILE_SHARE_READ | Win32PathHelper.FILE_SHARE_WRITE | Win32PathHelper.FILE_SHARE_DELETE,
    IntPtr.Zero,
    Win32PathHelper.OPEN_EXISTING,
    Win32PathHelper.FILE_FLAG_OPEN_REPARSE_POINT | Win32PathHelper.FILE_FLAG_BACKUP_SEMANTICS,
    IntPtr.Zero);
   if (handle == Win32PathHelper.INVALID_HANDLE_VALUE) {
    throw new IOException("Failed to open directory for verification: " + normalized);
   }
   try {
    Win32PathHelper.BY_HANDLE_FILE_INFORMATION info;
    if (!Win32PathHelper.GetFileInformationByHandle(handle, out info)) {
     throw new IOException("GetFileInformationByHandle failed: " + normalized);
    }
    if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_REPARSE_POINT) != 0 ||
        (info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_DIRECTORY) == 0) {
     throw new IOException("Directory failed reparse-point verification: " + normalized);
    }
    string finalPath = Win32PathHelper.FinalPathFromHandle(
     handle,
     false,
     msg => new IOException(msg),
     "GetFinalPathNameByHandleW failed: " + normalized,
     "UNC runtime paths are rejected: ",
     null);
    if (!string.IsNullOrEmpty(requiredRoot)) {
     if (!Win32PathHelper.IsWithinRoot(requiredRoot, finalPath, true)) {
      throw new IOException("Path escaped verified runtime root: " + finalPath);
     }
    }
    if (requireAdminOnlyAcl) {
     VerifyAdminOnlyHandleAcl(handle, finalPath);
    }
    return finalPath;
   } finally {
    Win32PathHelper.CloseHandle(handle);
   }
  }
 }

 public sealed class PinnedDirectory : IDisposable {
  private IntPtr _handle;
  public string CanonicalPath { get; private set; }

  internal PinnedDirectory(IntPtr handle, string canonicalPath) {
   _handle = handle;
   CanonicalPath = canonicalPath;
  }

  public void VerifyStillConfined(string canonicalAllowedRoot) {
   if (_handle == IntPtr.Zero) throw new ObjectDisposedException("PinnedDirectory");
   CatalogConfinedWriter.VerifyPinnedHandle(_handle, CanonicalPath, canonicalAllowedRoot);
  }

  public void Dispose() {
   if (_handle != IntPtr.Zero) {
    CatalogConfinedWriter.CloseNativeHandle(_handle);
    _handle = IntPtr.Zero;
   }
  }
 }

 public static class CatalogConfinedWriter {
  internal static void CloseNativeHandle(IntPtr h) {
   if (h != IntPtr.Zero && h != Win32PathHelper.INVALID_HANDLE_VALUE) {
    Win32PathHelper.CloseHandle(h);
   }
  }

  private static string FinalPathFromHandle(IntPtr handle) {
   return Win32PathHelper.FinalPathFromHandle(
    handle,
    true,
    msg => new IOException(msg),
    "GetFinalPathNameByHandleW failed",
    "UNC path rejected: ",
    null);
  }

  private static Win32PathHelper.BY_HANDLE_FILE_INFORMATION VerifyConfinedFileHandle(
   IntPtr handle,
   string canonicalDir,
   string fullPath,
   string targetLabel) {
   Win32PathHelper.BY_HANDLE_FILE_INFORMATION info;
   if (!Win32PathHelper.GetFileInformationByHandle(handle, out info)) {
    throw new IOException("GetFileInformationByHandle failed: " + fullPath);
   }
   if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
    throw new IOException("Reparse point file rejected: " + fullPath);
   }
   if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_DIRECTORY) != 0) {
    throw new IOException("Directory target rejected: " + fullPath);
   }
   if (info.nNumberOfLinks > 1) {
    throw new IOException("Hard-linked file rejected: " + fullPath);
   }
   string finalPath = FinalPathFromHandle(handle);
   if (!Win32PathHelper.IsWithinRoot(canonicalDir, finalPath, false)) {
    throw new IOException(targetLabel + " escaped confined directory: " + finalPath);
   }
   string finalParent = Path.GetDirectoryName(finalPath);
   if (!string.Equals(finalParent, canonicalDir, StringComparison.OrdinalIgnoreCase)) {
    throw new IOException(targetLabel + " parent mismatch: " + finalPath);
   }
   return info;
  }

  public static string ResolveCanonicalRoot(string allowedRoot) {
   if (string.IsNullOrWhiteSpace(allowedRoot)) return string.Empty;
   string lexRoot = Win32PathHelper.CanonicalizeLexical(allowedRoot);
   Win32PathHelper.AssertNoReparseAncestors(lexRoot, true);
   IntPtr h = Win32PathHelper.CreateFileW(
    lexRoot,
    Win32PathHelper.FILE_READ_ATTRIBUTES,
    Win32PathHelper.FILE_SHARE_READ | Win32PathHelper.FILE_SHARE_WRITE,
    IntPtr.Zero,
    Win32PathHelper.OPEN_EXISTING,
    Win32PathHelper.FILE_FLAG_BACKUP_SEMANTICS | Win32PathHelper.FILE_FLAG_OPEN_REPARSE_POINT,
    IntPtr.Zero);
   if (h == Win32PathHelper.INVALID_HANDLE_VALUE) throw new IOException("AllowedRoot cannot be opened: " + lexRoot);
   try {
    Win32PathHelper.BY_HANDLE_FILE_INFORMATION info;
    if (!Win32PathHelper.GetFileInformationByHandle(h, out info)) throw new IOException("GetFileInformationByHandle failed for AllowedRoot");
    if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Reparse point rejected on AllowedRoot");
    if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("AllowedRoot is not a directory");
    return FinalPathFromHandle(h);
   } finally {
    Win32PathHelper.CloseHandle(h);
   }
  }

  internal static void VerifyPinnedHandle(IntPtr handle, string expectedCanonicalPath, string canonicalAllowedRoot) {
   Win32PathHelper.BY_HANDLE_FILE_INFORMATION info;
   if (!Win32PathHelper.GetFileInformationByHandle(handle, out info)) throw new IOException("Pinned directory handle invalid");
   if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Pinned directory became reparse point");
   if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("Pinned handle is not a directory");
   string livePath = FinalPathFromHandle(handle);
   if (!string.Equals(livePath, expectedCanonicalPath, StringComparison.OrdinalIgnoreCase)) {
    throw new IOException("Pinned directory path drifted: " + livePath);
   }
   if (!string.IsNullOrEmpty(canonicalAllowedRoot) && !Win32PathHelper.IsWithinRoot(canonicalAllowedRoot, livePath, false)) {
    throw new IOException("Pinned directory escaped AllowedRoot: " + livePath);
   }
   IntPtr liveHandle = Win32PathHelper.CreateFileW(
    expectedCanonicalPath,
    Win32PathHelper.FILE_READ_ATTRIBUTES,
    Win32PathHelper.FILE_SHARE_READ | Win32PathHelper.FILE_SHARE_WRITE | Win32PathHelper.FILE_SHARE_DELETE,
    IntPtr.Zero,
    Win32PathHelper.OPEN_EXISTING,
    Win32PathHelper.FILE_FLAG_BACKUP_SEMANTICS | Win32PathHelper.FILE_FLAG_OPEN_REPARSE_POINT,
    IntPtr.Zero);
   if (liveHandle == Win32PathHelper.INVALID_HANDLE_VALUE) throw new IOException("Pinned directory disappeared: " + expectedCanonicalPath);
   try {
    Win32PathHelper.BY_HANDLE_FILE_INFORMATION liveInfo;
    if (!Win32PathHelper.GetFileInformationByHandle(liveHandle, out liveInfo)) throw new IOException("GetFileInformationByHandle failed for live directory");
    if ((liveInfo.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Live directory became reparse point");
    if ((liveInfo.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("Live path is no longer a directory");
    if (liveInfo.dwVolumeSerialNumber != info.dwVolumeSerialNumber ||
        liveInfo.nFileIndexHigh != info.nFileIndexHigh ||
        liveInfo.nFileIndexLow != info.nFileIndexLow) {
     throw new IOException("Pinned directory identity mismatch: " + expectedCanonicalPath);
    }
   } finally {
    Win32PathHelper.CloseHandle(liveHandle);
   }
  }

  public static PinnedDirectory PinConfinedDirectory(string destination, string allowedRoot) {
   string lexDest = Win32PathHelper.CanonicalizeLexical(destination);
   if (lexDest.Length <= 3) throw new IOException("Drive root destination rejected: " + lexDest);

   string canonicalRoot = string.Empty;
   if (!string.IsNullOrWhiteSpace(allowedRoot)) {
    canonicalRoot = ResolveCanonicalRoot(allowedRoot);
    string lexRoot = Win32PathHelper.CanonicalizeLexical(allowedRoot);
    if (!Win32PathHelper.IsWithinRoot(lexRoot, lexDest, false) && !Win32PathHelper.IsWithinRoot(canonicalRoot, lexDest, false)) {
     throw new IOException("Destination outside AllowedRoot: " + lexDest);
    }
   }

   Win32PathHelper.AssertNoReparseAncestors(lexDest, true);

   // Step-by-step directory creation without traversing reparse points.
   int pos = 3;
   while (pos <= lexDest.Length) {
    int nextSep = lexDest.IndexOf('\\', pos);
    if (nextSep < 0) nextSep = lexDest.Length;
    string prefix = lexDest.Substring(0, nextSep);
    uint attrs = Win32PathHelper.GetFileAttributesW(prefix);
    if (attrs == Win32PathHelper.INVALID_FILE_ATTRIBUTES) {
     if (!Win32PathHelper.CreateDirectoryW(prefix, IntPtr.Zero)) {
      int err = Marshal.GetLastWin32Error();
      if (err != Win32PathHelper.ERROR_ALREADY_EXISTS) {
       throw new IOException("CreateDirectoryW failed (" + err + "): " + prefix);
      }
     }
     attrs = Win32PathHelper.GetFileAttributesW(prefix);
     if (attrs == Win32PathHelper.INVALID_FILE_ATTRIBUTES) throw new IOException("Failed to verify created directory: " + prefix);
    }
    if ((attrs & Win32PathHelper.FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Reparse point rejected: " + prefix);
    if ((attrs & Win32PathHelper.FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("Expected directory: " + prefix);
    if (nextSep == lexDest.Length) break;
    pos = nextSep + 1;
   }

   // Pin directory handle with FILE_LIST_DIRECTORY and WITHOUT FILE_SHARE_DELETE
   // so NTFS enforces share-mode exclusion against delete/rename swaps.
   IntPtr h = Win32PathHelper.CreateFileW(
    lexDest,
    Win32PathHelper.FILE_LIST_DIRECTORY | Win32PathHelper.FILE_READ_ATTRIBUTES,
    Win32PathHelper.FILE_SHARE_READ | Win32PathHelper.FILE_SHARE_WRITE,
    IntPtr.Zero,
    Win32PathHelper.OPEN_EXISTING,
    Win32PathHelper.FILE_FLAG_BACKUP_SEMANTICS | Win32PathHelper.FILE_FLAG_OPEN_REPARSE_POINT,
    IntPtr.Zero);
   if (h == Win32PathHelper.INVALID_HANDLE_VALUE) throw new IOException("Failed to pin destination directory: " + lexDest);
   try {
    Win32PathHelper.BY_HANDLE_FILE_INFORMATION info;
    if (!Win32PathHelper.GetFileInformationByHandle(h, out info)) throw new IOException("GetFileInformationByHandle failed: " + lexDest);
    if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Reparse point rejected: " + lexDest);
    if ((info.dwFileAttributes & Win32PathHelper.FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("Expected directory: " + lexDest);
    string finalDest = FinalPathFromHandle(h);
    if (finalDest.Length <= 3) throw new IOException("Drive root destination rejected: " + finalDest);
    if (!string.IsNullOrEmpty(canonicalRoot) && !Win32PathHelper.IsWithinRoot(canonicalRoot, finalDest, false)) {
     throw new IOException("Destination escaped AllowedRoot: " + finalDest);
    }
    return new PinnedDirectory(h, finalDest);
   } catch {
    Win32PathHelper.CloseHandle(h);
    throw;
   }
  }

  public static string ValidateSingleFileName(string fileName) {
   if (string.IsNullOrWhiteSpace(fileName)) throw new IOException("Empty filename rejected");
   if (fileName == "." || fileName == "..") throw new IOException("Traversal filename rejected");
   if (fileName.IndexOfAny(new[] { '\\', '/', ':', '\0' }) >= 0) {
    throw new IOException("Invalid filename rejected: " + fileName);
   }
   for (int i = 0; i < fileName.Length; i++) {
    if (fileName[i] < 0x20) throw new IOException("Control char in filename rejected");
   }
   return fileName;
  }

  public static FileStream OpenConfinedWriteStream(string canonicalDir, string fileName) {
   ValidateSingleFileName(fileName);
   string fullPath = Path.Combine(canonicalDir, fileName);
   IntPtr h = Win32PathHelper.CreateFileW(
    fullPath,
    Win32PathHelper.GENERIC_WRITE | Win32PathHelper.FILE_READ_ATTRIBUTES,
    0,
    IntPtr.Zero,
    Win32PathHelper.OPEN_ALWAYS,
    Win32PathHelper.FILE_ATTRIBUTE_NORMAL | Win32PathHelper.FILE_FLAG_OPEN_REPARSE_POINT,
    IntPtr.Zero);
   if (h == Win32PathHelper.INVALID_HANDLE_VALUE) {
    throw new IOException("Failed to open confined write target (" + Marshal.GetLastWin32Error() + "): " + fullPath);
   }
   try {
    VerifyConfinedFileHandle(h, canonicalDir, fullPath, "Write target");
    long ignored;
    if (!Win32PathHelper.SetFilePointerEx(h, 0, out ignored, Win32PathHelper.FILE_BEGIN) || !Win32PathHelper.SetEndOfFile(h)) {
     throw new IOException("Failed to truncate confined write target: " + fullPath);
    }
    SafeFileHandle safe = new SafeFileHandle(h, true);
    return new FileStream(safe, FileAccess.Write);
   } catch {
    Win32PathHelper.CloseHandle(h);
    throw;
   }
  }

  public static void WriteAllBytesConfined(string canonicalDir, string fileName, byte[] data) {
   using (FileStream fs = OpenConfinedWriteStream(canonicalDir, fileName)) {
    if (data != null && data.Length > 0) {
     fs.Write(data, 0, data.Length);
    }
    fs.Flush();
   }
  }

  public static void WriteAllTextConfined(string canonicalDir, string fileName, string text) {
   byte[] bytes = new UTF8Encoding(false).GetBytes(text ?? string.Empty);
   WriteAllBytesConfined(canonicalDir, fileName, bytes);
  }

  public static bool ExistsNoFollow(string canonicalDir, string fileName) {
   ValidateSingleFileName(fileName);
   string fullPath = Path.Combine(canonicalDir, fileName);
   uint attrs = Win32PathHelper.GetFileAttributesW(fullPath);
   if (attrs != Win32PathHelper.INVALID_FILE_ATTRIBUTES) {
    return true;
   }
   int err = Marshal.GetLastWin32Error();
   if (err == Win32PathHelper.ERROR_FILE_NOT_FOUND || err == Win32PathHelper.ERROR_PATH_NOT_FOUND) {
    return false;
   }
   throw new IOException("Unable to inspect file attributes (" + err + "): " + fullPath);
  }

  public static FileStream OpenConfinedReadStream(string canonicalDir, string fileName) {
   ValidateSingleFileName(fileName);
   string fullPath = Path.Combine(canonicalDir, fileName);
   IntPtr h = Win32PathHelper.CreateFileW(
    fullPath,
    Win32PathHelper.GENERIC_READ,
    Win32PathHelper.FILE_SHARE_READ,
    IntPtr.Zero,
    Win32PathHelper.OPEN_EXISTING,
    Win32PathHelper.FILE_ATTRIBUTE_NORMAL | Win32PathHelper.FILE_FLAG_OPEN_REPARSE_POINT | Win32PathHelper.FILE_FLAG_BACKUP_SEMANTICS,
    IntPtr.Zero);
   if (h == Win32PathHelper.INVALID_HANDLE_VALUE) {
    throw new IOException("Failed to open confined read target (" + Marshal.GetLastWin32Error() + "): " + fullPath);
   }
   try {
    VerifyConfinedFileHandle(h, canonicalDir, fullPath, "Read target");
    SafeFileHandle safe = new SafeFileHandle(h, true);
    return new FileStream(safe, FileAccess.Read);
   } catch {
    Win32PathHelper.CloseHandle(h);
    throw;
   }
  }

  public static long InspectConfinedHdf5File(string canonicalDir, string fileName) {
   using (FileStream fs = OpenConfinedReadStream(canonicalDir, fileName)) {
    long len = fs.Length;
    if (len < 1024) return -1;
    byte[] buf = new byte[8];
    int read = fs.Read(buf, 0, 8);
    if (read != 8) return -1;
    if (buf[0] != 0x89 || buf[1] != 0x48 || buf[2] != 0x44 || buf[3] != 0x46 ||
        buf[4] != 0x0D || buf[5] != 0x0A || buf[6] != 0x1A || buf[7] != 0x0A) {
     return -1;
    }
    return len;
   }
  }

  public static long GetConfinedFileLength(string canonicalDir, string fileName) {
   ValidateSingleFileName(fileName);
   string fullPath = Path.Combine(canonicalDir, fileName);
   IntPtr h = Win32PathHelper.CreateFileW(
    fullPath,
    Win32PathHelper.FILE_READ_ATTRIBUTES,
    Win32PathHelper.FILE_SHARE_READ | Win32PathHelper.FILE_SHARE_WRITE,
    IntPtr.Zero,
    Win32PathHelper.OPEN_EXISTING,
    Win32PathHelper.FILE_ATTRIBUTE_NORMAL | Win32PathHelper.FILE_FLAG_OPEN_REPARSE_POINT | Win32PathHelper.FILE_FLAG_BACKUP_SEMANTICS,
    IntPtr.Zero);
   if (h == Win32PathHelper.INVALID_HANDLE_VALUE) throw new IOException("Failed to verify confined file: " + fullPath);
   try {
    Win32PathHelper.BY_HANDLE_FILE_INFORMATION info = VerifyConfinedFileHandle(h, canonicalDir, fullPath, "File");
    return (((long)info.nFileSizeHigh) << 32) | (long)info.nFileSizeLow;
   } finally {
    Win32PathHelper.CloseHandle(h);
   }
  }

  public static void VerifyExistingRegularFileConfined(string canonicalDir, string fileName) {
   GetConfinedFileLength(canonicalDir, fileName);
  }

  public static void CommitPartFileConfined(string canonicalDir, string partFileName, string targetFileName) {
   VerifyExistingRegularFileConfined(canonicalDir, partFileName);
   string partPath = Path.Combine(canonicalDir, partFileName);
   string targetPath = Path.Combine(canonicalDir, ValidateSingleFileName(targetFileName));
   uint targetAttrs = Win32PathHelper.GetFileAttributesW(targetPath);
   if (targetAttrs != Win32PathHelper.INVALID_FILE_ATTRIBUTES) {
    VerifyExistingRegularFileConfined(canonicalDir, targetFileName);
   }
   if (!Win32PathHelper.MoveFileExW(partPath, targetPath, Win32PathHelper.MOVEFILE_REPLACE_EXISTING)) {
    throw new IOException("MoveFileExW failed (" + Marshal.GetLastWin32Error() + "): " + targetPath);
   }
  }

  public static void DeleteFileConfined(string canonicalDir, string fileName) {
   ValidateSingleFileName(fileName);
   string fullPath = Path.Combine(canonicalDir, fileName);
   uint attrs = Win32PathHelper.GetFileAttributesW(fullPath);
   if (attrs == Win32PathHelper.INVALID_FILE_ATTRIBUTES) return;
   VerifyExistingRegularFileConfined(canonicalDir, fileName);
   File.Delete(fullPath);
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
