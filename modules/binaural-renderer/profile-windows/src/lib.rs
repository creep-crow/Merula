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

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetFinalPathNameByHandleW(
        handle: *mut c_void,
        buffer: *mut u16,
        size: u32,
        flags: u32,
    ) -> u32;
    fn GetFileInformationByHandleEx(
        handle: *mut c_void,
        class: i32,
        output: *mut FileStandardInfo,
        size: u32,
    ) -> i32;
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
            &mut info,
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
