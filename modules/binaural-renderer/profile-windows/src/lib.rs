//! Win32 queries missing from stable std. Path policy and reads stay in nsp-binaural.
#![cfg(windows)]

use std::{ffi::c_void, fs::File, io, os::windows::io::AsRawHandle};

// FILE_STANDARD_INFO in winbase.h. The last two fields are BOOLEAN, not BOOL.
#[repr(C)]
#[derive(Default)]
struct FileStandardInfo {
    allocation_size: i64,
    end_of_file: i64,
    number_of_links: u32,
    delete_pending: u8,
    directory: u8,
}

#[repr(C)]
#[derive(Default)]
struct FileAttributeTagInfo {
    file_attributes: u32,
    reparse_tag: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetShortPathNameW(path: *const u16, out: *mut u16, count: u32) -> u32;
    fn GetFinalPathNameByHandleW(
        handle: *mut c_void,
        buffer: *mut u16,
        size: u32,
        flags: u32,
    ) -> u32;
    fn GetFileInformationByHandleEx(
        handle: *mut c_void,
        class: i32,
        output: *mut c_void,
        size: u32,
    ) -> i32;
}

/// Query the aliases assigned by this volume. A volume without 8.3 names
/// may return exactly the input. Never invent an alias by truncating a name.
pub fn short_path(path: &str) -> io::Result<String> {
    if !path.starts_with(r"\\?\") || path.contains('\0') || path.len() > 4096 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid DOS name",
        ));
    }
    let wide: Vec<_> = path.encode_utf16().chain([0]).collect();
    let mut buf = [0_u16; 1024 + 4 + 1];
    // SAFETY: wide has a trailing NUL and both nonoverlapping buffers remain
    // valid for the entire call. The length is expressed in UTF-16 units.
    let n =
        unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 {
        return Err(io::Error::last_os_error());
    }
    if n >= buf.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Alias too long",
        ));
    }
    String::from_utf16(&buf[..n]).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Also reject mapped network drives, unknown devices, and unavailable roots.
pub fn is_local_drive(letter: u8) -> bool {
    if !letter.is_ascii_alphabetic() {
        return false;
    }
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a live, NUL-terminated UTF-16 drive root for the call.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    matches!(kind, 2 | 3 | 5 | 6) // removable, fixed, CD-ROM, RAM disk
}

const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
// The CLOUD family uses bits 12..15 for its variant.  The low reparse-tag
// value remains 0x1A, so these are not a numerically contiguous range.
const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0x0000_F000;

fn is_cloud_reparse_tag(tag: u32) -> bool {
    tag & !IO_REPARSE_TAG_CLOUD_MASK == IO_REPARSE_TAG_CLOUD
}

/// Accept a hydrated OneDrive KFM cloud reparse point while rejecting links,
/// mount points, unknown tags, and placeholders that still need hydration.
/// The caller opens the handle with FILE_FLAG_OPEN_REPARSE_POINT, so this
/// query only inspects the already-approved handle and never follows a link.
pub fn is_hydrated_cloud_file(file: &File) -> io::Result<bool> {
    const FILE_ATTRIBUTE_TAG_INFO: i32 = 9;
    let mut info = FileAttributeTagInfo::default();
    // SAFETY: file owns the handle, and the output buffer has the exact
    // FILE_ATTRIBUTE_TAG_INFO layout required by the selected class.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ATTRIBUTE_TAG_INFO,
            (&mut info as *mut FileAttributeTagInfo).cast(),
            size_of::<FileAttributeTagInfo>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attrs = info.file_attributes;
    Ok(attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && attrs
            & (FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                | FILE_ATTRIBUTE_RECALL_ON_OPEN)
            == 0
        && is_cloud_reparse_tag(info.reparse_tag))
}

/// Return the normalized DOS name of a regular, single-link file. Never reopen by name.
pub fn single_link_path(file: &File) -> io::Result<String> {
    const FILE_STANDARD_INFO: i32 = 1;
    let mut info = FileStandardInfo::default();
    // SAFETY: file owns the handle throughout both calls. The buffer is writable
    // and its layout and byte count match the selected FILE_INFO_BY_HANDLE_CLASS.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_STANDARD_INFO,
            (&mut info as *mut FileStandardInfo).cast(),
            size_of::<FileStandardInfo>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if info.number_of_links != 1 || info.delete_pending != 0 || info.directory != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular file with one link",
        ));
    }
    // Paths accepted by the caller are at most 1024 UTF-8 bytes plus the DOS prefix.
    let mut path = [0u16; 1024 + 4 + 1];
    // SAFETY: capacity is in UTF-16 code units. Flags 0 request
    // FILE_NAME_NORMALIZED | VOLUME_NAME_DOS. Reject an insufficient buffer.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            path.as_mut_ptr(),
            path.len() as u32,
            0,
        )
    } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    if len >= path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Profile path too long",
        ));
    }
    String::from_utf16(&path[..len]).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::is_cloud_reparse_tag;

    #[test]
    fn recognizes_only_documented_cloud_reparse_tags() {
        assert!(is_cloud_reparse_tag(0x9000_001A));
        assert!(is_cloud_reparse_tag(0x9000_F01A));
        for tag in [
            0xA000_0003,
            0xA000_000C,
            0x9000_0019,
            0x9000_001B,
            0x9001_001A,
            0x1234_5678,
        ] {
            assert!(!is_cloud_reparse_tag(tag), "{tag:#x}");
        }
    }
}
