//! New contents for a file, on their way to its place. A crash, a full disk
//! or another program writing to the file at that very moment leaves either
//! version whole, and as little else as the system allows.
use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use tempfile::{Builder, TempPath};

pub struct Replacement {
    file: fs::File,
    /// Its name in the folder, where a file cannot do without one.
    named: Option<TempPath>,
}

impl Replacement {
    /// Start a file that will go somewhere in `folder`: private, or for a
    /// `new` one with the usual mode after the umask, like other editors.
    pub fn new(folder: &Path, new: bool) -> io::Result<Self> {
        let mode = if new { 0o666 } else { 0o600 };
        #[cfg(target_os = "linux")]
        if let Some(file) = linux::unnamed(folder, mode) {
            return Ok(Self { file, named: None });
        }
        let mut builder = Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(mode));
        }
        #[cfg(not(unix))]
        let _ = mode;
        let (file, path) = builder.tempfile_in(folder)?.into_parts();
        Ok(Self {
            file,
            named: Some(path),
        })
    }

    pub fn write(&mut self, contents: &[u8]) -> io::Result<()> {
        self.file.write_all(contents)
    }

    pub fn file(&self) -> &fs::File {
        &self.file
    }

    /// Go where nothing is yet, and only there.
    pub fn create(self, target: &Path) -> io::Result<()> {
        match self.named {
            Some(path) => path.persist_noclobber(target).map_err(|error| error.error),
            #[cfg(target_os = "linux")]
            None => linux::link(&self.file, target),
            #[cfg(not(target_os = "linux"))]
            None => unreachable!("only Linux has files without a name"),
        }
    }

    /// Take the place of `target`. `check` sees the file that was there, which
    /// may have changed up to this very moment. If it objects, that file goes
    /// back and nothing has happened. Where two files cannot trade places the
    /// check has to be left out.
    pub fn replace(
        self,
        target: &Path,
        check: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let path = match self.named {
            Some(path) => path,
            #[cfg(target_os = "linux")]
            None => {
                let folder = target.parent().filter(|path| !path.as_os_str().is_empty());
                Builder::new()
                    .make_in(folder.unwrap_or(Path::new(".")), |path| {
                        linux::link(&self.file, path)
                    })?
                    .into_temp_path()
            }
            #[cfg(not(target_os = "linux"))]
            None => unreachable!("only Linux has files without a name"),
        };
        #[cfg(test)]
        tests::MEANWHILE.with_borrow_mut(|act| act.take().map(|act| act(target)));
        match exchange(&path, target) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(error),
            Err(_) => return path.persist(target).map_err(|error| error.error),
        }
        check(&path).inspect_err(|_| {
            if exchange(&path, target).is_err() {
                // What someone else wrote is worth more than a tidy folder.
                let _ = path.keep();
            }
        })
    }
}

/// Have two files trade places in one step.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn exchange(one: &Path, other: &Path) -> io::Result<()> {
    let (one, other) = (terminated(one)?, terminated(other)?);
    // SAFETY: both paths are NUL-terminated and outlive the call.
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            one.as_ptr(),
            libc::AT_FDCWD,
            other.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(one.as_ptr(), other.as_ptr(), libc::RENAME_SWAP) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn exchange(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(unix)]
fn terminated(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::ffi::CString::new(path.as_os_str().as_bytes())?)
}

#[cfg(target_os = "linux")]
mod linux {
    use super::terminated;
    use std::{
        fs, io,
        os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
        path::Path,
    };

    /// A file with no name yet, which the system removes if pica ends before
    /// it gets one. Not every file system has them, and it takes /proc to
    /// name one.
    pub fn unnamed(folder: &Path, mode: u32) -> Option<fs::File> {
        let mut options = fs::OpenOptions::new();
        options.write(true).mode(mode).custom_flags(libc::O_TMPFILE);
        let file = options.open(folder).ok()?;
        Path::new(&handle(&file)).exists().then_some(file)
    }

    /// Name it. Fails if there is something of that name.
    pub fn link(file: &fs::File, name: &Path) -> io::Result<()> {
        let (handle, name) = (terminated(Path::new(&handle(file)))?, terminated(name)?);
        // SAFETY: both paths are NUL-terminated and outlive the call.
        let result = unsafe {
            libc::linkat(
                libc::AT_FDCWD,
                handle.as_ptr(),
                libc::AT_FDCWD,
                name.as_ptr(),
                libc::AT_SYMLINK_FOLLOW,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn handle(file: &fs::File) -> String {
        format!("/proc/self/fd/{}", file.as_raw_fd())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::RefCell;

    type Act = Box<dyn FnOnce(&Path)>;
    thread_local! {
        /// What another program does to the file in the last instant before
        /// this thread replaces it.
        pub static MEANWHILE: RefCell<Option<Act>> = const { RefCell::new(None) };
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// `named` from the start, or without a name where the system can.
    fn start(folder: &Path, named: bool) -> Replacement {
        if !named {
            return Replacement::new(folder, false).unwrap();
        }
        let (file, path) = Builder::new().tempfile_in(folder).unwrap().into_parts();
        let named = Some(path);
        Replacement { file, named }
    }

    #[test]
    fn a_replacement_takes_its_place_only_if_what_was_there_may_go() {
        let folder = tempfile::tempdir().unwrap();
        let target = folder.path().join("notes.md");
        for named in [true, false] {
            let mut replacement = start(folder.path(), named);
            fs::write(&target, "before").unwrap();
            replacement.write(b"after").unwrap();
            replacement
                .replace(&target, |was| {
                    assert_eq!(fs::read(was).unwrap(), b"before");
                    assert_eq!(fs::read(&target).unwrap(), b"after");
                    Ok(())
                })
                .unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"after");
            assert_eq!(names(folder.path()), ["notes.md"]);
        }
        for named in [true, false] {
            let mut replacement = start(folder.path(), named);
            fs::write(&target, "someone else's").unwrap();
            let theirs = fs::File::open(&target).unwrap().metadata().unwrap();
            replacement.write(b"after").unwrap();
            let error = replacement
                .replace(&target, |_| Err(io::Error::other("changed")))
                .unwrap_err();
            assert_eq!(error.to_string(), "changed");
            assert_eq!(fs::read(&target).unwrap(), b"someone else's");
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let now = fs::metadata(&target).unwrap();
                assert_eq!(now.ino(), theirs.ino(), "the very same file is back");
            }
            #[cfg(not(unix))]
            let _ = theirs;
            assert_eq!(names(folder.path()), ["notes.md"]);
        }
        for named in [true, false] {
            let replacement = start(folder.path(), named);
            let gone = folder.path().join("gone.md");
            let error = replacement.replace(&gone, |_| Ok(())).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
            assert_eq!(names(folder.path()), ["notes.md"]);
        }
    }

    #[test]
    fn a_new_file_never_takes_the_place_of_another() {
        let folder = tempfile::tempdir().unwrap();
        let target = folder.path().join("notes.md");
        for named in [true, false] {
            let mut replacement = start(folder.path(), named);
            replacement.write(b"new").unwrap();
            replacement.create(&target).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"new");
            for named in [true, false] {
                let replacement = start(folder.path(), named);
                let error = replacement.create(&target).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            }
            assert_eq!(names(folder.path()), ["notes.md"]);
            fs::remove_file(&target).unwrap();
        }
    }

    /// Nothing of a save shows in the folder until it is complete, so a crash
    /// in the middle has nothing to leave there.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unfinished_replacement_has_no_name() {
        let folder = tempfile::tempdir().unwrap();
        let mut replacement = Replacement::new(folder.path(), false).unwrap();
        replacement.write(b"half of it").unwrap();
        if replacement.named.is_none() {
            assert!(names(folder.path()).is_empty());
        }
    }
}
