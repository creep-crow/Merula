//! Control-thread file access for SOFA and BRIR. Validate before opening, check
//! the opened handle, and consume it directly. Never pass a filename to a parser.

use std::{
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

pub const MAX_PROFILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub enum ProfileKind {
    Sofa,
    Brir,
    HptfFir,
}

fn unsafe_path() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "Unsafe local profile path")
}

fn reserved_device(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || matches!(
        stem.strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT")),
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

/// On Windows, strips a valid verbatim local-drive prefix (`\\?\X:\` where `X`
/// is an ASCII drive letter followed by `\`) and returns `X:\...`.
/// Leaves `\\?\UNC\...`, `\\?\Volume{...}\...`, `\\.\...`, and `\\server\share`
/// unchanged so they remain rejected by local drive validation.
#[cfg(windows)]
pub(crate) fn normalize_windows_verbatim_drive(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix(r"\\?\")
        && matches!(rest.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic())
    {
        return rest;
    }
    path
}

fn validate_local_path(
    path: &str,
    extensions: &[&str],
    extension_error: &'static str,
) -> io::Result<()> {
    if path.len() > 1024 || !Path::new(path).is_absolute() || path.starts_with("//") {
        return Err(unsafe_path());
    }
    #[cfg(windows)]
    let path = normalize_windows_verbatim_drive(path);
    #[cfg(windows)]
    let relative = match path.as_bytes() {
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => &path[3..],
        _ => return Err(unsafe_path()),
    };
    #[cfg(not(windows))]
    let relative = path;
    let mut components = relative.split(['/', '\\']);
    let name = components.next_back().ok_or_else(unsafe_path)?;
    if !name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.trim_matches([' ', '.']).is_empty()
            && extensions
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
    }) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, extension_error));
    }
    for part in components.chain([name]).filter(|part| !part.is_empty()) {
        if part.ends_with(['.', ' '])
            || part.contains([':', '*', '?', '"', '<', '>', '|'])
            || part.bytes().any(|byte| byte < 32)
            || reserved_device(part)
        {
            return Err(unsafe_path());
        }
    }
    Ok(())
}

impl ProfileKind {
    /// Lexical preflight for both configuration fields, without filesystem I/O.
    pub fn validate(self, path: &str) -> io::Result<()> {
        let (extensions, extension_error): (&[&str], &'static str) = match self {
            Self::Sofa => (&["sofa"], "Expected a .sofa file"),
            Self::Brir => (&["sofa", "wav"], "Expected a .wav or .sofa room file"),
            Self::HptfFir => (&["wav"], "Expected a .wav file"),
        };
        validate_local_path(path, extensions, extension_error)
    }

    pub fn read(self, path: &str) -> io::Result<Vec<u8>> {
        self.validate(path)?;
        read_bounded(open_profile(path)?)
    }
}

/// Validate a local absolute path with an allowlisted set of extensions.
pub fn validate_local_file(path: &str, extensions: &[&str]) -> io::Result<()> {
    validate_local_path(path, extensions, "Unexpected local file extension")
}

/// Securely read an absolute local file without following links or exceeding `max_bytes`.
pub fn read_local_file(path: &str, max_bytes: u64, extensions: &[&str]) -> io::Result<Vec<u8>> {
    validate_local_file(path, extensions)?;
    read_bounded_max(open_profile(path)?, max_bytes)
}

fn is_reparse_or_symlink(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn normalize_canonical_windows(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    if raw.starts_with(r"\\?\UNC\") || raw.starts_with(r"\\?\unc\") {
        return None;
    }
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    let mut normalized = stripped.replace('/', "\\");
    while normalized.len() > 3 && normalized.ends_with('\\') {
        normalized.pop();
    }
    Some(normalized.to_ascii_lowercase())
}

fn is_strictly_within_root(canonical_root: &Path, canonical_path: &Path) -> bool {
    #[cfg(windows)]
    {
        let (Some(root), Some(cand)) = (
            normalize_canonical_windows(canonical_root),
            normalize_canonical_windows(canonical_path),
        ) else {
            return false;
        };
        if cand.len() <= root.len() || !cand.starts_with(&root) {
            return false;
        }
        root.ends_with('\\') || cand.as_bytes()[root.len()] == b'\\'
    }
    #[cfg(not(windows))]
    {
        let (Some(mut root), Some(mut cand)) = (canonical_root.to_str(), canonical_path.to_str())
        else {
            return false;
        };
        while root.len() > 1 && root.ends_with('/') {
            root = &root[..root.len() - 1];
        }
        while cand.len() > 1 && cand.ends_with('/') {
            cand = &cand[..cand.len() - 1];
        }
        if root.is_empty()
            || !root.starts_with('/')
            || !cand.starts_with('/')
            || cand.len() <= root.len()
            || !cand.starts_with(root)
        {
            return false;
        }
        root.ends_with('/') || cand.as_bytes()[root.len()] == b'/'
    }
}

/// Validate that `allowed_root` is an existing local, non-reparse directory
/// and return its canonical path.
pub fn canonicalize_allowed_root(allowed_root: &Path) -> io::Result<PathBuf> {
    let Some(raw) = allowed_root.to_str() else {
        return Err(unsafe_path());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 {
        return Err(unsafe_path());
    }
    #[cfg(windows)]
    let trimmed = normalize_windows_verbatim_drive(trimmed);
    if trimmed.is_empty()
        || trimmed.starts_with(r"\\")
        || trimmed.starts_with("//")
        || trimmed.bytes().any(|byte| byte < 0x20)
        || !Path::new(trimmed).is_absolute()
    {
        return Err(unsafe_path());
    }
    #[cfg(windows)]
    {
        match trimmed.as_bytes() {
            [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => {
                if !nsp_profile_windows::is_local_drive(*drive) {
                    return Err(unsafe_path());
                }
            }
            _ => return Err(unsafe_path()),
        }
    }
    if Path::new(trimmed)
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(unsafe_path());
    }
    // Strip trailing separators (except filesystem/drive root) before checking
    // symlink_metadata so a symlinked directory with a trailing slash is not followed.
    let mut normalized = trimmed;
    #[cfg(windows)]
    while normalized.len() > 3 && (normalized.ends_with('\\') || normalized.ends_with('/')) {
        normalized = &normalized[..normalized.len() - 1];
    }
    #[cfg(not(windows))]
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized = &normalized[..normalized.len() - 1];
    }

    let check_path = Path::new(normalized);
    let mut cursor = Some(check_path);
    while let Some(current) = cursor {
        if current.as_os_str().is_empty() {
            break;
        }
        #[cfg(windows)]
        {
            if let Some(text) = current.to_str()
                && text.len() <= 3
            {
                break;
            }
        }
        #[cfg(not(windows))]
        {
            if current == Path::new("/") {
                break;
            }
        }
        let meta = std::fs::symlink_metadata(current)?;
        if is_reparse_or_symlink(&meta) {
            return Err(unsafe_path());
        }
        let next = current.parent();
        if next == Some(current) {
            break;
        }
        cursor = next;
    }
    let root_meta = std::fs::symlink_metadata(check_path)?;
    if !root_meta.is_dir() || is_reparse_or_symlink(&root_meta) {
        return Err(unsafe_path());
    }
    std::fs::canonicalize(check_path)
}

/// Securely read an absolute local file strictly confined inside `allowed_root`,
/// without following links or reparse points or exceeding `max_bytes`.
pub fn read_local_file_confined(
    path: &str,
    allowed_root: &Path,
    max_bytes: u64,
    extensions: &[&str],
) -> io::Result<Vec<u8>> {
    validate_local_file(path, extensions)?;
    let canonical_root = canonicalize_allowed_root(allowed_root)?;
    let (file, handle_path) = open_profile_with_handle_path(path)?;
    if !is_strictly_within_root(&canonical_root, &handle_path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Local file path is outside allowed root",
        ));
    }
    read_bounded_max(file, max_bytes)
}

/// Read a regular non-reparse CLI input file with a strict byte cap on the opened handle.
pub fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Err(unsafe_path());
    }
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_SHARE_READ: u32 = 1;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(unsafe_path());
        }
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let opened = file.metadata()?;
        if !opened.is_file() || (opened.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0) {
            return Err(unsafe_path());
        }
        file
    };
    #[cfg(not(windows))]
    let file = {
        let file = open_readonly_nofollow(path)?;
        let opened = file.metadata()?;
        if !opened.is_file() {
            return Err(unsafe_path());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if opened.dev() != meta.dev() || opened.ino() != meta.ino() {
                return Err(unsafe_path());
            }
        }
        file
    };
    read_bounded_max(file, max_bytes)
}

/// Existing output-processing WAVs also share this size guard, while retaining
/// their own path rules. Only the original file handle is ever read.
pub fn read_bounded(file: File) -> io::Result<Vec<u8>> {
    read_bounded_max(file, MAX_PROFILE_BYTES)
}

fn read_bounded_max(file: File, max_bytes: u64) -> io::Result<Vec<u8>> {
    let info = file.metadata()?;
    if !info.is_file() {
        return Err(unsafe_path());
    }
    read_sized_max(file, info.len(), max_bytes)
}

#[cfg(test)]
fn read_sized(reader: impl Read, length: u64) -> io::Result<Vec<u8>> {
    read_sized_max(reader, length, MAX_PROFILE_BYTES)
}

fn read_sized_max(mut reader: impl Read, length: u64, max_bytes: u64) -> io::Result<Vec<u8>> {
    if length > max_bytes {
        let detail = if max_bytes == MAX_PROFILE_BYTES {
            "File exceeds 128 MiB".to_owned()
        } else {
            format!("File exceeds {max_bytes} bytes")
        };
        return Err(io::Error::new(io::ErrorKind::InvalidData, detail));
    }
    // Do not let a growing file cause read_to_end to double the allocation.
    let len = length as usize;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(io::Error::other)?;
    bytes.resize(len, 0);
    reader.read_exact(&mut bytes)?;
    if reader.read(&mut [0])? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "File grew while reading",
        ));
    }
    Ok(bytes)
}

#[cfg(windows)]
fn same_profile_name(expected: &str, normalized: &str, short: &str) -> bool {
    // Compare one component at a time. A valid request can mix long names
    // with e.g. the RUNNER~1 directory returned by GetTempPathW. Never use
    // the short spelling for the file itself: .wave can be shortened to .WAV.
    let mut long = normalized.split('\\');
    let mut alias = short.split('\\');
    let mut requested = expected.split('\\');
    let Some(leaf) = requested.next_back() else {
        return false;
    };
    if !long
        .next_back()
        .is_some_and(|s| s.eq_ignore_ascii_case(leaf))
        || alias.next_back().is_none()
    {
        return false;
    }
    for (i, part) in requested.enumerate() {
        let (Some(a), Some(b)) = (long.next(), alias.next()) else {
            return false;
        };
        if !(part.eq_ignore_ascii_case(a) || (i != 0 && part.eq_ignore_ascii_case(b))) {
            return false;
        }
    }
    long.next().is_none() && alias.next().is_none()
}

#[cfg(windows)]
fn open_profile(path: &str) -> io::Result<File> {
    open_profile_with_handle_path(path).map(|(file, _)| file)
}

#[cfg(windows)]
fn open_profile_with_handle_path(path: &str) -> io::Result<(File, PathBuf)> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_LIST_DIRECTORY: u32 = 0x0001;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;

    let path = normalize_windows_verbatim_drive(path);
    if !nsp_profile_windows::is_local_drive(path.as_bytes()[0]) {
        return Err(unsafe_path());
    }
    let mut parts = path[3..].split(['/', '\\']).filter(|s| !s.is_empty());
    let name = parts.next_back().ok_or_else(unsafe_path)?;
    let mut expected = String::from(&path[..2]);
    // Walk from the drive down without following a link at any step, including
    // directory junctions. Hold ancestors without FILE_SHARE_DELETE until the
    // file is open and its final name is confirmed.
    let mut parents = Vec::new();
    for part in parts {
        expected.push('\\');
        expected.push_str(part);
        let dir = File::options()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(&expected)?;
        let info = dir.metadata()?;
        if !info.is_dir()
            || (info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                && !nsp_profile_windows::is_hydrated_cloud_file(&dir)?)
        {
            return Err(unsafe_path());
        }
        parents.push(dir);
    }
    expected.push('\\');
    expected.push_str(name);
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&expected)?;
    let attrs = file.metadata()?.file_attributes();
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && !nsp_profile_windows::is_hydrated_cloud_file(&file)?
    {
        return Err(unsafe_path());
    }
    let actual = nsp_profile_windows::single_link_path(&file)?;
    let normalized = actual.strip_prefix(r"\\?\").ok_or_else(unsafe_path)?;
    if !normalized.eq_ignore_ascii_case(&expected) {
        // All handles are still held. This query supplies names only. The
        // verified file is never reopened and no ancestor link is followed.
        let short = nsp_profile_windows::short_path(&actual)?;
        let short = short.strip_prefix(r"\\?\").ok_or_else(unsafe_path)?;
        if !same_profile_name(&expected, normalized, short) {
            return Err(unsafe_path());
        }
    }
    Ok((file, PathBuf::from(actual)))
}

#[cfg(not(windows))]
fn open_readonly_nofollow(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
        const O_NOFOLLOW: i32 = 0o100_000;
        #[cfg(all(
            target_os = "linux",
            not(any(target_arch = "aarch64", target_arch = "arm"))
        ))]
        const O_NOFOLLOW: i32 = 0o400_000;
        #[cfg(any(
            target_os = "macos",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        ))]
        const O_NOFOLLOW: i32 = 0x0100;
        #[cfg(not(any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd"
        )))]
        const O_NOFOLLOW: i32 = 0;

        File::options()
            .read(true)
            .custom_flags(O_NOFOLLOW)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        File::open(path)
    }
}

#[cfg(not(windows))]
fn verify_no_symlink_ancestors(path: &Path) -> io::Result<()> {
    let mut cursor = Some(path);
    while let Some(current) = cursor {
        if current.as_os_str().is_empty() || current == Path::new("/") {
            break;
        }
        let meta = std::fs::symlink_metadata(current)?;
        if meta.file_type().is_symlink() {
            return Err(unsafe_path());
        }
        let next = current.parent();
        if next == Some(current) {
            break;
        }
        cursor = next;
    }
    Ok(())
}

#[cfg(not(windows))]
fn open_profile(path: &str) -> io::Result<File> {
    open_profile_with_handle_path(path).map(|(file, _)| file)
}

#[cfg(not(windows))]
fn open_profile_with_handle_path(path: &str) -> io::Result<(File, PathBuf)> {
    use std::fs;
    let path = Path::new(path);
    verify_no_symlink_ancestors(path)?;
    if fs::canonicalize(path)? != path || !fs::symlink_metadata(path)?.is_file() {
        return Err(unsafe_path());
    }
    let file = open_readonly_nofollow(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let info = file.metadata()?;
        let expected = fs::symlink_metadata(path)?;
        if !info.is_file()
            || !expected.is_file()
            || info.nlink() != 1
            || info.dev() != expected.dev()
            || info.ino() != expected.ino()
        {
            return Err(unsafe_path());
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;
        let fd_path = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        if fd_path != path {
            return Err(unsafe_path());
        }
        let info = file.metadata()?;
        let verified = fs::symlink_metadata(&fd_path)?;
        if !verified.is_file()
            || info.nlink() != 1
            || info.dev() != verified.dev()
            || info.ino() != verified.ino()
        {
            return Err(unsafe_path());
        }
        return Ok((file, fd_path));
    }
    #[cfg(not(target_os = "linux"))]
    {
        if fs::canonicalize(path)? != path {
            return Err(unsafe_path());
        }
        Ok((file, path.to_path_buf()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    fn working_dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("merula-{test}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[cfg(windows)]
    #[test]
    fn mixed_short_directories_must_still_match_the_handle_and_full_file_name() {
        let long = r"C:\Users\runneradmin\AppData\Local\Temp\My room\control.wave";
        let short = r"C:\Users\RUNNER~1\AppData\Local\Temp\MYROOM~1\CONTROL.WAV";
        assert!(same_profile_name(
            r"C:\Users\RUNNER~1\AppData\Local\Temp\My room\control.wave",
            long,
            short
        ));
        assert!(same_profile_name(
            r"c:\Users\runneradmin\AppData\Local\Temp\MYROOM~1\control.wave",
            long,
            short
        ));
        for bad in [
            short,
            r"C:\Users\RUNNER~2\AppData\Local\Temp\My room\control.wave",
            r"C:\Users\RUNNER~1\AppData\Local\Temp\control.wave",
            r"C:\Users\RUNNER~1\AppData\Local\Temp\My room\sub\control.wave",
            r"D:\Users\RUNNER~1\AppData\Local\Temp\My room\control.wave",
        ] {
            assert!(!same_profile_name(bad, long, short), "{bad}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn temporary_directory_short_spelling_opens_the_same_profile() {
        let dir = working_dir("long-directory-with-an-optional-short-name");
        let file = dir.join("listening room.wav");
        fs::write(&file, b"approved").unwrap();
        let normal = fs::canonicalize(&dir).unwrap();
        let short = nsp_profile_windows::short_path(normal.to_str().unwrap()).unwrap();
        let path = Path::new(short.strip_prefix(r"\\?\").unwrap()).join("listening room.wav");
        assert_eq!(
            ProfileKind::Brir.read(path.to_str().unwrap()).unwrap(),
            b"approved"
        );
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn profiles_require_the_right_extension_on_a_local_absolute_path() {
        let root = env!("CARGO_MANIFEST_DIR");
        for name in [
            "relative.sofa",
            r"C:relative.sofa",
            r"\\server\share\test.sofa",
            "//server/share/test.sofa",
            r"\\?\UNC\server\share\test.sofa",
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\test.sofa",
            r"\\.\C:\test.sofa",
        ] {
            assert!(ProfileKind::Sofa.validate(name).is_err(), "{name}");
            assert!(validate_local_file(name, &["sofa"]).is_err(), "{name}");
        }
        #[cfg(windows)]
        {
            assert!(ProfileKind::Sofa.validate(r"\\?\C:\test.sofa").is_ok());
            assert!(validate_local_file(r"\\?\C:\test.csv", &["csv"]).is_ok());
            assert!(validate_local_file(r"\\?\C:\sub\..\escape.csv", &["csv"]).is_err());
            assert!(validate_local_file(r"\\?\C:\test.csv:ads", &["csv"]).is_err());
        }
        #[cfg(not(windows))]
        {
            assert!(ProfileKind::Sofa.validate(r"\\?\C:\test.sofa").is_err());
            assert!(validate_local_file(r"\\?\C:\test.csv", &["csv"]).is_err());
        }
        for name in [
            "sub/../file",
            "sub/./file",
            "test.bin:stream",
            "file\0",
            "NUL",
            "cOn .profile",
            "LPT³",
            "COM1.txt",
            "AUX/sub",
            "ends./sub",
            "ends /sub",
            "x?/file",
            "foo*/file",
            "file\n",
            "file|",
            "bad<name",
            "",
            "..",
            " ",
        ] {
            for (kind, ext) in [
                (ProfileKind::Sofa, "sofa"),
                (ProfileKind::Brir, "wav"),
                (ProfileKind::Brir, "sofa"),
            ] {
                let path = format!("{root}/{name}.{ext}");
                assert!(kind.validate(&path).is_err(), "{path}");
            }
        }
        let sofa = format!("{root}/测试 12.SOFA");
        let brir = format!("{root}/测试 12.WaV");
        assert!(ProfileKind::Sofa.validate(&sofa).is_ok());
        assert!(ProfileKind::Brir.validate(&brir).is_ok());
        assert!(ProfileKind::Sofa.validate(&brir).is_err());
        assert!(ProfileKind::Brir.validate(&sofa).is_ok());
        for extra in [".bak", ".wave", ".sofa:extra"] {
            assert!(
                ProfileKind::Brir
                    .validate(&format!("{sofa}{extra}"))
                    .is_err()
            );
        }
        assert!(
            ProfileKind::Sofa
                .validate(&format!("{root}/{}.sofa", "x".repeat(1024)))
                .is_err()
        );
    }

    #[test]
    fn validate_local_file_and_hptf_fir_enforce_allowlists_and_exact_error_messages() {
        let root = env!("CARGO_MANIFEST_DIR");

        let assert_invalid_input = |result: io::Result<()>, expected_message: &str, label: &str| {
            let error = result.expect_err(label);
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{label}");
            assert_eq!(error.to_string(), expected_message, "{label}");
        };

        // Case-insensitive allowlist matching for ProfileKind::HptfFir and validate_local_file.
        let wav = format!("{root}/测试 12.WaV");
        let sofa = format!("{root}/测试 12.SOFA");
        let csv = format!("{root}/calibration.CSV");
        let txt = format!("{root}/calibration.TxT");
        assert!(ProfileKind::HptfFir.validate(&wav).is_ok());
        assert!(validate_local_file(&csv, &["csv", "txt"]).is_ok());
        assert!(validate_local_file(&txt, &["csv", "txt"]).is_ok());

        // Exact InvalidInput extension error messages for all four entry points.
        let other = format!("{root}/profile.bin");
        assert_invalid_input(
            ProfileKind::Sofa.validate(&wav),
            "Expected a .sofa file",
            "Sofa rejects .wav",
        );
        assert_invalid_input(
            ProfileKind::Brir.validate(&other),
            "Expected a .wav or .sofa room file",
            "Brir rejects .bin",
        );
        assert_invalid_input(
            ProfileKind::HptfFir.validate(&sofa),
            "Expected a .wav file",
            "HptfFir rejects .sofa",
        );
        assert_invalid_input(
            validate_local_file(&wav, &["csv", "txt"]),
            "Unexpected local file extension",
            "validate_local_file rejects non-allowlisted extension",
        );
        assert_invalid_input(
            validate_local_file(&csv, &[]),
            "Unexpected local file extension",
            "validate_local_file rejects empty allowlist",
        );

        // Blank/dot-only stems fail the extension check with each entry point's extension message.
        for bad_stem in ["", "..", " "] {
            assert_invalid_input(
                ProfileKind::HptfFir.validate(&format!("{root}/{bad_stem}.wav")),
                "Expected a .wav file",
                "HptfFir rejects empty/dot/space stem",
            );
            assert_invalid_input(
                validate_local_file(&format!("{root}/{bad_stem}.csv"), &["csv"]),
                "Unexpected local file extension",
                "validate_local_file rejects empty/dot/space stem",
            );
        }

        // Preserve check ordering: invalid extension is reported before component inspection.
        let bad_ext_and_component = format!("{root}/NUL/bad.bin");
        assert_invalid_input(
            ProfileKind::Sofa.validate(&bad_ext_and_component),
            "Expected a .sofa file",
            "Sofa checks extension before components",
        );
        assert_invalid_input(
            ProfileKind::Brir.validate(&bad_ext_and_component),
            "Expected a .wav or .sofa room file",
            "Brir checks extension before components",
        );
        assert_invalid_input(
            ProfileKind::HptfFir.validate(&bad_ext_and_component),
            "Expected a .wav file",
            "HptfFir checks extension before components",
        );
        assert_invalid_input(
            validate_local_file(&bad_ext_and_component, &["csv", "txt"]),
            "Unexpected local file extension",
            "validate_local_file checks extension before components",
        );

        // Unsafe top-level paths return "Unsafe local profile path" across all four entry points.
        let too_long_sofa = format!("{root}/{}.sofa", "x".repeat(1024));
        let too_long_wav = format!("{root}/{}.wav", "x".repeat(1024));
        let too_long_csv = format!("{root}/{}.csv", "x".repeat(1024));
        for (bad_sofa, bad_wav, bad_csv) in [
            ("relative.sofa", "relative.wav", "relative.csv"),
            (r"C:relative.sofa", r"C:relative.wav", r"C:relative.csv"),
            (
                r"\\server\share\test.sofa",
                r"\\server\share\test.wav",
                r"\\server\share\test.csv",
            ),
            (
                "//server/share/test.sofa",
                "//server/share/test.wav",
                "//server/share/test.csv",
            ),
            (
                r"\\?\UNC\server\share\test.sofa",
                r"\\?\UNC\server\share\test.wav",
                r"\\?\UNC\server\share\test.csv",
            ),
            (
                r"\\?\Volume{00000000-0000-0000-0000-000000000000}\test.sofa",
                r"\\?\Volume{00000000-0000-0000-0000-000000000000}\test.wav",
                r"\\?\Volume{00000000-0000-0000-0000-000000000000}\test.csv",
            ),
            (r"\\.\C:\test.sofa", r"\\.\C:\test.wav", r"\\.\C:\test.csv"),
            (
                too_long_sofa.as_str(),
                too_long_wav.as_str(),
                too_long_csv.as_str(),
            ),
        ] {
            assert_invalid_input(
                ProfileKind::Sofa.validate(bad_sofa),
                "Unsafe local profile path",
                bad_sofa,
            );
            assert_invalid_input(
                ProfileKind::Brir.validate(bad_wav),
                "Unsafe local profile path",
                bad_wav,
            );
            assert_invalid_input(
                ProfileKind::HptfFir.validate(bad_wav),
                "Unsafe local profile path",
                bad_wav,
            );
            assert_invalid_input(
                validate_local_file(bad_csv, &["csv", "txt"]),
                "Unsafe local profile path",
                bad_csv,
            );
        }

        // Unsafe path components return "Unsafe local profile path" for HptfFir and validate_local_file.
        for component in [
            "sub/../file",
            "sub/./file",
            "test.bin:stream",
            "file\0",
            "NUL",
            "cOn .profile",
            "LPT³",
            "COM1.txt",
            "AUX/sub",
            "ends./sub",
            "ends /sub",
            "x?/file",
            "foo*/file",
            "file\n",
            "file|",
            "bad<name",
        ] {
            let hptf_path = format!("{root}/{component}.wav");
            assert_invalid_input(
                ProfileKind::HptfFir.validate(&hptf_path),
                "Unsafe local profile path",
                &hptf_path,
            );
            let local_path = format!("{root}/{component}.csv");
            assert_invalid_input(
                validate_local_file(&local_path, &["csv", "txt"]),
                "Unsafe local profile path",
                &local_path,
            );
        }
    }

    #[test]
    fn short_reads_and_growth_after_the_length_check_are_rejected() {
        let source = b"1234".as_slice();
        assert_eq!(read_sized(source, 4).unwrap(), source);
        assert_eq!(
            read_sized(source, 5).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            read_sized(source, 3).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(read_sized(source, u64::MAX).is_err());
    }

    #[test]
    fn both_profiles_reject_oversized_files_before_decoding() {
        let dir = working_dir("oversize");
        for (kind, name) in [(ProfileKind::Sofa, "a.sofa"), (ProfileKind::Brir, "b.wav")] {
            let path = dir.join(name);
            File::create(&path)
                .unwrap()
                .set_len(MAX_PROFILE_BYTES + 1)
                .unwrap();
            let error = kind.read(path.to_str().unwrap()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("128 MiB"));
            fs::remove_file(path).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn approved_handle_cannot_be_redirected_to_a_different_file() {
        let dir = working_dir("handle");
        let file = dir.join("听音室.WAV");
        let other = dir.join("replacement.wav");
        fs::write(&file, b"approved").unwrap();
        fs::write(&other, b"other").unwrap();
        let name = file.to_str().unwrap();
        assert_eq!(ProfileKind::Brir.read(name).unwrap(), b"approved");
        let approved = open_profile(name).unwrap();
        #[cfg(windows)]
        {
            assert!(fs::rename(&other, &file).is_err());
            assert!(File::options().write(true).open(&file).is_err());
            fs::remove_file(&other).unwrap();
        }
        #[cfg(not(windows))]
        fs::rename(&other, &file).unwrap();
        assert_eq!(read_bounded(approved).unwrap(), b"approved");
        fs::hard_link(&file, &other).unwrap();
        assert!(ProfileKind::Brir.read(name).is_err());
        fs::remove_file(&other).unwrap();
        assert!(ProfileKind::Brir.read(name).is_ok());
        #[cfg(windows)]
        let symlink = std::os::windows::fs::symlink_file(&file, &other);
        #[cfg(unix)]
        let symlink = std::os::unix::fs::symlink(&file, &other);
        match symlink {
            Ok(()) => {
                assert_eq!(fs::read(&other).unwrap(), fs::read(&file).unwrap());
                assert!(ProfileKind::Brir.read(other.to_str().unwrap()).is_err());
                fs::remove_file(other).unwrap();
            }
            // Standard Windows accounts without Developer Mode can create
            // junctions and hard links, but cannot create file symlinks.
            #[cfg(windows)]
            Err(e) if e.raw_os_error() == Some(1314) => {
                eprintln!("Windows denied creation of the optional file symlink: {e}");
            }
            Err(e) => panic!("Failed to create file symlink: {e}"),
        }
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn rejects_a_linked_directory_even_if_target_and_extension_are_local() {
        let dir = working_dir("junction");
        let target = dir.join("target");
        let link = dir.join("linked");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("a.sofa"), b"test").unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // Directory junction creation does not require symlink privileges.
            let status = std::process::Command::new("cmd.exe")
                .current_dir(&dir)
                .args(["/d", "/c", "mklink", "/J", "linked", "target"])
                .creation_flags(0x0800_0000)
                .output()
                .unwrap();
            assert!(status.status.success(), "{status:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let read = |parent: &Path| ProfileKind::Sofa.read(parent.join("a.sofa").to_str().unwrap());
        assert_eq!(read(&target).unwrap(), b"test");
        assert!(read(&link).is_err());
        #[cfg(windows)]
        fs::remove_dir(link).unwrap();
        #[cfg(unix)]
        fs::remove_file(link).unwrap();
        fs::remove_file(target.join("a.sofa")).unwrap();
        fs::remove_dir(target).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn read_local_file_confined_enforces_root_and_rejects_escapes_and_links() {
        let base = working_dir("confined-fr");
        let base_canon = fs::canonicalize(&base).unwrap();
        let allowed = base_canon.join("home");
        let nested = allowed.join("curves");
        let outside = base_canon.join("outside");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let inside_file = nested.join("hd600.csv");
        let outside_file = outside.join("secret.csv");
        fs::write(&inside_file, b"frequency,raw\n20,0\n1000,0\n20000,0\n").unwrap();
        fs::write(&outside_file, b"frequency,raw\n20,1\n1000,0\n20000,-1\n").unwrap();

        let bytes = read_local_file_confined(
            inside_file.to_str().unwrap(),
            &allowed,
            1024,
            &["csv", "txt"],
        )
        .unwrap();
        assert!(bytes.starts_with(b"frequency,raw"));

        // Outside allowed root must be rejected.
        let outside_err = read_local_file_confined(
            outside_file.to_str().unwrap(),
            &allowed,
            1024,
            &["csv", "txt"],
        )
        .unwrap_err();
        assert_eq!(outside_err.kind(), io::ErrorKind::PermissionDenied);

        // Sibling directory sharing the allowed-root string prefix (e.g. `home-evil` vs `home`)
        // must be rejected.
        let sibling_prefix_dir = base_canon.join("home-evil");
        fs::create_dir_all(&sibling_prefix_dir).unwrap();
        let sibling_prefix_file = sibling_prefix_dir.join("secret.csv");
        fs::write(
            &sibling_prefix_file,
            b"frequency,raw\n20,2\n1000,0\n20000,-2\n",
        )
        .unwrap();
        let sibling_prefix_err = read_local_file_confined(
            sibling_prefix_file.to_str().unwrap(),
            &allowed,
            1024,
            &["csv", "txt"],
        )
        .unwrap_err();
        assert_eq!(sibling_prefix_err.kind(), io::ErrorKind::PermissionDenied);

        // Traversal back outside allowed root must be rejected.
        let traversal = format!("{}/../outside/secret.csv", allowed.to_str().unwrap());
        assert!(read_local_file_confined(&traversal, &allowed, 1024, &["csv", "txt"]).is_err());

        // Linked directory inside allowed root pointing outside must be rejected.
        let linked_dir = allowed.join("linked-outside");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let allowed_cmd = normalize_windows_verbatim_drive(allowed.to_str().unwrap());
            let outside_cmd = normalize_windows_verbatim_drive(outside.to_str().unwrap());
            let status = std::process::Command::new("cmd.exe")
                .current_dir(allowed_cmd)
                .args(["/d", "/c", "mklink", "/J", "linked-outside", outside_cmd])
                .creation_flags(0x0800_0000)
                .output()
                .unwrap();
            assert!(status.status.success(), "{status:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &linked_dir).unwrap();

        assert!(
            read_local_file_confined(
                linked_dir.join("secret.csv").to_str().unwrap(),
                &allowed,
                1024,
                &["csv", "txt"],
            )
            .is_err()
        );

        // Linked allowed root itself must be rejected.
        let linked_root = base_canon.join("linked-home");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let base_cmd = normalize_windows_verbatim_drive(base_canon.to_str().unwrap());
            let allowed_cmd = normalize_windows_verbatim_drive(allowed.to_str().unwrap());
            let status = std::process::Command::new("cmd.exe")
                .current_dir(base_cmd)
                .args(["/d", "/c", "mklink", "/J", "linked-home", allowed_cmd])
                .creation_flags(0x0800_0000)
                .output()
                .unwrap();
            assert!(status.status.success(), "{status:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&allowed, &linked_root).unwrap();

        assert!(
            read_local_file_confined(
                inside_file.to_str().unwrap(),
                &linked_root,
                1024,
                &["csv", "txt"],
            )
            .is_err()
        );

        // Hardlink inside allowed root pointing to an outside file must be rejected.
        let hardlink_file = allowed.join("hardlinked.csv");
        fs::hard_link(&outside_file, &hardlink_file).unwrap();
        assert!(
            read_local_file_confined(
                hardlink_file.to_str().unwrap(),
                &allowed,
                1024,
                &["csv", "txt"],
            )
            .is_err()
        );
        let _ = fs::remove_file(&hardlink_file);

        // On POSIX, case-mismatched sibling directories must not match allowed root.
        #[cfg(unix)]
        {
            let upper_root = base_canon.join("Home");
            let lower_sibling = base_canon.join("home");
            if fs::create_dir(&upper_root).is_ok() && fs::create_dir(&lower_sibling).is_ok() {
                let sibling_file = lower_sibling.join("secret.csv");
                fs::write(&sibling_file, b"20,9\n").unwrap();
                let err = read_local_file_confined(
                    sibling_file.to_str().unwrap(),
                    &upper_root,
                    1024,
                    &["csv", "txt"],
                )
                .unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            }
        }

        #[cfg(windows)]
        {
            let _ = fs::remove_dir(&linked_dir);
            let _ = fs::remove_dir(&linked_root);
        }
        #[cfg(unix)]
        {
            let _ = fs::remove_file(&linked_dir);
            let _ = fs::remove_file(&linked_root);
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(not(windows))]
    #[test]
    fn canonicalize_allowed_root_terminates_at_posix_filesystem_root() {
        let canonical = canonicalize_allowed_root(Path::new("/")).unwrap();
        assert_eq!(canonical, PathBuf::from("/"));
    }

    #[cfg(not(windows))]
    #[test]
    fn is_strictly_within_root_enforces_posix_separator_boundary() {
        assert!(is_strictly_within_root(
            Path::new("/tmp/home"),
            Path::new("/tmp/home/ok.csv"),
        ));
        assert!(is_strictly_within_root(
            Path::new("/tmp/home/"),
            Path::new("/tmp/home/ok.csv"),
        ));
        assert!(is_strictly_within_root(
            Path::new("/"),
            Path::new("/ok.csv"),
        ));
        assert!(!is_strictly_within_root(
            Path::new("/tmp/home"),
            Path::new("/tmp/home-evil/secret.csv"),
        ));
        assert!(!is_strictly_within_root(
            Path::new("/tmp/home/"),
            Path::new("/tmp/home-evil/secret.csv"),
        ));
        assert!(!is_strictly_within_root(
            Path::new("/tmp/home"),
            Path::new("/tmp/home"),
        ));
        assert!(!is_strictly_within_root(
            Path::new("/tmp/home/"),
            Path::new("/tmp/home"),
        ));
        assert!(!is_strictly_within_root(Path::new("/"), Path::new("/")));
    }
}
