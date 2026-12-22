//! A closed window, told apart from a crash.
//!
//! Closing the terminal, a dropped connection and `kill` arrive as SIGHUP or
//! SIGTERM. When the signal is ignored, or comes late, what is left is a
//! terminal that only answers an error or the end of input. Either way pica
//! leaves in order. A panic, SIGKILL and power loss never get here.
use std::io;

#[cfg(unix)]
mod imp {
    use std::{
        io, mem, ptr,
        sync::atomic::{AtomicI32, Ordering},
        time::Duration,
    };

    /// Seconds to leave in before the system ends the process. Only a disk or
    /// a terminal that has stopped answering takes this long.
    const PATIENCE: u32 = 10;

    /// The first signal that asked pica to leave, or 0.
    static SIGNAL: AtomicI32 = AtomicI32::new(0);

    /// Runs inside whatever the signal interrupted, so it may only touch the
    /// atomic and call `alarm` and `raise`, which are safe there.
    extern "C" fn note(signal: libc::c_int) {
        if SIGNAL
            .compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            // The wait for input goes on after a signal, except for one that
            // may mean a new window size. Some terminals kill what has not
            // left within a moment, so there is no time to sit it out.
            // SAFETY: both are async-signal-safe and have no preconditions.
            unsafe {
                libc::alarm(PATIENCE);
                libc::raise(libc::SIGWINCH);
            }
        }
    }

    pub fn watch() {
        for signal in [libc::SIGHUP, libc::SIGTERM] {
            // SAFETY: both structures are plain data, valid when zeroed, and
            // outlive the calls; the handler is async-signal-safe.
            unsafe {
                let mut before: libc::sigaction = mem::zeroed();
                if libc::sigaction(signal, ptr::null(), &mut before) != 0
                    || before.sa_sigaction == libc::SIG_IGN
                {
                    // A parent that ignores a signal for us, as nohup does
                    // with SIGHUP, means it.
                    continue;
                }
                let mut action: libc::sigaction = mem::zeroed();
                let handler: extern "C" fn(libc::c_int) = note;
                action.sa_sigaction = handler as *const () as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, ptr::null_mut());
            }
        }
    }

    pub fn signal() -> Option<i32> {
        match SIGNAL.load(Ordering::SeqCst) {
            0 => None,
            signal => Some(signal),
        }
    }

    pub fn terminal_gone() -> bool {
        // Another program reading the same terminal could empty it between
        // the two calls in `at_end`. A closed terminal stays closed.
        for _ in 0..3 {
            if !at_end(libc::STDOUT_FILENO) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }

    /// Whether `file` is ready to read and has nothing to give: the end of
    /// input, or an error. `select` rather than `poll`, which on macOS does
    /// not take every terminal device.
    pub(super) fn at_end(file: libc::c_int) -> bool {
        readable(file, Duration::ZERO) && unread(file) == 0
    }

    /// How many bytes `file` has to read; none where it cannot tell.
    pub fn unread(file: libc::c_int) -> usize {
        let mut bytes: libc::c_int = 0;
        // SAFETY: `bytes` outlives the call that writes to it.
        match unsafe { libc::ioctl(file, libc::FIONREAD as _, &mut bytes) } {
            0 => bytes.try_into().unwrap_or(0),
            _ => 0,
        }
    }

    /// Wait until `file` has something to read, or nothing more to give.
    /// False when it has not by the end of `most`, or a signal came.
    pub fn readable(file: libc::c_int, most: Duration) -> bool {
        // SAFETY: `file` is a small open descriptor, and every pointer is to
        // a local that outlives its call.
        unsafe {
            let mut files: libc::fd_set = mem::zeroed();
            libc::FD_ZERO(&mut files);
            libc::FD_SET(file, &mut files);
            let mut most = libc::timeval {
                tv_sec: most.as_secs() as _,
                tv_usec: most.subsec_micros() as _,
            };
            let none = ptr::null_mut();
            libc::select(file + 1, &mut files, none, none, &mut most) > 0
        }
    }

    pub fn lost(error: &io::Error) -> bool {
        matches!(
            error.raw_os_error(),
            Some(libc::EIO | libc::ENXIO | libc::ENODEV | libc::ENOTTY | libc::EBADF)
        )
    }

    /// The status a shell reports for a program ended by `signal`.
    pub fn status() -> i32 {
        128 + signal().unwrap_or(libc::SIGHUP)
    }
}

#[cfg(not(unix))]
mod imp {
    use std::io;
    pub fn watch() {}
    pub fn signal() -> Option<i32> {
        None
    }
    pub fn terminal_gone() -> bool {
        false
    }
    pub fn lost(_: &io::Error) -> bool {
        false
    }
    pub fn status() -> i32 {
        1
    }
}

#[cfg(unix)]
pub use imp::{readable, unread};
pub use imp::{status, watch};

/// Whether the window is closing or already gone. Cheap enough to ask
/// between events.
pub fn closing() -> bool {
    imp::signal().is_some() || imp::terminal_gone()
}

/// Whether `error`, from reading or drawing on the terminal, means that it
/// is gone. Any other error is a fault, and is treated as a crash.
pub fn lost(error: &io::Error) -> bool {
    imp::lost(error) || closing()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{io::Write, os::fd::AsRawFd};

    #[test]
    fn the_end_of_input_is_told_from_silence_and_from_waiting_input() {
        let (reader, mut writer) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(!imp::at_end(reader.as_raw_fd()), "nothing typed yet");
        writer.write_all(b"typed").unwrap();
        assert!(!imp::at_end(reader.as_raw_fd()), "input is waiting");
        let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(writer);
        assert!(imp::at_end(reader.as_raw_fd()));
    }

    #[test]
    fn only_a_missing_terminal_counts_as_a_closed_window() {
        assert!(lost(&io::Error::from_raw_os_error(libc::EIO)));
        for fault in [libc::EAGAIN, libc::ENOMEM, libc::EINVAL] {
            assert!(!imp::lost(&io::Error::from_raw_os_error(fault)));
        }
        assert!(!imp::lost(&io::Error::other("a fault of our own")));
    }
}
