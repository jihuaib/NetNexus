//! Optional OS counters. The sampled resident high-water mark is the fallback
//! where a lifetime peak is unavailable (notably macOS child processes).
use super::Counters;

#[cfg(target_os = "macos")]
pub fn augment(pid: u32, counters: &mut Counters) {
    use std::mem::MaybeUninit;

    // SAFETY: the buffer type matches the requested RUSAGE_INFO_V2 layout.
    // Each syscall initializes its own output buffer only on success.
    unsafe {
        let mut usage = MaybeUninit::<libc::rusage_info_v2>::uninit();
        if libc::proc_pid_rusage(pid as _, libc::RUSAGE_INFO_V2, usage.as_mut_ptr().cast()) == 0 {
            // Chromium reports all interrupt wakeups, including those that did not wake the CPU package.
            counters.wakeups = Some(usage.assume_init().ri_interrupt_wkups);
        }
        if pid == std::process::id() {
            let mut host = MaybeUninit::<libc::rusage>::uninit();
            if libc::getrusage(libc::RUSAGE_SELF, host.as_mut_ptr()) == 0 {
                counters.peak = counters
                    .peak
                    .max(host.assume_init().ru_maxrss.max(0) as u64);
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub fn augment(pid: u32, counters: &mut Counters) {
    if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
        const KIB_BYTES: u64 = 1024;
        let field = |prefix: &str| {
            status.lines().find_map(|line| {
                line.strip_prefix(prefix)?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        };
        if let Some(kib) = field("VmHWM:") {
            counters.peak = counters.peak.max(kib.saturating_mul(KIB_BYTES));
        }
        // Chromium's Linux GetIdleWakeupsPerSecond uses voluntary context switches.
        counters.wakeups = field("voluntary_ctxt_switches:");
    }
}

#[cfg(windows)]
pub fn augment(pid: u32, counters: &mut Counters) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };

    // SAFETY: query a validated app PID with read-only rights, using the extended
    // counter layout and matching byte size. The handle is closed on all paths.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return;
        }
        let mut info = PROCESS_MEMORY_COUNTERS_EX::default();
        info.cb = std::mem::size_of_val(&info) as u32;
        let ok = K32GetProcessMemoryInfo(handle, (&raw mut info).cast(), info.cb);
        CloseHandle(handle);
        if ok != 0 {
            counters.peak = counters.peak.max(info.PeakWorkingSetSize as u64);
            counters.private = Some(info.PrivateUsage as u64);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn augment(_pid: u32, _counters: &mut Counters) {}
