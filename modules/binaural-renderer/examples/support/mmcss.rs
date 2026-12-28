//! Registration applies to this benchmark thread only. Match the Croksor
//! unified render worker's Pro Audio class and AVRT_PRIORITY_NORMAL.
use std::{ffi::c_void, io, ptr::NonNull};

#[link(name = "avrt")]
unsafe extern "system" {
    fn AvSetMmThreadCharacteristicsW(name: *const u16, index: *mut u32) -> *mut c_void;
    fn AvSetMmThreadPriority(handle: *mut c_void, priority: i32) -> i32;
    fn AvRevertMmThreadCharacteristics(handle: *mut c_void) -> i32;
}

pub(super) struct Task(Option<NonNull<c_void>>);

impl Task {
    pub(super) fn register() -> Self {
        let name: Vec<_> = "Pro Audio\0".encode_utf16().collect();
        let mut index = 0;
        // SAFETY: The NUL-terminated name and writable index are both live
        // through the call. Only the calling thread acquires membership.
        let ptr = unsafe { AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut index) };
        let handle = NonNull::new(ptr)
            .unwrap_or_else(|| panic!("MMCSS registration failed: {}", io::Error::last_os_error()));
        let task = Self(Some(handle));
        // SAFETY: The handle is live and belongs to this thread.
        if unsafe { AvSetMmThreadPriority(handle.as_ptr(), 0) } == 0 {
            panic!("MMCSS priority failed: {}", io::Error::last_os_error());
        }
        task
    }

    fn release(&mut self) -> io::Result<()> {
        if let Some(handle) = self.0.take() {
            // SAFETY: NonNull keeps Task thread-local. Taking the handle
            // guarantees a single release on success or during unwinding.
            if unsafe { AvRevertMmThreadCharacteristics(handle.as_ptr()) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    pub(super) fn revert(mut self) {
        self.release().expect("MMCSS revert failed");
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        let _ = self.release();
    }
}
