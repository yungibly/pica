//! Processor time, for tests that notice when work grows out of hand. The
//! clock on the wall also counts what other programs do on a busy machine.
use std::time::Duration;

/// The processor time `work` takes on this thread.
pub fn spent(work: impl FnOnce()) -> Duration {
    let start = so_far();
    work();
    so_far() - start
}

#[cfg(unix)]
fn so_far() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid place to write one `timespec`.
    let result = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(not(unix))]
fn so_far() -> Duration {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}
