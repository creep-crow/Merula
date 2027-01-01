# Modified by the Merula project, 2026-12-31. See MODIFICATIONS.md.
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('sonicom-chinese-east-asian-48k', 'sadie2-v2-2-human-48k', 'riec-east-asian-human-48k', 'hutubs-measured-44k')]
    [string]$PackId,
    [Parameter(Mandatory = $true)]
    [string]$Destination,
    [Parameter(Mandatory = $true)]
    [string]$StatusFile,
    [string]$CancelFile = '',
    [string]$AllowedRoot = '',
    [int]$MaxConcurrency = 6,
    [string]$BaseUrl = '',
    [int]$RetryBaseDelayMs = 2000,
    [string]$MetricsFile = ''
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
[Net.ServicePointManager]::DefaultConnectionLimit = [Math]::Max([Net.ServicePointManager]::DefaultConnectionLimit, 16)
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

if (-not ('Merula.CatalogConfinedWriter' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace Merula {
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
        private const uint GENERIC_READ = 0x80000000;
        private const uint GENERIC_WRITE = 0x40000000;
        private const uint FILE_LIST_DIRECTORY = 0x0001;
        private const uint FILE_READ_ATTRIBUTES = 0x0080;
        private const uint FILE_SHARE_READ = 0x00000001;
        private const uint FILE_SHARE_WRITE = 0x00000002;
        private const uint FILE_SHARE_DELETE = 0x00000004;
        private const uint OPEN_EXISTING = 3;
        private const uint OPEN_ALWAYS = 4;
        private const uint FILE_ATTRIBUTE_DIRECTORY = 0x00000010;
        private const uint FILE_ATTRIBUTE_NORMAL = 0x00000080;
        private const uint FILE_ATTRIBUTE_REPARSE_POINT = 0x00000400;
        private const uint INVALID_FILE_ATTRIBUTES = 0xFFFFFFFF;
        private const uint FILE_FLAG_OPEN_REPARSE_POINT = 0x00200000;
        private const uint FILE_FLAG_BACKUP_SEMANTICS = 0x02000000;
        private const uint MOVEFILE_REPLACE_EXISTING = 0x00000001;
        private const uint FILE_BEGIN = 0;
        private const int ERROR_FILE_NOT_FOUND = 2;
        private const int ERROR_PATH_NOT_FOUND = 3;
        private const int ERROR_ALREADY_EXISTS = 183;
        private static readonly IntPtr INVALID_HANDLE_VALUE = new IntPtr(-1);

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

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern uint GetFileAttributesW(string lpFileName);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool CreateDirectoryW(string lpPathName, IntPtr lpSecurityAttributes);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern IntPtr CreateFileW(
            string lpFileName,
            uint dwDesiredAccess,
            uint dwShareMode,
            IntPtr lpSecurityAttributes,
            uint dwCreationDisposition,
            uint dwFlagsAndAttributes,
            IntPtr hTemplateFile);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GetFileInformationByHandle(IntPtr hFile, out BY_HANDLE_FILE_INFORMATION lpFileInformation);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern uint GetFinalPathNameByHandleW(IntPtr hFile, StringBuilder lpszFilePath, uint cchFilePath, uint dwFlags);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool SetFilePointerEx(IntPtr hFile, long liDistanceToMove, out long lpNewFilePointer, uint dwMoveMethod);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool SetEndOfFile(IntPtr hFile);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool MoveFileExW(string lpExistingFileName, string lpNewFileName, uint dwFlags);

        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool CloseHandle(IntPtr hObject);

        internal static void CloseNativeHandle(IntPtr h) {
            if (h != IntPtr.Zero && h != INVALID_HANDLE_VALUE) {
                CloseHandle(h);
            }
        }

        private static bool IsSafeDrivePath(string path) {
            if (string.IsNullOrWhiteSpace(path) || path.Length < 3 || path.Length > 1024) return false;
            if (path.IndexOf('\0') >= 0) return false;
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

        private static string CanonicalizeLexical(string path) {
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

        private static bool IsStrictlyWithinRoot(string canonicalRoot, string canonicalCandidate) {
            if (string.IsNullOrEmpty(canonicalRoot) || string.IsNullOrEmpty(canonicalCandidate)) return false;
            if (canonicalCandidate.Length <= canonicalRoot.Length) return false;
            if (!canonicalCandidate.StartsWith(canonicalRoot, StringComparison.OrdinalIgnoreCase)) return false;
            if (canonicalRoot.EndsWith("\\", StringComparison.Ordinal)) return true;
            return canonicalCandidate[canonicalRoot.Length] == '\\';
        }

        private static string FinalPathFromHandle(IntPtr handle) {
            StringBuilder sb = new StringBuilder(4096);
            uint len = GetFinalPathNameByHandleW(handle, sb, (uint)sb.Capacity, 0);
            if (len == 0 || len >= sb.Capacity) throw new IOException("GetFinalPathNameByHandleW failed");
            string raw = sb.ToString();
            if (raw.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase)) {
                throw new IOException("UNC path rejected: " + raw);
            }
            if (raw.StartsWith(@"\\?\", StringComparison.Ordinal)) {
                raw = raw.Substring(4);
            }
            return CanonicalizeLexical(raw);
        }

        private static void AssertNoReparseAncestors(string canonicalPath) {
            string probe = canonicalPath;
            while (!string.IsNullOrEmpty(probe) && probe.Length > 3) {
                uint attrs = GetFileAttributesW(probe);
                if (attrs != INVALID_FILE_ATTRIBUTES) {
                    if ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
                        throw new IOException("Reparse point rejected in path: " + probe);
                    }
                } else {
                    int err = Marshal.GetLastWin32Error();
                    if (err != ERROR_FILE_NOT_FOUND && err != ERROR_PATH_NOT_FOUND) {
                        throw new IOException("Unable to inspect path attributes: " + probe);
                    }
                }
                int idx = probe.LastIndexOf('\\');
                if (idx <= 2) break;
                probe = probe.Substring(0, idx);
            }
        }

        public static string ResolveCanonicalRoot(string allowedRoot) {
            if (string.IsNullOrWhiteSpace(allowedRoot)) return string.Empty;
            string lexRoot = CanonicalizeLexical(allowedRoot);
            AssertNoReparseAncestors(lexRoot);
            IntPtr h = CreateFileW(
                lexRoot,
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                IntPtr.Zero,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                IntPtr.Zero);
            if (h == INVALID_HANDLE_VALUE) throw new IOException("AllowedRoot cannot be opened: " + lexRoot);
            try {
                BY_HANDLE_FILE_INFORMATION info;
                if (!GetFileInformationByHandle(h, out info)) throw new IOException("GetFileInformationByHandle failed for AllowedRoot");
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Reparse point rejected on AllowedRoot");
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("AllowedRoot is not a directory");
                return FinalPathFromHandle(h);
            } finally {
                CloseHandle(h);
            }
        }

        internal static void VerifyPinnedHandle(IntPtr handle, string expectedCanonicalPath, string canonicalAllowedRoot) {
            BY_HANDLE_FILE_INFORMATION info;
            if (!GetFileInformationByHandle(handle, out info)) throw new IOException("Pinned directory handle invalid");
            if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Pinned directory became reparse point");
            if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("Pinned handle is not a directory");
            string livePath = FinalPathFromHandle(handle);
            if (!string.Equals(livePath, expectedCanonicalPath, StringComparison.OrdinalIgnoreCase)) {
                throw new IOException("Pinned directory path drifted: " + livePath);
            }
            if (!string.IsNullOrEmpty(canonicalAllowedRoot) && !IsStrictlyWithinRoot(canonicalAllowedRoot, livePath)) {
                throw new IOException("Pinned directory escaped AllowedRoot: " + livePath);
            }
            IntPtr liveHandle = CreateFileW(
                expectedCanonicalPath,
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                IntPtr.Zero,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                IntPtr.Zero);
            if (liveHandle == INVALID_HANDLE_VALUE) throw new IOException("Pinned directory disappeared: " + expectedCanonicalPath);
            try {
                BY_HANDLE_FILE_INFORMATION liveInfo;
                if (!GetFileInformationByHandle(liveHandle, out liveInfo)) throw new IOException("GetFileInformationByHandle failed for live directory");
                if ((liveInfo.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Live directory became reparse point");
                if ((liveInfo.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("Live path is no longer a directory");
                if (liveInfo.dwVolumeSerialNumber != info.dwVolumeSerialNumber ||
                    liveInfo.nFileIndexHigh != info.nFileIndexHigh ||
                    liveInfo.nFileIndexLow != info.nFileIndexLow) {
                    throw new IOException("Pinned directory identity mismatch: " + expectedCanonicalPath);
                }
            } finally {
                CloseHandle(liveHandle);
            }
        }

        public static PinnedDirectory PinConfinedDirectory(string destination, string allowedRoot) {
            string lexDest = CanonicalizeLexical(destination);
            if (lexDest.Length <= 3) throw new IOException("Drive root destination rejected: " + lexDest);

            string canonicalRoot = string.Empty;
            if (!string.IsNullOrWhiteSpace(allowedRoot)) {
                canonicalRoot = ResolveCanonicalRoot(allowedRoot);
                string lexRoot = CanonicalizeLexical(allowedRoot);
                if (!IsStrictlyWithinRoot(lexRoot, lexDest) && !IsStrictlyWithinRoot(canonicalRoot, lexDest)) {
                    throw new IOException("Destination outside AllowedRoot: " + lexDest);
                }
            }

            AssertNoReparseAncestors(lexDest);

            // Step-by-step directory creation without traversing reparse points.
            int pos = 3;
            while (pos <= lexDest.Length) {
                int nextSep = lexDest.IndexOf('\\', pos);
                if (nextSep < 0) nextSep = lexDest.Length;
                string prefix = lexDest.Substring(0, nextSep);
                uint attrs = GetFileAttributesW(prefix);
                if (attrs == INVALID_FILE_ATTRIBUTES) {
                    if (!CreateDirectoryW(prefix, IntPtr.Zero)) {
                        int err = Marshal.GetLastWin32Error();
                        if (err != ERROR_ALREADY_EXISTS) {
                            throw new IOException("CreateDirectoryW failed (" + err + "): " + prefix);
                        }
                    }
                    attrs = GetFileAttributesW(prefix);
                    if (attrs == INVALID_FILE_ATTRIBUTES) throw new IOException("Failed to verify created directory: " + prefix);
                }
                if ((attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Reparse point rejected: " + prefix);
                if ((attrs & FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("Expected directory: " + prefix);
                if (nextSep == lexDest.Length) break;
                pos = nextSep + 1;
            }

            // Pin directory handle with FILE_LIST_DIRECTORY and WITHOUT FILE_SHARE_DELETE
            // so NTFS enforces share-mode exclusion against delete/rename swaps.
            IntPtr h = CreateFileW(
                lexDest,
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                IntPtr.Zero,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                IntPtr.Zero);
            if (h == INVALID_HANDLE_VALUE) throw new IOException("Failed to pin destination directory: " + lexDest);
            try {
                BY_HANDLE_FILE_INFORMATION info;
                if (!GetFileInformationByHandle(h, out info)) throw new IOException("GetFileInformationByHandle failed: " + lexDest);
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Reparse point rejected: " + lexDest);
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0) throw new IOException("Expected directory: " + lexDest);
                string finalDest = FinalPathFromHandle(h);
                if (finalDest.Length <= 3) throw new IOException("Drive root destination rejected: " + finalDest);
                if (!string.IsNullOrEmpty(canonicalRoot) && !IsStrictlyWithinRoot(canonicalRoot, finalDest)) {
                    throw new IOException("Destination escaped AllowedRoot: " + finalDest);
                }
                return new PinnedDirectory(h, finalDest);
            } catch {
                CloseHandle(h);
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
            IntPtr h = CreateFileW(
                fullPath,
                GENERIC_WRITE | FILE_READ_ATTRIBUTES,
                0,
                IntPtr.Zero,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                IntPtr.Zero);
            if (h == INVALID_HANDLE_VALUE) {
                throw new IOException("Failed to open confined write target (" + Marshal.GetLastWin32Error() + "): " + fullPath);
            }
            try {
                BY_HANDLE_FILE_INFORMATION info;
                if (!GetFileInformationByHandle(h, out info)) throw new IOException("GetFileInformationByHandle failed: " + fullPath);
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Reparse point file rejected: " + fullPath);
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) throw new IOException("Directory target rejected: " + fullPath);
                if (info.nNumberOfLinks > 1) throw new IOException("Hard-linked file rejected: " + fullPath);

                string finalPath = FinalPathFromHandle(h);
                if (!IsStrictlyWithinRoot(canonicalDir, finalPath)) {
                    throw new IOException("Write target escaped confined directory: " + finalPath);
                }
                string finalParent = Path.GetDirectoryName(finalPath);
                if (!string.Equals(finalParent, canonicalDir, StringComparison.OrdinalIgnoreCase)) {
                    throw new IOException("Write target parent mismatch: " + finalPath);
                }

                long ignored;
                if (!SetFilePointerEx(h, 0, out ignored, FILE_BEGIN) || !SetEndOfFile(h)) {
                    throw new IOException("Failed to truncate confined write target: " + fullPath);
                }
                SafeFileHandle safe = new SafeFileHandle(h, true);
                return new FileStream(safe, FileAccess.Write);
            } catch {
                CloseHandle(h);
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
            uint attrs = GetFileAttributesW(fullPath);
            if (attrs != INVALID_FILE_ATTRIBUTES) {
                return true;
            }
            int err = Marshal.GetLastWin32Error();
            if (err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND) {
                return false;
            }
            throw new IOException("Unable to inspect file attributes (" + err + "): " + fullPath);
        }

        public static FileStream OpenConfinedReadStream(string canonicalDir, string fileName) {
            ValidateSingleFileName(fileName);
            string fullPath = Path.Combine(canonicalDir, fileName);
            IntPtr h = CreateFileW(
                fullPath,
                GENERIC_READ,
                FILE_SHARE_READ,
                IntPtr.Zero,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                IntPtr.Zero);
            if (h == INVALID_HANDLE_VALUE) {
                throw new IOException("Failed to open confined read target (" + Marshal.GetLastWin32Error() + "): " + fullPath);
            }
            try {
                BY_HANDLE_FILE_INFORMATION info;
                if (!GetFileInformationByHandle(h, out info)) throw new IOException("GetFileInformationByHandle failed: " + fullPath);
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Reparse point file rejected: " + fullPath);
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) throw new IOException("Directory target rejected: " + fullPath);
                if (info.nNumberOfLinks > 1) throw new IOException("Hard-linked file rejected: " + fullPath);

                string finalPath = FinalPathFromHandle(h);
                if (!IsStrictlyWithinRoot(canonicalDir, finalPath)) {
                    throw new IOException("Read target escaped confined directory: " + finalPath);
                }
                string finalParent = Path.GetDirectoryName(finalPath);
                if (!string.Equals(finalParent, canonicalDir, StringComparison.OrdinalIgnoreCase)) {
                    throw new IOException("Read target parent mismatch: " + finalPath);
                }

                SafeFileHandle safe = new SafeFileHandle(h, true);
                return new FileStream(safe, FileAccess.Read);
            } catch {
                CloseHandle(h);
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
            IntPtr h = CreateFileW(
                fullPath,
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                IntPtr.Zero,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                IntPtr.Zero);
            if (h == INVALID_HANDLE_VALUE) throw new IOException("Failed to verify confined file: " + fullPath);
            try {
                BY_HANDLE_FILE_INFORMATION info;
                if (!GetFileInformationByHandle(h, out info)) throw new IOException("GetFileInformationByHandle failed: " + fullPath);
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) throw new IOException("Reparse point file rejected: " + fullPath);
                if ((info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) throw new IOException("Directory target rejected: " + fullPath);
                if (info.nNumberOfLinks > 1) throw new IOException("Hard-linked file rejected: " + fullPath);
                string finalPath = FinalPathFromHandle(h);
                if (!IsStrictlyWithinRoot(canonicalDir, finalPath)) throw new IOException("File escaped confined directory: " + finalPath);
                string finalParent = Path.GetDirectoryName(finalPath);
                if (!string.Equals(finalParent, canonicalDir, StringComparison.OrdinalIgnoreCase)) {
                    throw new IOException("File parent mismatch: " + finalPath);
                }
                return (((long)info.nFileSizeHigh) << 32) | (long)info.nFileSizeLow;
            } finally {
                CloseHandle(h);
            }
        }

        public static void VerifyExistingRegularFileConfined(string canonicalDir, string fileName) {
            GetConfinedFileLength(canonicalDir, fileName);
        }

        public static void CommitPartFileConfined(string canonicalDir, string partFileName, string targetFileName) {
            VerifyExistingRegularFileConfined(canonicalDir, partFileName);
            string partPath = Path.Combine(canonicalDir, partFileName);
            string targetPath = Path.Combine(canonicalDir, ValidateSingleFileName(targetFileName));
            uint targetAttrs = GetFileAttributesW(targetPath);
            if (targetAttrs != INVALID_FILE_ATTRIBUTES) {
                VerifyExistingRegularFileConfined(canonicalDir, targetFileName);
            }
            if (!MoveFileExW(partPath, targetPath, MOVEFILE_REPLACE_EXISTING)) {
                throw new IOException("MoveFileExW failed (" + Marshal.GetLastWin32Error() + "): " + targetPath);
            }
        }

        public static void DeleteFileConfined(string canonicalDir, string fileName) {
            ValidateSingleFileName(fileName);
            string fullPath = Path.Combine(canonicalDir, fileName);
            uint attrs = GetFileAttributesW(fullPath);
            if (attrs == INVALID_FILE_ATTRIBUTES) return;
            VerifyExistingRegularFileConfined(canonicalDir, fileName);
            File.Delete(fullPath);
        }
    }
}
'@
}

$script:CanonicalAllowedRoot = if ($AllowedRoot) { [Merula.CatalogConfinedWriter]::ResolveCanonicalRoot($AllowedRoot) } else { '' }
$script:PinnedStatusDir = $null
$script:StatusFileName = [System.IO.Path]::GetFileName($StatusFile)
$statusParentDir = Split-Path -Parent $StatusFile
if ($statusParentDir) {
    $script:PinnedStatusDir = [Merula.CatalogConfinedWriter]::PinConfinedDirectory($statusParentDir, $AllowedRoot)
}
$script:PinnedDest = $null
$MaxConcurrency = [Math]::Min(12, [Math]::Max(1, $MaxConcurrency))
$RetryBaseDelayMs = [Math]::Max(0, $RetryBaseDelayMs)
$NormalizedBaseUrl = if ($BaseUrl) { $BaseUrl.TrimEnd('/') } else { '' }

$Hdf5Magic = [byte[]](0x89, 0x48, 0x44, 0x46, 0x0D, 0x0A, 0x1A, 0x0A)
$UserAgent = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) MerulaSofaCatalog/1.0'

$script:StatusWriteCount = 0
$script:StatusThrottleMs = 500
$script:LastStatusStopwatch = $null
$script:RunStopwatch = [System.Diagnostics.Stopwatch]::StartNew()

function Test-Cancelled {
    param(
        [hashtable]$SharedState = $null
    )
    if ($SharedState -and $SharedState.Cancelled) { return $true }
    if ($CancelFile -ne '' -and (Test-Path -LiteralPath $CancelFile)) {
        if ($SharedState) { $SharedState.Cancelled = $true }
        return $true
    }
    return $false
}

function Write-StatusJson {
    param(
        [string]$Status,
        [int]$Completed,
        [int]$Total,
        [string]$CurrentFile,
        [long]$DownloadedBytes,
        [string]$ErrorMessage = '',
        [switch]$Force
    )
    if (-not $Force -and $null -ne $script:LastStatusStopwatch -and $script:LastStatusStopwatch.ElapsedMilliseconds -lt $script:StatusThrottleMs) {
        return
    }
    $payload = [ordered]@{
        packId          = $PackId
        status          = $Status
        completed       = $Completed
        total           = $Total
        currentFile     = $CurrentFile
        downloadedBytes = $DownloadedBytes
        destination     = $Destination
        error           = if ($ErrorMessage) { $ErrorMessage } else { $null }
    }
    $json = $payload | ConvertTo-Json -Compress -Depth 4
    if ($script:PinnedStatusDir) {
        $script:PinnedStatusDir.VerifyStillConfined($script:CanonicalAllowedRoot)
        $tmpName = "$($script:StatusFileName).tmp.$PID"
        [Merula.CatalogConfinedWriter]::WriteAllTextConfined($script:PinnedStatusDir.CanonicalPath, $tmpName, $json)
        [Merula.CatalogConfinedWriter]::CommitPartFileConfined($script:PinnedStatusDir.CanonicalPath, $tmpName, $script:StatusFileName)
    }
    $script:StatusWriteCount++
    if ($null -eq $script:LastStatusStopwatch) {
        $script:LastStatusStopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    } else {
        $script:LastStatusStopwatch.Restart()
    }
}

function Write-MetricsJson {
    param([int]$ExitCode)
    if (-not $MetricsFile) { return }
    try {
        $metricsDir = Split-Path -Parent $MetricsFile
        if ($metricsDir -and -not (Test-Path -LiteralPath $metricsDir)) {
            New-Item -ItemType Directory -Force -Path $metricsDir | Out-Null
        }
        $metrics = [ordered]@{
            packId           = $PackId
            maxConcurrency   = $MaxConcurrency
            statusWriteCount = $script:StatusWriteCount
            elapsedMs        = [long]$script:RunStopwatch.ElapsedMilliseconds
            exitCode         = $ExitCode
        }
        $json = $metrics | ConvertTo-Json -Compress -Depth 4
        [System.IO.File]::WriteAllText($MetricsFile, $json, [System.Text.UTF8Encoding]::new($false))
    } catch {
        # Best-effort test metrics write; never mask primary exit status.
    }
}

function Test-Hdf5Bytes {
    param([byte[]]$Bytes)
    if (-not $Bytes -or $Bytes.Length -lt 1024) { return $false }
    for ($i = 0; $i -lt 8; $i++) {
        if ($Bytes[$i] -ne $Hdf5Magic[$i]) { return $false }
    }
    return $true
}

function Invoke-DownloadFile {
    param(
        [string]$Url,
        [string]$FileName,
        [bool]$VerifyHdf5 = $true,
        [hashtable]$SharedState = $null,
        [string]$TargetDir = $Destination,
        [object]$PinnedDir = $script:PinnedDest,
        [string]$AllowedRootPath = $script:CanonicalAllowedRoot
    )
    $safeName = [Merula.CatalogConfinedWriter]::ValidateSingleFileName($FileName)
    $PinnedDir.VerifyStillConfined($AllowedRootPath)
    $targetPath = Join-Path $TargetDir $safeName
    if ([Merula.CatalogConfinedWriter]::ExistsNoFollow($TargetDir, $safeName)) {
        if ($VerifyHdf5) {
            $existingLen = [Merula.CatalogConfinedWriter]::InspectConfinedHdf5File($TargetDir, $safeName)
            if ($existingLen -ge 1024) {
                return $existingLen
            }
        } else {
            [Merula.CatalogConfinedWriter]::VerifyExistingRegularFileConfined($TargetDir, $safeName)
        }
    }
    $partName = "$safeName.part"
    [Merula.CatalogConfinedWriter]::DeleteFileConfined($TargetDir, $partName)
    $lastError = $null
    $cancelWatch = [System.Diagnostics.Stopwatch]::StartNew()
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        if ($SharedState -and $SharedState.Cancelled) { throw 'CANCELLED' }
        if ($CancelFile -ne '' -and (Test-Path -LiteralPath $CancelFile)) {
            if ($SharedState) { $SharedState.Cancelled = $true }
            throw 'CANCELLED'
        }
        $reqKey = $null
        $req = $null
        try {
            $PinnedDir.VerifyStillConfined($AllowedRootPath)
            $req = [System.Net.HttpWebRequest]::Create($Url)
            $req.UserAgent = $UserAgent
            $req.Timeout = 60000
            $req.ReadWriteTimeout = 60000
            $req.AllowAutoRedirect = $true
            if ($SharedState -and $SharedState.ActiveRequests) {
                $reqKey = [Guid]::NewGuid().ToString('N')
                [void]$SharedState.ActiveRequests.TryAdd($reqKey, $req)
                if ($SharedState.Cancelled) {
                    try { $req.Abort() } catch {}
                    throw 'CANCELLED'
                }
            }
            $resp = $req.GetResponse()
            try {
                $inStream = $resp.GetResponseStream()
                $outStream = [Merula.CatalogConfinedWriter]::OpenConfinedWriteStream($TargetDir, $partName)
                try {
                    $buffer = New-Object byte[] 131072
                    $totalRead = [long]0
                    while (($n = $inStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                        if ($SharedState -and $SharedState.Cancelled) { throw 'CANCELLED' }
                        if ($CancelFile -ne '' -and $cancelWatch.ElapsedMilliseconds -ge 250) {
                            $cancelWatch.Restart()
                            if (Test-Path -LiteralPath $CancelFile) {
                                if ($SharedState) { $SharedState.Cancelled = $true }
                                throw 'CANCELLED'
                            }
                        }
                        $outStream.Write($buffer, 0, $n)
                        $totalRead += $n
                    }
                } finally {
                    $outStream.Dispose()
                    $inStream.Dispose()
                }
            } finally {
                $resp.Dispose()
            }
            if ($SharedState -and $SharedState.Cancelled) { throw 'CANCELLED' }
            if ($VerifyHdf5 -and ([Merula.CatalogConfinedWriter]::InspectConfinedHdf5File($TargetDir, $partName) -lt 1024)) {
                throw "Downloaded file failed HDF5 header verification: $targetPath"
            }
            $PinnedDir.VerifyStillConfined($AllowedRootPath)
            [Merula.CatalogConfinedWriter]::CommitPartFileConfined($TargetDir, $partName, $safeName)
            return [Merula.CatalogConfinedWriter]::GetConfinedFileLength($TargetDir, $safeName)
        } catch {
            try { [Merula.CatalogConfinedWriter]::DeleteFileConfined($TargetDir, $partName) } catch {}
            if ($_.Exception.Message -eq 'CANCELLED' -or ($SharedState -and $SharedState.Cancelled)) {
                throw 'CANCELLED'
            }
            if ($CancelFile -ne '' -and (Test-Path -LiteralPath $CancelFile)) {
                if ($SharedState) { $SharedState.Cancelled = $true }
                throw 'CANCELLED'
            }
            $lastError = $_.Exception.Message
            if ($attempt -lt 3) {
                $delayMs = [int]($RetryBaseDelayMs * [Math]::Pow(2, $attempt - 1))
                $slept = 0
                while ($slept -lt $delayMs) {
                    if ($SharedState -and $SharedState.Cancelled) { throw 'CANCELLED' }
                    if ($CancelFile -ne '' -and (Test-Path -LiteralPath $CancelFile)) {
                        if ($SharedState) { $SharedState.Cancelled = $true }
                        throw 'CANCELLED'
                    }
                    $slice = [Math]::Min(100, $delayMs - $slept)
                    Start-Sleep -Milliseconds $slice
                    $slept += $slice
                }
            }
        } finally {
            if ($reqKey -and $SharedState -and $SharedState.ActiveRequests) {
                $removed = $null
                [void]$SharedState.ActiveRequests.TryRemove($reqKey, [ref]$removed)
            }
        }
    }
    throw "Failed to download $Url ($lastError)"
}

function Invoke-DownloadText {
    param([string]$Url)
    $req = [System.Net.HttpWebRequest]::Create($Url)
    $req.UserAgent = $UserAgent
    $req.Timeout = 30000
    $req.ReadWriteTimeout = 30000
    $req.AllowAutoRedirect = $true
    $resp = $req.GetResponse()
    try {
        $reader = New-Object System.IO.StreamReader($resp.GetResponseStream(), [System.Text.Encoding]::UTF8, $true)
        try {
            return $reader.ReadToEnd()
        } finally {
            $reader.Dispose()
        }
    } finally {
        $resp.Dispose()
    }
}

function Remove-PartialDownloadArtifacts {
    param([string]$TargetDirectory)
    if (-not $TargetDirectory -or -not (Test-Path -LiteralPath $TargetDirectory)) { return }
    Get-ChildItem -LiteralPath $TargetDirectory -Filter '*.part' -File -ErrorAction SilentlyContinue | ForEach-Object {
        try { [Merula.CatalogConfinedWriter]::DeleteFileConfined($TargetDirectory, $_.Name) } catch {}
    }
    Get-ChildItem -LiteralPath $TargetDirectory -Filter '_H*_HRIR_SOFA.zip' -File -ErrorAction SilentlyContinue | ForEach-Object {
        try { [Merula.CatalogConfinedWriter]::DeleteFileConfined($TargetDirectory, $_.Name) } catch {}
    }
}

function Stop-ActiveRequests {
    param([hashtable]$SharedState)
    if (-not $SharedState -or -not $SharedState.ActiveRequests) { return }
    foreach ($activeReq in $SharedState.ActiveRequests.Values) {
        try {
            $activeReq.Abort()
        } catch {
        }
    }
}

function Invoke-ParallelDownloads {
    param(
        [Parameter(Mandatory = $true)]
        [object[]]$WorkItems,
        [int]$Total,
        [int]$InitialCompleted = 0,
        [long]$InitialDownloadedBytes = 0
    )

    $done = $InitialCompleted
    $downloadedBytes = $InitialDownloadedBytes

    if (-not $WorkItems -or $WorkItems.Count -eq 0) {
        return $downloadedBytes
    }

    $sharedState = [hashtable]::Synchronized(@{
        Cancelled            = $false
        ActiveRequests       = New-Object 'System.Collections.Concurrent.ConcurrentDictionary[string, object]'
        PinnedDest           = $script:PinnedDest
        CanonicalAllowedRoot = $script:CanonicalAllowedRoot
    })

    $iss = [System.Management.Automation.Runspaces.InitialSessionState]::CreateDefault()
    $iss.Commands.Add((New-Object System.Management.Automation.Runspaces.SessionStateFunctionEntry('Test-Hdf5Bytes', ${function:Test-Hdf5Bytes}.ToString())))
    $iss.Commands.Add((New-Object System.Management.Automation.Runspaces.SessionStateFunctionEntry('Invoke-DownloadFile', ${function:Invoke-DownloadFile}.ToString())))
    $iss.Variables.Add((New-Object System.Management.Automation.Runspaces.SessionStateVariableEntry('Hdf5Magic', $Hdf5Magic, '')))
    $iss.Variables.Add((New-Object System.Management.Automation.Runspaces.SessionStateVariableEntry('UserAgent', $UserAgent, '')))
    $iss.Variables.Add((New-Object System.Management.Automation.Runspaces.SessionStateVariableEntry('CancelFile', $CancelFile, '')))
    $iss.Variables.Add((New-Object System.Management.Automation.Runspaces.SessionStateVariableEntry('RetryBaseDelayMs', $RetryBaseDelayMs, '')))
    $iss.Variables.Add((New-Object System.Management.Automation.Runspaces.SessionStateVariableEntry('Destination', $Destination, '')))

    $workerScript = {
        param($Item, $SharedState)
        $ErrorActionPreference = 'Stop'
        try {
            if ($SharedState.Cancelled) {
                return @{ Ok = $false; Cancelled = $true; Error = 'CANCELLED'; Bytes = [long]0; File = $Item.DisplayName }
            }
            if ($Item.Kind -eq 'sadie2-zip') {
                Add-Type -AssemblyName System.IO.Compression
                Add-Type -AssemblyName System.IO.Compression.FileSystem
                $extractedBytes = [long]0
                try {
                    [void](Invoke-DownloadFile -Url $Item.Url -FileName $Item.ZipName -VerifyHdf5 $false -SharedState $SharedState -TargetDir $Item.Destination -PinnedDir $SharedState.PinnedDest -AllowedRootPath $SharedState.CanonicalAllowedRoot)
                    if ($SharedState.Cancelled) { throw 'CANCELLED' }
                    $SharedState.PinnedDest.VerifyStillConfined($SharedState.CanonicalAllowedRoot)
                    $zipStream = [Merula.CatalogConfinedWriter]::OpenConfinedReadStream($Item.Destination, $Item.ZipName)
                    $zip = $null
                    try {
                        $zip = New-Object System.IO.Compression.ZipArchive($zipStream, [System.IO.Compression.ZipArchiveMode]::Read, $false)
                        $entries = @($zip.Entries | Where-Object { $_.Name.ToLowerInvariant().EndsWith('.sofa') -and $_.Name.ToLowerInvariant().Contains('48k') })
                        if ($entries.Count -eq 0) {
                            $entries = @($zip.Entries | Where-Object { $_.Name.ToLowerInvariant().EndsWith('.sofa') })
                        }
                        $extracted = 0
                        foreach ($entry in $entries) {
                            if ($SharedState.Cancelled) { throw 'CANCELLED' }
                            $ms = New-Object System.IO.MemoryStream
                            $es = $entry.Open()
                            try { $es.CopyTo($ms) } finally { $es.Dispose() }
                            $raw = $ms.ToArray()
                            $ms.Dispose()
                            if (-not (Test-Hdf5Bytes -Bytes $raw)) { continue }
                            $entryName = [Merula.CatalogConfinedWriter]::ValidateSingleFileName([System.IO.Path]::GetFileName($entry.Name))
                            $entryPart = "$entryName.part"
                            $SharedState.PinnedDest.VerifyStillConfined($SharedState.CanonicalAllowedRoot)
                            [Merula.CatalogConfinedWriter]::WriteAllBytesConfined($Item.Destination, $entryPart, $raw)
                            [Merula.CatalogConfinedWriter]::CommitPartFileConfined($Item.Destination, $entryPart, $entryName)
                            $extractedBytes += $raw.Length
                            $extracted++
                        }
                        if ($extracted -eq 0) { throw "No valid 48 kHz SOFA file found in $($Item.ZipName)" }
                    } finally {
                        if ($zip) { $zip.Dispose() } else { $zipStream.Dispose() }
                    }
                } finally {
                    try { [Merula.CatalogConfinedWriter]::DeleteFileConfined($Item.Destination, $Item.ZipName) } catch {}
                    try { [Merula.CatalogConfinedWriter]::DeleteFileConfined($Item.Destination, "$($Item.ZipName).part") } catch {}
                }
                return @{ Ok = $true; Cancelled = $false; Error = ''; Bytes = $extractedBytes; File = $Item.DisplayName }
            } else {
                $bytes = Invoke-DownloadFile -Url $Item.Url -FileName $Item.FileName -VerifyHdf5 ([bool]$Item.VerifyHdf5) -SharedState $SharedState -TargetDir $Item.Destination -PinnedDir $SharedState.PinnedDest -AllowedRootPath $SharedState.CanonicalAllowedRoot
                return @{ Ok = $true; Cancelled = $false; Error = ''; Bytes = [long]$bytes; File = $Item.DisplayName }
            }
        } catch {
            $msg = $_.Exception.Message
            $isCancel = ($msg -eq 'CANCELLED' -or $SharedState.Cancelled)
            return @{ Ok = $false; Cancelled = $isCancel; Error = $msg; Bytes = [long]0; File = $Item.DisplayName }
        }
    }

    $pool = [RunspaceFactory]::CreateRunspacePool(1, $MaxConcurrency, $iss, $Host)
    $pool.Open()
    $active = New-Object System.Collections.Generic.List[object]
    $nextIndex = 0
    $abortReason = $null
    $wasCancelled = $false
    $cancelPollWatch = [System.Diagnostics.Stopwatch]::StartNew()

    try {
        while ($nextIndex -lt $WorkItems.Count -or $active.Count -gt 0) {
            if ($cancelPollWatch.ElapsedMilliseconds -ge 100 -or $active.Count -eq 0) {
                $cancelPollWatch.Restart()
                if (Test-Cancelled -SharedState $sharedState) {
                    $wasCancelled = $true
                    break
                }
            }

            while ($nextIndex -lt $WorkItems.Count -and $active.Count -lt $MaxConcurrency -and -not $sharedState.Cancelled) {
                $item = $WorkItems[$nextIndex]
                $nextIndex++
                $ps = [powershell]::Create()
                $ps.RunspacePool = $pool
                [void]$ps.AddScript($workerScript).AddArgument($item).AddArgument($sharedState)
                $handle = $ps.BeginInvoke()
                $active.Add([pscustomobject]@{
                    PowerShell = $ps
                    Handle     = $handle
                    Item       = $item
                })
            }

            $completedAny = $false
            for ($i = $active.Count - 1; $i -ge 0; $i--) {
                $slot = $active[$i]
                if (-not $slot.Handle.IsCompleted) { continue }
                $completedAny = $true
                $active.RemoveAt($i)

                $res = $null
                $invokeError = $null
                try {
                    $output = $slot.PowerShell.EndInvoke($slot.Handle)
                    if ($output -and $output.Count -gt 0) {
                        $res = $output[$output.Count - 1]
                    } elseif ($slot.PowerShell.HadErrors -and $slot.PowerShell.Streams.Error.Count -gt 0) {
                        $invokeError = $slot.PowerShell.Streams.Error[0].Exception.Message
                    }
                } catch {
                    $invokeError = $_.Exception.Message
                    if ($_.Exception.InnerException -and $_.Exception.InnerException.Message) {
                        $invokeError = $_.Exception.InnerException.Message
                    }
                } finally {
                    $slot.PowerShell.Dispose()
                }

                if ($null -ne $invokeError) {
                    if ($invokeError -eq 'CANCELLED' -or (Test-Cancelled -SharedState $sharedState)) {
                        $wasCancelled = $true
                    } elseif ($null -eq $abortReason) {
                        $abortReason = $invokeError
                    }
                    $sharedState.Cancelled = $true
                    break
                }

                if ($null -eq $res -or -not $res.Ok) {
                    if (($res -and $res.Cancelled) -or (Test-Cancelled -SharedState $sharedState)) {
                        $wasCancelled = $true
                    } elseif ($null -eq $abortReason) {
                        $abortReason = if ($res -and $res.Error) { $res.Error } else { "Failed to download $($slot.Item.Url)" }
                    }
                    $sharedState.Cancelled = $true
                    break
                }

                $downloadedBytes += [long]$res.Bytes
                $done++
                Write-StatusJson -Status 'downloading' -Completed $done -Total $Total -CurrentFile $res.File -DownloadedBytes $downloadedBytes
            }

            if ($wasCancelled -or $null -ne $abortReason) {
                break
            }

            if (-not $completedAny) {
                Start-Sleep -Milliseconds 25
            }
        }

        if ($wasCancelled -or $null -ne $abortReason) {
            $sharedState.Cancelled = $true
            Stop-ActiveRequests -SharedState $sharedState
            foreach ($slot in $active) {
                try {
                    if (-not $slot.Handle.IsCompleted) {
                        $slot.PowerShell.Stop()
                    }
                } catch {
                } finally {
                    try { $slot.PowerShell.Dispose() } catch {}
                }
            }
            $active.Clear()
            Remove-PartialDownloadArtifacts -TargetDirectory $Destination
            if ($wasCancelled -or (Test-Cancelled)) {
                throw 'CANCELLED'
            }
            throw $abortReason
        }

        return $downloadedBytes
    } finally {
        foreach ($slot in $active) {
            try { $slot.PowerShell.Stop() } catch {}
            try { $slot.PowerShell.Dispose() } catch {}
        }
        try { $pool.Close() } catch {}
        try { $pool.Dispose() } catch {}
    }
}

$exitCode = 0
try {
    $script:PinnedDest = [Merula.CatalogConfinedWriter]::PinConfinedDirectory($Destination, $AllowedRoot)
    $Destination = $script:PinnedDest.CanonicalPath
    $downloadedBytes = [long]0
    Write-StatusJson -Status 'downloading' -Completed 0 -Total 0 -CurrentFile 'Preparing catalog...' -DownloadedBytes 0 -Force

    if ($PackId -eq 'sonicom-chinese-east-asian-48k') {
        $sonicomOrigin = if ($NormalizedBaseUrl) { $NormalizedBaseUrl } else { 'https://transfer.ic.ac.uk:9090' }
        $metaUrl = "$sonicomOrigin/2022_SONICOM-HRTF-DATASET/metadata_and_readme/metadata.csv"
        $metaText = Invoke-DownloadText -Url $metaUrl
        $script:PinnedDest.VerifyStillConfined($script:CanonicalAllowedRoot)
        [Merula.CatalogConfinedWriter]::WriteAllTextConfined($Destination, 'metadata.csv', $metaText)
        $rows = $metaText | ConvertFrom-Csv
        $subjects = New-Object System.Collections.Generic.List[object]
        foreach ($row in $rows) {
            $sid = ([string]$row.Subject).Trim()
            $eth = ([string]$row.'Ethnic group').Trim()
            $hrtf = ([string]$row.HRTF).Trim().ToUpperInvariant()
            if (-not $sid.StartsWith('P') -or $hrtf -ne 'TRUE') { continue }
            $el = $eth.ToLowerInvariant()
            if ($el.Contains('south east asian')) { continue }
            $isCn = $el.Contains('chinese')
            $isEa = $el.Contains('taiwan') -or $el.Contains('korean') -or $el.Contains('japanese') -or $el.Contains('uyghur') -or $el.EndsWith('east asian')
            if ($isCn -or $isEa) {
                $subjects.Add([pscustomobject]@{
                    Subject     = $sid
                    Group       = if ($isCn) { 'Chinese' } else { 'EastAsian' }
                    EthnicGroup = $eth
                    Sex         = ([string]$row.'Sex at birth').Trim()
                    Age         = ([string]$row.Age).Trim()
                    File        = "${sid}_FreeFieldComp_48kHz.sofa"
                })
            }
        }
        if ($subjects.Count -eq 0) { throw 'No Chinese or East Asian HRTF subjects matched in SONICOM metadata.csv' }
        $csvText = ($subjects | ConvertTo-Csv -NoTypeInformation) -join "`r`n"
        [Merula.CatalogConfinedWriter]::WriteAllTextConfined($Destination, 'east-asian-subjects.csv', $csvText)
        $workItems = New-Object System.Collections.Generic.List[object]
        foreach ($item in $subjects) {
            $fname = $item.File
            $workItems.Add([pscustomobject]@{
                Kind        = 'file'
                Url         = "$sonicomOrigin/2022_SONICOM-HRTF-DATASET/$($item.Subject)/HRTF/HRTF/48kHz/$fname"
                FileName    = $fname
                Destination = $Destination
                DisplayName = $fname
                VerifyHdf5  = $true
            })
        }
        $downloadedBytes = Invoke-ParallelDownloads -WorkItems $workItems.ToArray() -Total $subjects.Count -InitialCompleted 0 -InitialDownloadedBytes $downloadedBytes
    } elseif ($PackId -eq 'sadie2-v2-2-human-48k') {
        $zenodoOrigin = if ($NormalizedBaseUrl) { $NormalizedBaseUrl } else { 'https://zenodo.org' }
        $subjects = 3..20 | ForEach-Object { "H$_" }
        $total = $subjects.Count
        $done = 0
        $workItems = New-Object System.Collections.Generic.List[object]
        foreach ($subj in $subjects) {
            if (Test-Cancelled) { throw 'CANCELLED' }
            $script:PinnedDest.VerifyStillConfined($script:CanonicalAllowedRoot)
            $existingMatches = @(Get-ChildItem -LiteralPath $Destination -Filter "${subj}_*48K*.sofa" -ErrorAction SilentlyContinue)
            $validExisting = $null
            $validExistingLength = [long]0
            foreach ($cand in $existingMatches) {
                $candLen = [Merula.CatalogConfinedWriter]::InspectConfinedHdf5File($Destination, $cand.Name)
                if ($candLen -ge 1024 -and $null -eq $validExisting) {
                    $validExisting = $cand
                    $validExistingLength = $candLen
                }
            }
            if ($null -ne $validExisting) {
                $downloadedBytes += $validExistingLength
                $done++
                Write-StatusJson -Status 'downloading' -Completed $done -Total $total -CurrentFile $validExisting.Name -DownloadedBytes $downloadedBytes
                continue
            }
            $zipName = "_${subj}_HRIR_SOFA.zip"
            $workItems.Add([pscustomobject]@{
                Kind        = 'sadie2-zip'
                Subject     = $subj
                Url         = "$zenodoOrigin/records/12092466/files/${subj}_HRIR_SOFA.zip?download=1"
                ZipName     = $zipName
                Destination = $Destination
                DisplayName = "${subj}_48K.sofa"
            })
        }
        if ($workItems.Count -gt 0) {
            $downloadedBytes = Invoke-ParallelDownloads -WorkItems $workItems.ToArray() -Total $total -InitialCompleted $done -InitialDownloadedBytes $downloadedBytes
        }
    } elseif ($PackId -eq 'riec-east-asian-human-48k') {
        $riecOrigin = if ($NormalizedBaseUrl) { $NormalizedBaseUrl } else { 'https://www.riec.tohoku.ac.jp' }
        $ids = @(1..105 | Where-Object { $_ -ne 46 -and $_ -ne 80 })
        $workItems = New-Object System.Collections.Generic.List[object]
        foreach ($idx in $ids) {
            $fname = 'RIEC_hrir_subject_{0:D3}.sofa' -f $idx
            $workItems.Add([pscustomobject]@{
                Kind        = 'file'
                Url         = "$riecOrigin/pub/hrtf/data/$fname"
                FileName    = $fname
                Destination = $Destination
                DisplayName = $fname
                VerifyHdf5  = $true
            })
        }
        $downloadedBytes = Invoke-ParallelDownloads -WorkItems $workItems.ToArray() -Total $ids.Count -InitialCompleted 0 -InitialDownloadedBytes $downloadedBytes
    } elseif ($PackId -eq 'hutubs-measured-44k') {
        $hutubsOrigin = if ($NormalizedBaseUrl) { $NormalizedBaseUrl } else { 'https://depositonce.tu-berlin.de' }
        $script:PinnedDest.VerifyStillConfined($script:CanonicalAllowedRoot)
        $existingMatches = @(Get-ChildItem -LiteralPath $Destination -Filter '*_HRIRs_measured.sofa' -ErrorAction SilentlyContinue)
        $existingCount = 0
        $existingBytes = [long]0
        foreach ($cand in $existingMatches) {
            $candLen = [Merula.CatalogConfinedWriter]::InspectConfinedHdf5File($Destination, $cand.Name)
            if ($candLen -ge 1024) {
                $existingCount++
                $existingBytes += $candLen
            }
        }
        if ($existingCount -ge 90) {
            $script:PinnedDest.VerifyStillConfined($script:CanonicalAllowedRoot)
            $allSofaFiles = @(Get-ChildItem -LiteralPath $Destination -Filter '*.sofa' -ErrorAction SilentlyContinue)
            foreach ($sofaFile in $allSofaFiles) {
                [Merula.CatalogConfinedWriter]::VerifyExistingRegularFileConfined($Destination, $sofaFile.Name)
            }
            Write-StatusJson -Status 'downloaded' -Completed $existingCount -Total $existingCount -CurrentFile 'HUTUBS measured HRIRs' -DownloadedBytes $existingBytes -Force
            Write-MetricsJson -ExitCode 0
            exit 0
        }
        $zipName = '_HUTUBS_HRIRs.zip'
        Write-StatusJson -Status 'downloading' -Completed 0 -Total 96 -CurrentFile 'HRIRs.zip' -DownloadedBytes 0
        $primaryUrl = "$hutubsOrigin/bitstreams/9f8b8874-c567-43fa-9085-eac010599a66/download"
        $fallbackUrl = "$hutubsOrigin/server/api/core/bitstreams/9f8b8874-c567-43fa-9085-eac010599a66/content"
        try {
            [void](Invoke-DownloadFile -Url $primaryUrl -FileName $zipName -VerifyHdf5 $false)
            $testSig = New-Object byte[] 2
            $fs = [Merula.CatalogConfinedWriter]::OpenConfinedReadStream($Destination, $zipName)
            try { [void]$fs.Read($testSig, 0, 2) } finally { $fs.Dispose() }
            if ($testSig[0] -ne 0x50 -or $testSig[1] -ne 0x4B) { throw 'Primary URL did not return a ZIP archive' }
        } catch {
            if ($_.Exception.Message -eq 'CANCELLED') { throw 'CANCELLED' }
            [void](Invoke-DownloadFile -Url $fallbackUrl -FileName $zipName -VerifyHdf5 $false)
        }
        try {
            Write-StatusJson -Status 'extracting' -Completed 0 -Total 96 -CurrentFile 'HRIRs.zip' -DownloadedBytes 0 -Force
            $script:PinnedDest.VerifyStillConfined($script:CanonicalAllowedRoot)
            $zipStream = [Merula.CatalogConfinedWriter]::OpenConfinedReadStream($Destination, $zipName)
            $zip = $null
            try {
                $zip = New-Object System.IO.Compression.ZipArchive($zipStream, [System.IO.Compression.ZipArchiveMode]::Read, $false)
                $entries = @($zip.Entries | Where-Object { $_.Name -like '*_HRIRs_measured.sofa' })
                if ($entries.Count -eq 0) {
                    $entries = @($zip.Entries | Where-Object { $_.Name.ToLowerInvariant().EndsWith('.sofa') })
                }
                $total = $entries.Count
                $done = 0
                foreach ($entry in $entries) {
                    if (Test-Cancelled) { throw 'CANCELLED' }
                    $ms = New-Object System.IO.MemoryStream
                    $es = $entry.Open()
                    try { $es.CopyTo($ms) } finally { $es.Dispose() }
                    $raw = $ms.ToArray()
                    $ms.Dispose()
                    if (-not (Test-Hdf5Bytes -Bytes $raw)) { continue }
                    $entryName = [Merula.CatalogConfinedWriter]::ValidateSingleFileName([System.IO.Path]::GetFileName($entry.Name))
                    $script:PinnedDest.VerifyStillConfined($script:CanonicalAllowedRoot)
                    [Merula.CatalogConfinedWriter]::WriteAllBytesConfined($Destination, $entryName, $raw)
                    $downloadedBytes += $raw.Length
                    $done++
                    if (($done % 4) -eq 0 -or $done -eq $total) {
                        Write-StatusJson -Status 'extracting' -Completed $done -Total $total -CurrentFile $entryName -DownloadedBytes $downloadedBytes
                    }
                }
                if ($done -eq 0) { throw 'No valid measured SOFA files extracted from HUTUBS HRIRs.zip' }
            } finally {
                if ($zip) { $zip.Dispose() } else { $zipStream.Dispose() }
            }
        } finally {
            try { [Merula.CatalogConfinedWriter]::DeleteFileConfined($Destination, $zipName) } catch {}
        }
    }

    $script:PinnedDest.VerifyStillConfined($script:CanonicalAllowedRoot)
    $sofaFiles = @(Get-ChildItem -LiteralPath $Destination -Filter '*.sofa' -ErrorAction SilentlyContinue)
    foreach ($sofaFile in $sofaFiles) {
        [Merula.CatalogConfinedWriter]::VerifyExistingRegularFileConfined($Destination, $sofaFile.Name)
    }
    Write-StatusJson -Status 'downloaded' -Completed $sofaFiles.Count -Total $sofaFiles.Count -CurrentFile '' -DownloadedBytes $downloadedBytes -Force
    $exitCode = 0
} catch {
    Remove-PartialDownloadArtifacts -TargetDirectory $Destination
    if ($_.Exception.Message -eq 'CANCELLED') {
        Write-StatusJson -Status 'cancelled' -Completed 0 -Total 0 -CurrentFile '' -DownloadedBytes 0 -ErrorMessage '' -Force
        $exitCode = 2
    } else {
        Write-StatusJson -Status 'failed' -Completed 0 -Total 0 -CurrentFile '' -DownloadedBytes 0 -ErrorMessage $_.Exception.Message -Force
        Write-Error $_.Exception.Message
        $exitCode = 1
    }
} finally {
    Write-MetricsJson -ExitCode $exitCode
    if ($script:PinnedDest) { $script:PinnedDest.Dispose() }
    if ($script:PinnedStatusDir) { $script:PinnedStatusDir.Dispose() }
}
exit $exitCode
