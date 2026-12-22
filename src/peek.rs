//! Reads files the user has not opened, for the preview and the text search.
//! Only regular files are ever opened, so nothing here waits on a pipe or
//! wakes a device, and nothing larger than pica itself opens is read.
use crate::file_io::{Fingerprint, explain, open_regular_file};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

/// The size limit for opening a file. Past it, there is nothing to look at.
pub const MAX_BYTES: usize = crate::MAX_BYTES;

/// A NUL in this much of the start marks a binary before the rest is read.
const SNIFF_BYTES: u64 = 8 * 1024;

/// Why a file has no text to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Folder,
    /// A pipe, a socket, or a device.
    Special,
    TooLarge,
    Binary,
    /// Text of another encoding, which pica does not open.
    Encoding,
    Failed(String),
}

impl Refusal {
    /// A few plain words, without a period.
    pub fn note(&self) -> &str {
        match self {
            Self::Folder => "Folder",
            Self::Special => "Not an ordinary file",
            Self::TooLarge => "Too large to open",
            Self::Binary => "Binary file",
            Self::Encoding => "Not UTF-8 text",
            Self::Failed(reason) => reason,
        }
    }
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self::Failed(match error.kind() {
            io::ErrorKind::NotFound => "No longer there".to_owned(),
            io::ErrorKind::PermissionDenied => "No permission to read it".to_owned(),
            _ => explain(&error),
        })
    }
}

/// Which version of the file is on disk now, without opening it.
pub fn stamp(path: &Path) -> Result<Fingerprint, Refusal> {
    Ok(Fingerprint::of(&ordinary(path)?))
}

fn ordinary(path: &Path) -> Result<fs::Metadata, Refusal> {
    let metadata = fs::metadata(path)?;
    if metadata.is_dir() {
        return Err(Refusal::Folder);
    }
    if !metadata.is_file() {
        return Err(Refusal::Special);
    }
    if metadata.len() > MAX_BYTES as u64 {
        return Err(Refusal::TooLarge);
    }
    Ok(metadata)
}

/// Read the whole file into `bytes`, replacing what they held. A binary is
/// recognized by its start; one with a later NUL is left to the caller.
pub fn read(path: &Path, bytes: &mut Vec<u8>) -> Result<Fingerprint, Refusal> {
    bytes.clear();
    let metadata = ordinary(path)?;
    let stamp = Fingerprint::of(&metadata);
    // No larger than the limit, and one more to see the end without growing.
    bytes.reserve(metadata.len() as usize + 1);
    let mut file = open_regular_file(path)?;
    (&mut file).take(SNIFF_BYTES).read_to_end(bytes)?;
    if memchr::memchr(0, bytes).is_some() {
        return Err(Refusal::Binary);
    }
    if bytes.len() as u64 == SNIFF_BYTES {
        // One byte past the limit is enough to know that a file grew over it.
        let rest = (MAX_BYTES + 1 - bytes.len()) as u64;
        file.take(rest).read_to_end(bytes)?;
    }
    if bytes.len() > MAX_BYTES {
        return Err(Refusal::TooLarge);
    }
    Ok(stamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(path: &Path) -> Refusal {
        read(path, &mut Vec::new()).unwrap_err()
    }

    #[test]
    fn only_ordinary_text_sized_files_are_read() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        fs::write(at("text"), "one\ntwo").unwrap();
        fs::write(at("binary"), b"ELF\0\x01").unwrap();
        fs::File::create(at("huge"))
            .unwrap()
            .set_len(MAX_BYTES as u64 + 1)
            .unwrap();
        let mut bytes = b"left over".to_vec();
        read(&at("text"), &mut bytes).unwrap();
        assert_eq!(bytes, b"one\ntwo");
        assert_eq!(refusal(&at("binary")), Refusal::Binary);
        assert_eq!(refusal(&at("huge")), Refusal::TooLarge);
        assert_eq!(refusal(folder.path()), Refusal::Folder);
        assert_eq!(refusal(&at("gone")).note(), "No longer there");
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_or_a_device_is_refused_without_being_opened() {
        let folder = tempfile::tempdir().unwrap();
        let pipe = folder.path().join("pipe");
        let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(refusal(&pipe), Refusal::Special);
        assert_eq!(refusal(Path::new("/dev/zero")), Refusal::Special);
        let link = folder.path().join("link");
        std::os::unix::fs::symlink(&pipe, &link).unwrap();
        assert_eq!(refusal(&link), Refusal::Special);
    }
}
