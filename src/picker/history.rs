//! The files the user has opened, so the ones they live in come first.
//!
//! One small private file under the state folder. Each opening is added to
//! what is on disk at that moment, under a lock, and the file is replaced
//! whole, so two running copies keep each other's news.
use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const HEADER: &str = "pica opened files 1";
const NAME: &str = "opened";
const LOCK: &str = "opened.lock";
const MAX_ENTRIES: usize = 500;
const MAX_PATH: usize = 4096;
const MAX_BYTES: u64 = 1024 * 1024;
/// An opening counts half as much after this many seconds.
const HALF_LIFE: f64 = 7.0 * 24.0 * 60.0 * 60.0;
/// Opening a file again within this many seconds is the same visit.
const SAME_VISIT: i64 = 5 * 60;
/// A file opened this little is forgotten: once, about two months ago.
const FORGOTTEN: f64 = 0.004;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Visits {
    /// The last opening, in seconds since 1970.
    last: i64,
    /// Openings, each worth less the longer ago it was, as of `last`.
    weight: f64,
}

impl Visits {
    fn weight(self, now: i64) -> f64 {
        let age = now.saturating_sub(self.last).max(0) as f64;
        self.weight * (-age / HALF_LIFE).exp2()
    }

    fn add(self, now: i64) -> Self {
        let again = now.saturating_sub(self.last) < SAME_VISIT;
        Self {
            last: now.max(self.last),
            weight: self.weight(now) + if again { 0.0 } else { 1.0 },
        }
    }
}

/// Without a folder, it lasts as long as this copy of pica does.
#[derive(Default)]
pub struct History {
    directory: Option<PathBuf>,
    files: HashMap<PathBuf, Visits>,
    /// Openings not on disk yet, because another copy held the lock.
    unsaved: Vec<(PathBuf, i64)>,
}

impl History {
    /// Read the history in `directory`. One that cannot be read is as good as
    /// none: nothing the user asked for depends on it.
    pub fn open(directory: PathBuf) -> Self {
        let files = read(&directory.join(NAME)).unwrap_or_default();
        Self {
            directory: Some(directory),
            files,
            unsaved: vec![],
        }
    }

    /// Note that `path` was opened. Paths are absolute, with links resolved.
    pub fn record(&mut self, path: &Path, now: i64) {
        // Git hands its messages to an editor through files like these.
        if !path.is_absolute() || path.components().any(|part| part.as_os_str() == ".git") {
            return;
        }
        add(&mut self.files, path, now);
        self.unsaved.push((path.to_owned(), now));
        if let Some(directory) = &self.directory {
            match save(directory, &self.unsaved) {
                Ok(files) => {
                    self.files = files;
                    self.unsaved.clear();
                }
                // Another copy is writing: this opening goes with the next.
                Err(_) => {
                    let extra = self.unsaved.len().saturating_sub(MAX_ENTRIES);
                    self.unsaved.drain(..extra);
                }
            }
        } else {
            self.unsaved.clear();
        }
    }

    /// Files opened below `root`, by their path from there, and how much.
    pub fn below(&self, root: &Path, now: i64) -> HashMap<PathBuf, f64> {
        self.files
            .iter()
            .filter_map(|(path, visits)| {
                let relative = path.strip_prefix(root).ok()?;
                let weight = visits.weight(now);
                (weight >= FORGOTTEN).then(|| (relative.to_owned(), weight))
            })
            .collect()
    }
}

fn add(files: &mut HashMap<PathBuf, Visits>, path: &Path, now: i64) {
    files
        .entry(path.to_owned())
        .and_modify(|visits| *visits = visits.add(now))
        .or_insert(Visits {
            last: now,
            weight: 1.0,
        });
}

/// Add `openings` to the history on disk, and return what it then holds.
fn save(directory: &Path, openings: &[(PathBuf, i64)]) -> io::Result<HashMap<PathBuf, Visits>> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)?;
    let _lock = lock(directory)?;
    let path = directory.join(NAME);
    let mut files = read(&path)?;
    for (path, now) in openings {
        add(&mut files, path, *now);
    }
    let now = openings.iter().map(|(_, now)| *now).max().unwrap_or(0);
    let mut kept: Vec<_> = files
        .into_iter()
        .filter(|(_, visits)| visits.weight(now) >= FORGOTTEN)
        .collect();
    kept.sort_by(|a, b| {
        b.1.weight(now)
            .total_cmp(&a.1.weight(now))
            .then_with(|| a.0.cmp(&b.0))
    });
    kept.truncate(MAX_ENTRIES);
    let mut text = format!("{HEADER}\n");
    for (path, visits) in &kept {
        if let Some(path) = encode(path) {
            text.push_str(&format!("{}\t{:.4}\t{path}\n", visits.last, visits.weight));
        }
    }
    // Created for the owner alone. It replaces the old file in one step, so
    // a reader sees one or the other. Nothing is lost that matters if the
    // machine stops here, so it is not synced to disk.
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(text.as_bytes())?;
    file.persist(&path).map_err(|error| error.error)?;
    Ok(kept.into_iter().collect())
}

/// Held until dropped. Another copy holds it for a moment at most.
fn lock(directory: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(directory.join(LOCK))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    for _ in 0..20 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(2)),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    Err(io::Error::other("another copy is writing"))
}

/// A missing file is an empty history. A line that does not parse is left
/// out; a file by another version, or something else entirely, is an error,
/// so it is never replaced.
fn read(path: &Path) -> io::Result<HashMap<PathBuf, Visits>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(io::Error::other("not a history of opened files"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    if text.is_empty() {
        return Ok(HashMap::new());
    }
    if lines.next() != Some(HEADER) {
        return Err(io::Error::other("not a history of opened files"));
    }
    let entry = |line: &str| {
        let mut parts = line.splitn(3, '\t');
        let last = parts.next()?.parse().ok()?;
        let weight = parts.next()?.parse::<f64>().ok()?;
        let path = decode(parts.next()?)?;
        (weight.is_finite() && weight > 0.0).then_some((path, Visits { last, weight }))
    };
    Ok(lines.filter_map(entry).take(MAX_ENTRIES).collect())
}

/// One line of text for any path: a backslash, a control character and a
/// byte that is not UTF-8 are written as `\xNN`.
fn encode(path: &Path) -> Option<String> {
    #[cfg(unix)]
    let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str());
    #[cfg(not(unix))]
    let bytes = path.to_str()?.as_bytes();
    if bytes.len() > MAX_PATH {
        return None;
    }
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for character in chunk.valid().chars() {
            if character == '\\' || (character as u32) < 0x20 || character == '\u{7f}' {
                text.push_str(&format!("\\x{:02x}", character as u32));
            } else {
                text.push(character);
            }
        }
        for byte in chunk.invalid() {
            text.push_str(&format!("\\x{byte:02x}"));
        }
    }
    Some(text)
}

fn decode(text: &str) -> Option<PathBuf> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut parts = text.split('\\');
    bytes.extend(parts.next()?.as_bytes());
    for part in parts {
        let digits = part.strip_prefix('x')?;
        bytes.push(u8::from_str_radix(digits.get(..2)?, 16).ok()?);
        bytes.extend(&digits.as_bytes()[2..]);
    }
    #[cfg(unix)]
    let path =
        PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes));
    #[cfg(not(unix))]
    let path = PathBuf::from(String::from_utf8(bytes).ok()?);
    path.is_absolute().then_some(path)
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
