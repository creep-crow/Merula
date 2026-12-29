//! Shared by the renderer integration test and Croksor's product-stage test.
//! All probes are scoped to the calling thread. Timing is diagnostic only:
//! unpaced stress does not measure a device deadline or MMCSS scheduling.
use super::allocations;
use std::time::Instant;

pub const WARMUP: usize = 64;
// Nine full 128-packet schedules leave room for removal/re-entry while
// retaining more than 1,000 measured packets at the full source count.
pub const BLOCKS: usize = 9 * 128;
pub const FRAMES: usize = 480;
pub const OBJECTS: usize = 160;

// Win32 records a bit per wait *reason* since the last read, not a count of
// events. One nonempty mask therefore means at least one blocking wait in that
// block. We only assert zero such blocks. Preemptions and page faults remain
// visible in the raw bitmap but are not mislabelled as waiting for a lock.
#[cfg(windows)]
mod dispatch {
    use std::{
        ffi::c_void,
        sync::{Barrier, Mutex},
        thread,
        time::Duration,
    };

    type Handle = *mut c_void;

    // WinNT.h PERFORMANCE_DATA_VERSION 1, MAX_HW_COUNTERS 16. No hardware
    // counter is requested. Supplying the entire structure is mandatory.
    #[repr(C)]
    #[derive(Default)]
    struct Data {
        size: u16,
        version: u8,
        counters: u8,
        switches: u32,
        wait_reasons: u64,
        cycles: u64,
        retries: u32,
        reserved: u32,
        hardware: [[u64; 2]; 16],
    }
    const _: () = assert!(size_of::<Data>() == 288);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> Handle;
        fn EnableThreadProfiling(
            thread: Handle,
            flags: u32,
            hardware: u64,
            data: *mut Handle,
        ) -> u32;
        fn ReadThreadProfilingData(profile: Handle, flags: u32, result: *mut Data) -> u32;
        fn DisableThreadProfiling(profile: Handle) -> u32;
    }

    // KWAIT_REASON: UserRequest, WrUserRequest, WrKeyedEvent, WrResource,
    // WrPushLock, WrMutex, WrFastMutex, WrGuardedMutex, WrAlertByThreadId,
    // plus the user-mode yield and delay reasons. Includes event/futex waits,
    // scheduler yields and sleeps, not just explicitly named kernel mutexes.
    const SYNCHRONIZATION: u64 = (1 << 6)
        | (1 << 13)
        | (1 << 21)
        | (1 << 27)
        | (1 << 28)
        | (1 << 29)
        | (1 << 34)
        | (1 << 35)
        | (1 << 37)
        // DelayExecution = 4, WrDelayExecution = 11,
        // WrYieldExecution = 33.
        | (1 << 4)
        | (1 << 11)
        | (1 << 33);
    const DISPATCH: u32 = 1;

    struct Profile(Handle);

    impl Drop for Profile {
        fn drop(&mut self) {
            // SAFETY: successful EnableThreadProfiling created this handle
            // for this thread and no other code takes ownership of it.
            unsafe { DisableThreadProfiling(self.0) };
        }
    }

    impl Profile {
        fn read(&self) -> u64 {
            let mut data = Data {
                size: size_of::<Data>() as u16,
                version: 1,
                ..Default::default()
            };
            // SAFETY: the buffer has the v1 size and layout and remains
            // exclusively borrowed for this synchronous read.
            let code = unsafe { ReadThreadProfilingData(self.0, DISPATCH, &mut data) };
            assert_eq!(code, 0, "ReadThreadProfilingData failed");
            data.wait_reasons
        }

        fn calibrated() -> Option<Self> {
            let mut handle = std::ptr::null_mut();
            // SAFETY: the pseudo-handle names only this test thread. Win32
            // writes one owned handle to live storage on success.
            let code =
                unsafe { EnableThreadProfiling(GetCurrentThread(), DISPATCH, 0, &mut handle) };
            if code != 0 {
                eprintln!("G8 thread wait profiling unavailable, Win32 error {code}");
                return None;
            }
            let profile = Self(handle);
            // Positive control on the same thread. Drop a previous sample
            // *after* the rendezvous so a barrier wait cannot pass the test.
            let lock = Mutex::new(());
            let ready = Barrier::new(2);
            // A very late wake can miss the contested interval on a busy CI
            // host. Retry only the positive control, never a measured block.
            for delay in [10, 25, 75] {
                let observed = thread::scope(|scope| {
                    scope.spawn(|| {
                        let _held = lock.lock().unwrap();
                        ready.wait();
                        thread::sleep(Duration::from_millis(delay));
                    });
                    ready.wait();
                    profile.read();
                    drop(lock.lock().unwrap());
                    profile.read()
                });
                if observed & SYNCHRONIZATION != 0 {
                    return Some(profile);
                }
            }
            panic!("Windows wait probe did not detect a contended mutex")
        }
    }

    pub struct Waits {
        profile: Option<Profile>,
        pub bitmap: u64,
        pub blocks: Option<usize>,
        pub interrupted: usize,
    }
    impl Waits {
        pub fn new() -> Self {
            let profile = Profile::calibrated();
            let blocks = profile.as_ref().map(|_| 0);
            Self {
                profile,
                bitmap: 0,
                blocks,
                interrupted: 0,
            }
        }
        pub fn begin(&self) {
            if let Some(profile) = &self.profile {
                profile.read();
            }
        }
        pub fn end(&mut self) {
            if let (Some(profile), Some(blocks)) = (&self.profile, &mut self.blocks) {
                let reasons = profile.read();
                self.bitmap |= reasons;
                *blocks += usize::from(reasons & SYNCHRONIZATION != 0);
                self.interrupted += usize::from(reasons != 0);
            }
        }
    }
}

pub struct Probe {
    allocs: usize,
    frees: usize,
    samples: Vec<(u64, usize)>,
    #[cfg(windows)]
    waits: dispatch::Waits,
}

impl Probe {
    pub fn new() -> Self {
        allocations::start();
        allocations::assert_none();
        Self {
            allocs: 0,
            frees: 0,
            samples: Vec::with_capacity(BLOCKS),
            #[cfg(windows)]
            waits: dispatch::Waits::new(),
        }
    }

    pub fn measure(&mut self, index: usize, requested_mode: usize, render: impl FnOnce()) {
        if index < WARMUP {
            render();
            return;
        }
        allocations::start();
        #[cfg(windows)]
        self.waits.begin();
        let start = Instant::now();
        render();
        let elapsed = start.elapsed().as_nanos() as u64;
        #[cfg(windows)]
        self.waits.end();
        let (a, f) = allocations::finish();
        self.allocs += a;
        self.frees += f;
        self.samples.push((elapsed, requested_mode));
    }

    // Samples are sorted at report time. Include transitions in the newly
    // requested mode so they cannot disappear from the worst-case figure.
    fn mode_summary(&self, mode: usize, name: &str) -> String {
        let times: Vec<_> = self
            .samples
            .iter()
            .filter_map(|&(time, m)| (m == mode).then_some(time))
            .collect();
        let n = times.len();
        assert!(n > 250);
        let p50 = times[n.div_ceil(2) - 1];
        let p99 = times[(n * 99).div_ceil(100) - 1];
        let late = times.iter().filter(|&&t| t >= 10_000_000).count();
        format!(
            "\"{name}\":{{\"n\":{n},\"p50_ns\":{p50},\"p99_ns\":{p99},\
             \"max_ns\":{},\"ge_10ms\":{late}}}",
            times[n - 1]
        )
    }

    pub fn report(mut self, path: &str, full: usize, switches: usize, replacements: usize) {
        let count = self.samples.len();
        assert_eq!(count, BLOCKS);
        assert!((1_000..count).contains(&full) && switches > 0);
        self.samples.sort_unstable();
        let worst = self.samples[count - 1].0;
        let p999 = self.samples[(count * 999).div_ceil(1000) - 1].0;
        let over = self
            .samples
            .iter()
            .filter(|&&(t, _)| t >= 10_000_000)
            .count();
        let modes = ["crossfeed", "hybrid", "brir"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| self.mode_summary(i, name))
            .collect::<Vec<_>>()
            .join(",");
        #[cfg(windows)]
        let (waits, bitmap, interrupted) =
            (self.waits.blocks, self.waits.bitmap, self.waits.interrupted);
        #[cfg(not(windows))]
        let (waits, bitmap, interrupted) = (None::<usize>, 0_u64, 0usize);
        let (value, mask, dispatches, scope) = match waits {
            Some(n) => (
                n.to_string(),
                bitmap.to_string(),
                interrupted.to_string(),
                "windows_dispatch_wait_blocks",
            ),
            None => (
                "null".to_owned(),
                "null".to_owned(),
                "null".to_owned(),
                "unavailable",
            ),
        };
        println!(
            "G8_JSON {{\"path\":\"{path}\",\"warmup\":{WARMUP},\"blocks\":{count},\
             \"frames\":{FRAMES},\"objects\":{OBJECTS},\"beds\":17,\"full_blocks\":{full},\
             \"mode_switches\":{switches},\"resource_replacements\":{replacements},\
             \"allocations\":{},\"deallocations\":{},\"lock_waits\":{value},\
             \"lock_scope\":\"{scope}\",\"wait_reason_bitmap\":{mask},\
             \"blocks_with_dispatch\":{dispatches},\"unpaced_by_request\":{{{modes}}},\
             \"unpaced_p999_ns\":{p999},\"unpaced_max_ns\":{worst},\"unpaced_ge_10ms\":{over}}}",
            self.allocs, self.frees
        );
        assert_eq!((self.allocs, self.frees), (0, 0), "{path} render heap");
        if let Some(n) = waits {
            assert_eq!(n, 0, "{path} blocking waits, reason bitmap {bitmap:#x}");
        }
    }
}

// 32-bit IEEE float WAVs. The 16-channel Impulcifer layout is FL, FR, FC,
// LFE, BL, BR, SL, SR with an ear pair per emitter. The LFE pair is silent.
pub fn wav(multichannel: bool) -> Vec<u8> {
    let (channels, taps) = if multichannel {
        (16_u32, 16_384)
    } else {
        (4, 512)
    };
    let bytes = channels * 4 * taps;
    let mut data = b"RIFF".to_vec();
    data.extend((36 + bytes).to_le_bytes());
    data.extend(b"WAVEfmt ");
    data.extend(16_u32.to_le_bytes());
    data.extend(3_u16.to_le_bytes());
    data.extend((channels as u16).to_le_bytes());
    data.extend(48_000_u32.to_le_bytes());
    data.extend((48_000 * channels * 4).to_le_bytes());
    data.extend(((channels * 4) as u16).to_le_bytes());
    data.extend(32_u16.to_le_bytes());
    data.extend(b"data");
    data.extend(bytes.to_le_bytes());
    let mut state = 1_u32;
    for t in 0..taps {
        for channel in 0..channels {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let amplitude = if channel / 2 == 3 {
                0.
            } else if t == 10 + channel {
                if channel % 3 == 0 { 0.65 } else { 0.35 }
            } else if t > 50 {
                (state as i32 as f32 / i32::MAX as f32)
                    * 0.004
                    * (-7. * t as f32 / taps as f32).exp()
            } else {
                0.
            };
            data.extend(amplitude.to_le_bytes());
        }
    }
    data
}

#[cfg(windows)]
#[path = "../../examples/support/mmcss.rs"]
mod mmcss;

#[cfg(windows)]
pub mod timing {
    use super::mmcss;
    use std::{
        ffi::c_void,
        time::{Duration, Instant},
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn GetCurrentProcessorNumber() -> u32;
        fn QueryThreadCycleTime(thread: *mut c_void, cycles: *mut u64) -> i32;
        fn SetThreadAffinityMask(thread: *mut c_void, mask: usize) -> usize;
    }

    fn cycles() -> u64 {
        let mut count = 0;
        // SAFETY: the output word stays live and the pseudo-handle is local.
        let ok = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut count) };
        assert_ne!(ok, 0);
        count
    }

    // Only the benchmark thread joins MMCSS and gets pinned. Drop restores
    // its original mask even if an assertion aborts a run.
    struct Affinity(usize, *mut c_void);
    impl Affinity {
        fn pin(cpu: u32) -> Self {
            let mask = 1_usize.checked_shl(cpu).expect("invalid CPU index");
            // SAFETY: SetThreadAffinityMask validates the requested CPU
            // against the process mask. No other thread or process is changed.
            let thread = unsafe { GetCurrentThread() };
            let previous = unsafe { SetThreadAffinityMask(thread, mask) };
            assert_ne!(previous, 0, "CPU {cpu} unavailable");
            Self(previous, thread)
        }
    }

    impl Drop for Affinity {
        fn drop(&mut self) {
            // SAFETY: thread-local pseudo-handle, previous non-empty mask.
            let restored = unsafe { SetThreadAffinityMask(self.1, self.0) };
            if !std::thread::panicking() {
                assert_ne!(restored, 0, "cannot restore thread affinity");
            }
        }
    }

    #[derive(Clone, Copy)]
    pub struct Sample {
        pub wall: u64,
        pub cycles: u64,
        pub late: u64,
    }

    const PERIOD: Duration = Duration::from_millis(10);
    pub const PERIOD_NS: u64 = PERIOD.as_nanos() as u64;

    pub struct Clock {
        cpu: Option<u32>,
        affinity: Option<Affinity>,
        task: Option<mmcss::Task>,
        due: Instant,
    }

    impl Clock {
        pub fn new(cpu: Option<u32>) -> Self {
            let task = cpu.map(|_| mmcss::Task::register());
            // MMCSS can choose a processor set during registration. Apply
            // the local pin afterwards, then unwind in reverse order.
            let affinity = cpu.map(Affinity::pin);
            Self {
                cpu,
                affinity,
                task,
                due: Instant::now(),
            }
        }

        pub fn measure(&mut self, render: impl FnOnce()) -> Sample {
            if self.cpu.is_some()
                && let Some(sleep) = self.due.checked_duration_since(Instant::now())
            {
                std::thread::sleep(sleep);
            }
            let before = cycles();
            let start = Instant::now();
            render();
            let wall = start.elapsed().as_nanos() as u64;
            let ticks = cycles().checked_sub(before).unwrap();
            let late = if let Some(cpu) = self.cpu {
                // SAFETY: this reads only the benchmark thread's processor.
                assert_eq!(unsafe { GetCurrentProcessorNumber() }, cpu);
                let late = start.saturating_duration_since(self.due).as_nanos() as u64;
                // Preserve the absolute timeline, including cascading misses.
                self.due += PERIOD;
                late
            } else {
                0
            };
            Sample {
                wall,
                cycles: ticks,
                late,
            }
        }

        pub fn finish(self) {
            drop(self.affinity);
            if let Some(task) = self.task {
                task.revert();
            }
        }
    }
}
