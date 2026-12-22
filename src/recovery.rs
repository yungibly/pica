//! Private storage for unsaved work. Original document paths are metadata,
//! never write targets.
//!
//! A Store owns one locked session. Looking through what earlier sessions left
//! leases each of them until all their Candidates are dropped, so drop those as
//! soon as the user has answered. Drop deliberately preserves snapshots; use
//! finish_clean explicitly.
//!
//! A record outlives this process from the moment it is in place. Outliving a
//! power cut takes the disk's word, which can be seconds away, so nothing here
//! waits for that but `Unconfirmed::wait` and `settle`. The newest generation the
//! disk has confirmed is kept until it has confirmed a newer one, so a failed or
//! interrupted update leaves the last good checkpoint.
//!
//! What cannot be read, or was not put there by pica, is left alone.
use pica::Selection;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::{Duration, SystemTime},
};
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 64 * 1024;
const MAX_LABEL_BYTES: usize = 4096;
const MAX_RECORD_BYTES: usize = MAX_SOURCE_BYTES + MAX_PATH_BYTES + MAX_LABEL_BYTES + 128;
const MAX_SCAN_BYTES: usize = 64 * 1024 * 1024;
/// Names read from the state folder, and how many of the newest are opened.
const MAX_NAMES: usize = 4096;
const MAX_SESSIONS: usize = 256;
const MAX_RECORDS: usize = 64;
const MAX_ENTRIES: usize = 256;
/// Everything in a record before its source, at most.
const MAX_HEADER_BYTES: usize = MAX_RECORD_BYTES - MAX_SOURCE_BYTES;
const MAGIC: &[u8; 8] = b"MLREC001";
/// The same, and a note of what the file on disk held.
const MAGIC_WITH_BASELINE: &[u8; 8] = b"MLREC002";
const LOCK_NAME: &str = "session.lock";
/// A checkpoint that was still being written.
const PARTIAL: &str = ".checkpoint-";

/// How long text that never had a file is kept after a crash.
const UNTITLED_KEPT: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// A session folder without records may be one that another pica is just
/// setting up, until it is this old.
const SETTING_UP: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub source: String,
    pub original_path: Option<PathBuf>,
    pub selection: Selection,
    pub live: bool,
    pub markdown: bool,
    pub label: String,
    pub baseline: Baseline,
}

/// What a file on disk held when the edits to it began.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Baseline {
    /// Not noted: text without a file, and everything pica 0.4 kept.
    #[default]
    Unknown,
    /// There was no file yet.
    Missing,
    Text {
        length: u64,
        checksum: u32,
    },
}

impl Baseline {
    /// The mark of a file that holds `text`, or of one that is not there.
    pub fn of(text: Option<&[u8]>) -> Self {
        match text {
            None => Self::Missing,
            Some(text) => Self::Text {
                length: text.len() as u64,
                checksum: crc32(text),
            },
        }
    }
}

/// A lock that is held, and let go of by name. Closing the file is not enough
/// while a program that is just being started still has a copy of it.
struct Lock(File);

impl std::ops::Deref for Lock {
    type Target = File;
    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

struct Lease {
    directory: PathBuf,
    directory_handle: File,
    lock: Lock,
}

pub struct Candidate {
    pub snapshot: Snapshot,
    /// When the text was last changed.
    pub time: SystemTime,
    /// The user has been told about it, or passed it over for a newer copy,
    /// so it is not brought up again.
    pub seen: bool,
    tab: u64,
    lease: Arc<Lease>,
    records: Vec<(PathBuf, u32)>,
    issuer: String,
    source_identity: (usize, u32),
}

struct DiscoveredTab {
    generation: u64,
    time: SystemTime,
    snapshot: Snapshot,
    records: Vec<(PathBuf, u32)>,
}

#[derive(Default)]
struct Listing {
    /// Newest first.
    candidates: Vec<Candidate>,
    /// What was left alone, and why. Nobody needs to hear about it, but tests
    /// check that nothing is passed over by accident.
    #[cfg_attr(not(test), allow(dead_code))]
    diagnostics: Vec<String>,
}

struct Owned {
    path: PathBuf,
    generation: u64,
    /// The disk has been asked to confirm this generation, if not yet done.
    asked: bool,
    /// Earlier generations still needed: the last one the disk has, and any it
    /// is being asked about.
    older: Vec<(u64, PathBuf)>,
}

/// An earlier session's text that now lives in tab `tab`. It goes once the disk
/// has this session's own copy, from `generation` on.
struct Adopted {
    tab: u64,
    generation: u64,
    kept: Candidate,
}

/// Records the disk has yet to confirm, apart from the store, so that others
/// can use the store while the disk takes its time.
pub struct Unconfirmed {
    files: Vec<File>,
    directories: Vec<File>,
    records: Vec<(u64, u64)>,
}

impl Unconfirmed {
    /// Wait until all of it is on disk.
    pub fn wait(&self) -> io::Result<()> {
        for file in &self.files {
            file.sync_all()?;
        }
        self.directories.iter().try_for_each(sync_directory)
    }
}

pub struct Store {
    root: PathBuf,
    root_handle: File,
    session: PathBuf,
    session_name: String,
    session_handle: File,
    lock: Option<Lock>,
    /// The session folder itself is known to be on disk.
    anchored: bool,
    owned: HashMap<u64, Owned>,
    adopted: Vec<Adopted>,
    /// The sessions whose candidates were handed out.
    leased: RefCell<Vec<Weak<Lease>>>,
}

impl Store {
    /// The caller chooses the state directory. Tests should always inject a temp directory.
    /// Existing state directories must already be private; they are never chmodded silently.
    pub fn open(directory: impl AsRef<Path>) -> io::Result<Self> {
        if !cfg!(unix) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Durable private recovery currently requires a Unix filesystem",
            ));
        }
        let root = directory.as_ref().to_owned();
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&root)?;
        let root_handle = open_private_directory(&root)?;
        let mut session_builder = tempfile::Builder::new();
        session_builder.prefix("session-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            session_builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let temporary = session_builder.tempdir_in(&root)?;
        let session_handle = open_private_directory(temporary.path())?;
        let lock = create_private(&temporary.path().join(LOCK_NAME))?;
        lock.try_lock().map_err(lock_error)?;
        let session = temporary.keep();
        let session_name = session.file_name().unwrap().to_string_lossy().into_owned();
        Ok(Self {
            root,
            root_handle,
            session,
            session_name,
            session_handle,
            lock: Some(Lock(lock)),
            anchored: false,
            owned: HashMap::new(),
            adopted: Vec::new(),
            leased: RefCell::default(),
        })
    }

    /// Checkpoint all user-visible source exactly. It is in place when this
    /// returns, and on disk once `unconfirmed` has been seen through. A failed
    /// update leaves the previous good generation intact; original_path is
    /// never opened.
    pub fn checkpoint(&mut self, tab_id: u64, snapshot: &Snapshot) -> io::Result<()> {
        self.check_owned_session()?;
        let generation = self.owned.get(&tab_id).map_or(Ok(1), |record| {
            record
                .generation
                .checked_add(1)
                .ok_or_else(|| invalid("Recovery generation overflow"))
        })?;
        if session_entries(&self.session)?.len() >= MAX_ENTRIES - 1 {
            return Err(invalid(
                "Recovery directory is full; previous checkpoints retained",
            ));
        }
        let bytes = encode(tab_id, generation, snapshot)?;
        let target = self.session.join(record_name(tab_id, generation));
        let mut temporary = tempfile::Builder::new()
            .prefix(PARTIAL)
            .tempfile_in(&self.session)?;
        private_permissions(temporary.as_file())?;
        temporary.as_file_mut().write_all(&bytes)?;
        self.check_owned_session()?;
        let published = temporary
            .persist_noclobber(&target)
            .map_err(|error| error.error)?;
        // Some platforms implement no-clobber publication with link + unlink.
        // A failed unlink must not retire the old snapshot while leaving a new
        // hard-linked record that conservative discovery would refuse.
        private_metadata(&published.metadata()?, false)?;
        let visible = open_private_file(&target, false)?;
        if !same_file(&published.metadata()?, &visible.metadata()?) {
            return Err(invalid("Published recovery file identity changed"));
        }
        let mut older = Vec::new();
        if let Some(previous) = self.owned.remove(&tab_id) {
            older = previous.older;
            if previous.asked {
                older.push((previous.generation, previous.path));
            } else {
                retire_generation(&previous.path);
            }
        }
        self.owned.insert(
            tab_id,
            Owned {
                path: target,
                generation,
                asked: false,
                older,
            },
        );
        Ok(())
    }

    /// Checkpoint tab `tab_id`, which now holds the text of `kept`, and let go
    /// of the old copy as soon as the disk has this one. If anything fails the
    /// old copy stays, and is offered again another time.
    pub fn adopt(&mut self, tab_id: u64, snapshot: &Snapshot, kept: Candidate) -> io::Result<()> {
        self.check_issued(&kept)?;
        let source = snapshot.source.as_bytes();
        if (source.len(), crc32(source)) != kept.source_identity {
            return Err(invalid(
                "Only the text of a recovery candidate can take its place; original retained",
            ));
        }
        self.checkpoint(tab_id, snapshot)?;
        self.adopted.push(Adopted {
            tab: tab_id,
            generation: self.owned[&tab_id].generation,
            kept,
        });
        Ok(())
    }

    /// Remove a successfully saved or explicitly discarded buffer in this
    /// session, and what it was restored from.
    pub fn remove(&mut self, tab_id: u64) -> io::Result<()> {
        self.check_owned_session()?;
        let restored = self.release(|adopted| adopted.tab == tab_id);
        if !self.owned.contains_key(&tab_id) {
            return restored;
        }
        let entries = session_entries(&self.session)?;
        let mut paths = Vec::new();
        for entry in entries {
            if let Some((id, _)) = parse_record_name(&entry)
                && id == tab_id
            {
                let path = self.session.join(entry);
                // Preflight the whole group before removing any generation.
                read_record(&path, MAX_RECORD_BYTES)?;
                paths.push(path);
            }
        }
        for path in paths {
            fs::remove_file(path)?;
        }
        self.owned.remove(&tab_id);
        restored
    }

    /// Drop the old copies of adopted texts that `done` picks out.
    fn release(&mut self, done: impl Fn(&Adopted) -> bool) -> io::Result<()> {
        let mut result = Ok(());
        for adopted in std::mem::take(&mut self.adopted) {
            if !done(&adopted) {
                self.adopted.push(adopted);
            } else if let Err(error) = self
                .check_issued(&adopted.kept)
                .and_then(|()| self.retire(&adopted.kept))
            {
                result = Err(error);
            }
        }
        result
    }

    /// The tabs with a copy here.
    pub fn tabs(&self) -> Vec<u64> {
        self.owned.keys().copied().collect()
    }

    /// Whether this session has nothing of its own, and nobody holds a
    /// candidate that only it can discard.
    pub fn is_idle(&self) -> bool {
        self.leased
            .borrow_mut()
            .retain(|lease| lease.strong_count() > 0);
        self.owned.is_empty() && self.adopted.is_empty() && self.leased.borrow().is_empty()
    }

    /// Whether the disk has yet to be asked about some record.
    pub fn is_unconfirmed(&self) -> bool {
        self.owned.values().any(|record| !record.asked)
    }

    /// The records the disk has not been asked about, to see through without
    /// holding on to the store. Report back with `confirm`.
    pub fn unconfirmed(&mut self) -> io::Result<Unconfirmed> {
        self.check_owned_session()?;
        let mut asked = Unconfirmed {
            files: Vec::new(),
            directories: vec![self.session_handle.try_clone()?],
            records: Vec::new(),
        };
        if !self.anchored {
            // A slow disk must not hold up every start for a folder that most
            // sessions never use, so this waits for the first record.
            if let Some(lock) = &self.lock {
                asked.files.push(lock.try_clone()?);
            }
            asked.directories.push(self.root_handle.try_clone()?);
        }
        for (tab, record) in self.owned.iter_mut().filter(|(_, record)| !record.asked) {
            asked.files.push(open_private_file(&record.path, false)?);
            asked.records.push((*tab, record.generation));
            record.asked = true;
        }
        Ok(asked)
    }

    /// Whether the disk took `asked`. Then what those records replace can go:
    /// earlier generations, and the copies they were restored from.
    pub fn confirm(&mut self, asked: &Unconfirmed, taken: bool) {
        for &(tab, generation) in &asked.records {
            let Some(record) = self.owned.get_mut(&tab) else {
                continue;
            };
            if taken {
                record.older.retain(|(older, path)| {
                    let needed = *older >= generation;
                    if !needed {
                        retire_generation(path);
                    }
                    needed
                });
                let _ =
                    self.release(|adopted| adopted.tab == tab && adopted.generation <= generation);
            } else if record.generation == generation {
                record.asked = false;
            } else {
                record.older.retain(|(older, path)| {
                    if *older == generation {
                        retire_generation(path);
                    }
                    *older != generation
                });
            }
        }
        self.anchored |= taken;
    }

    /// Have the disk confirm everything, now.
    pub fn settle(&mut self) -> io::Result<()> {
        // Also what another thread is still waiting for.
        for record in self.owned.values_mut() {
            record.asked = false;
        }
        let asked = self.unconfirmed()?;
        let result = asked.wait();
        self.confirm(&asked, result.is_ok());
        result
    }

    /// Look over what earlier sessions left, once, at the start: folders with
    /// nothing in them go, and so does untitled text after two weeks. Returns
    /// whether there is untitled text the user has not been told about.
    pub fn tidy(&mut self) -> io::Result<bool> {
        let mut news = false;
        for candidate in self.scan(|path| path.is_none())?.candidates {
            let old = age(candidate.time) > UNTITLED_KEPT;
            if old || candidate.snapshot.source.trim().is_empty() {
                // One that cannot go now can go next time.
                let _ = self.discard(&candidate);
            } else {
                news |= !candidate.seen;
            }
        }
        for name in self.sessions(&mut vec![])? {
            let directory = self.root.join(name);
            let Ok(entries) = session_entries(&directory) else {
                continue;
            };
            let settled = fs::symlink_metadata(&directory)
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|time| age(time) > SETTING_UP);
            if !settled || !entries.iter().all(|name| leftover(name)) {
                continue;
            }
            if entries.is_empty() {
                // Never got as far as a lock. This removes only an empty folder.
                let _ = fs::remove_dir(&directory);
            } else if let Ok(Some(lease)) = lease_session(directory) {
                let _ = self.sweep(&lease);
            }
        }
        Ok(news)
    }

    /// What earlier sessions kept for the paths `wanted` accepts, newest
    /// first; text without a file has none. Sessions of a running pica, and
    /// ones another pica is asking about, are not touched.
    pub fn find(&self, wanted: impl Fn(Option<&Path>) -> bool) -> Vec<Candidate> {
        self.scan(wanted).unwrap_or_default().candidates
    }

    /// Whether earlier sessions, or ones still running, left anything in
    /// `directory`. Cheaper than opening a Store there to find out.
    pub fn has_sessions(directory: &Path) -> io::Result<bool> {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        Ok(entries
            .take(MAX_NAMES)
            .flatten()
            .any(|entry| entry.file_name().to_str().is_some_and(valid_session_name)))
    }

    /// Whether the session folder is gone, as after someone cleared the state.
    pub fn is_lost(&self) -> bool {
        fs::symlink_metadata(&self.session)
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    }

    /// The sessions other than this one, most recently used first.
    fn sessions(&self, diagnostics: &mut Vec<String>) -> io::Result<Vec<String>> {
        let mut found = vec![];
        for entry in fs::read_dir(&self.root)?.take(MAX_NAMES) {
            let Ok(entry) = entry else {
                continue;
            };
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| valid_session_name(name)) else {
                diagnostics.push(format!(
                    "Unrecognized recovery entry retained: {}",
                    entry.path().display()
                ));
                continue;
            };
            if name != self.session_name {
                let time = entry.metadata().and_then(|metadata| metadata.modified());
                found.push((time.ok(), name.to_owned()));
            }
        }
        found.sort_by(|a, b| b.cmp(a));
        found.truncate(MAX_SESSIONS);
        Ok(found.into_iter().map(|(_, name)| name).collect())
    }

    /// Every bounded, valid snapshot that is wanted. Keep the Candidates while
    /// a choice is shown: each holds a lock preventing another process from
    /// offering or consuming the same session.
    fn scan(&self, wanted: impl Fn(Option<&Path>) -> bool) -> io::Result<Listing> {
        self.check_owned_session()?;
        let mut listing = Listing::default();
        let mut scanned = 0;
        let mut remaining = MAX_SCAN_BYTES;
        for name in self.sessions(&mut listing.diagnostics)? {
            let directory = self.root.join(&name);
            let lease = match lease_session(directory.clone()) {
                Ok(Some(lease)) => Arc::new(lease),
                Ok(None) => continue, // Another live editor or recovery dialog owns it.
                Err(error) => {
                    listing
                        .diagnostics
                        .push(format!("{}: {error}", directory.display()));
                    continue;
                }
            };
            let entries = match session_entries(&lease.directory) {
                Ok(entries) => entries,
                Err(error) => {
                    listing
                        .diagnostics
                        .push(format!("{}: {error}", lease.directory.display()));
                    continue;
                }
            };
            let mut groups = BTreeMap::<u64, DiscoveredTab>::new();
            for filename in entries.iter().filter(|name| !leftover(name)) {
                let path = lease.directory.join(filename);
                let Some((tab, generation)) = parse_record_name(filename) else {
                    listing.diagnostics.push(format!(
                        "Unrecognized recovery record retained: {}",
                        path.display()
                    ));
                    continue;
                };
                match peek_path(&path) {
                    Ok(original) if !wanted(original.as_deref()) => continue,
                    Ok(_) => {}
                    Err(error) => {
                        listing
                            .diagnostics
                            .push(format!("{}: {error}", path.display()));
                        continue;
                    }
                }
                if scanned >= MAX_RECORDS || remaining == 0 {
                    break;
                }
                scanned += 1;
                let read = read_bounded(&path, remaining.min(MAX_RECORD_BYTES)).and_then(|bytes| {
                    remaining -= bytes.len();
                    let snapshot = decode(&bytes, tab, generation)?;
                    let time = fs::symlink_metadata(&path)?.modified()?;
                    Ok((crc32(&bytes), snapshot, time))
                });
                let (fingerprint, snapshot, time) = match read {
                    Ok(read) => read,
                    Err(error) => {
                        listing
                            .diagnostics
                            .push(format!("{}: {error}", path.display()));
                        continue;
                    }
                };
                match groups.get_mut(&tab) {
                    Some(group) => {
                        if generation > group.generation {
                            group.generation = generation;
                            group.snapshot = snapshot;
                            group.time = time;
                        }
                        group.records.push((path, fingerprint));
                    }
                    None => {
                        groups.insert(
                            tab,
                            DiscoveredTab {
                                generation,
                                snapshot,
                                time,
                                records: vec![(path, fingerprint)],
                            },
                        );
                    }
                }
            }
            for (tab, group) in groups {
                let source_identity = (
                    group.snapshot.source.len(),
                    crc32(group.snapshot.source.as_bytes()),
                );
                listing.candidates.push(Candidate {
                    snapshot: group.snapshot,
                    time: group.time,
                    seen: entries
                        .iter()
                        .any(|name| parse_mark_name(name) == Some(tab)),
                    tab,
                    lease: lease.clone(),
                    records: group.records,
                    issuer: self.session_name.clone(),
                    source_identity,
                });
            }
            if scanned >= MAX_RECORDS || remaining == 0 {
                listing
                    .diagnostics
                    .push("Recovery scan limit reached; additional records were retained.".into());
                break;
            }
        }
        listing
            .candidates
            .sort_by_key(|candidate| std::cmp::Reverse(candidate.time));
        self.leased.borrow_mut().extend(
            listing
                .candidates
                .iter()
                .map(|candidate| Arc::downgrade(&candidate.lease)),
        );
        Ok(listing)
    }

    /// Do not bring `candidate` up again. It stays where it is.
    pub fn mark_seen(&self, candidate: &Candidate) -> io::Result<()> {
        self.check_issued(candidate)?;
        match create_private(&candidate.lease.directory.join(mark_name(candidate.tab))) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            _ => Ok(()),
        }
    }

    /// Remove what the user chose not to keep.
    pub fn discard(&mut self, candidate: &Candidate) -> io::Result<()> {
        self.check_issued(candidate)?;
        self.retire(candidate)
    }

    fn check_issued(&self, candidate: &Candidate) -> io::Result<()> {
        self.check_owned_session()?;
        if candidate.issuer != self.session_name {
            return Err(invalid("Recovery candidate belongs to another store"));
        }
        verify_directory(
            &candidate.lease.directory,
            &candidate.lease.directory_handle,
        )?;
        verify_lock_path(
            &candidate.lease.directory.join(LOCK_NAME),
            &candidate.lease.lock,
        )
    }

    fn retire(&self, candidate: &Candidate) -> io::Result<()> {
        // Verify every file before removing any of them. A changed or corrupt
        // record remains on disk.
        for (path, expected) in &candidate.records {
            let bytes = read_bounded(path, MAX_RECORD_BYTES)?;
            if crc32(&bytes) != *expected {
                return Err(invalid("Recovery record changed after discovery; retained"));
            }
        }
        for (path, _) in &candidate.records {
            fs::remove_file(path)?;
        }
        self.sweep(&candidate.lease)
    }

    /// Remove a session's folder once no record is left in it. Unknown and
    /// corrupt records count as records.
    fn sweep(&self, lease: &Lease) -> io::Result<()> {
        let entries = session_entries(&lease.directory)?;
        if !entries.iter().all(|name| leftover(name)) {
            return Ok(());
        }
        // The lock goes last, so a folder is never left without one.
        for name in entries.iter().filter(|name| *name != LOCK_NAME) {
            fs::remove_file(lease.directory.join(name))?;
        }
        fs::remove_file(lease.directory.join(LOCK_NAME))?;
        // Not synced: a folder that a power cut brings back is empty, and goes
        // again next time.
        fs::remove_dir(&lease.directory)
    }

    /// Explicit orderly cleanup; Drop always keeps recovery data.
    pub fn finish_clean(&mut self) -> io::Result<()> {
        let restored = self.release(|_| true);
        if fs::symlink_metadata(&self.session)
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            // Someone cleared the state folder; there is nothing left to do.
            self.lock = None;
            return restored;
        }
        self.check_owned_session()?;
        for entry in session_entries(&self.session)? {
            if entry == LOCK_NAME {
                continue;
            }
            let (tab, generation) = parse_record_name(&entry)
                .ok_or_else(|| invalid("Unexpected recovery entries retained during cleanup"))?;
            if self
                .owned
                .get(&tab)
                .is_none_or(|owned| generation > owned.generation)
            {
                return Err(invalid("Unowned recovery records retained during cleanup"));
            }
            read_record(&self.session.join(entry), MAX_RECORD_BYTES)?;
        }
        let tabs: Vec<_> = self.owned.keys().copied().collect();
        for tab in tabs {
            self.remove(tab)?;
        }
        if session_entries(&self.session)?
            .iter()
            .any(|name| name != LOCK_NAME)
        {
            return Err(invalid(
                "Unexpected recovery records retained during cleanup",
            ));
        }
        fs::remove_file(self.session.join(LOCK_NAME))?;
        fs::remove_dir(&self.session)?;
        self.lock = None;
        restored
    }

    fn check_owned_session(&self) -> io::Result<()> {
        let lock = self
            .lock
            .as_ref()
            .ok_or_else(|| invalid("Recovery store is closed"))?;
        verify_directory(&self.root, &self.root_handle)?;
        verify_directory(&self.session, &self.session_handle)?;
        verify_lock_path(&self.session.join(LOCK_NAME), lock)
    }
}

/// Remove a record that a newer one of the same tab replaces. One that cannot
/// be read is left alone, and failure only retains another valid generation,
/// which discovery groups by tab.
fn retire_generation(path: &Path) {
    if read_record(path, MAX_RECORD_BYTES).is_ok() {
        let _ = fs::remove_file(path);
    }
}
fn valid_session_name(name: &str) -> bool {
    name.starts_with("session-")
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}
fn record_name(tab: u64, generation: u64) -> String {
    format!("tab-{tab:016x}-{generation:016x}.snapshot")
}
fn parse_record_name(name: &OsStr) -> Option<(u64, u64)> {
    let value = name
        .to_str()?
        .strip_prefix("tab-")?
        .strip_suffix(".snapshot")?;
    let (tab, generation) = value.split_once('-')?;
    if tab.len() != 16 || generation.len() != 16 {
        return None;
    }
    Some((
        u64::from_str_radix(tab, 16).ok()?,
        u64::from_str_radix(generation, 16).ok()?,
    ))
}
fn mark_name(tab: u64) -> String {
    format!("tab-{tab:016x}.seen")
}
fn parse_mark_name(name: &OsStr) -> Option<u64> {
    let tab = name.to_str()?.strip_prefix("tab-")?.strip_suffix(".seen")?;
    (tab.len() == 16)
        .then(|| u64::from_str_radix(tab, 16).ok())
        .flatten()
}
/// Whether a file in a session folder holds no text of its own.
fn leftover(name: &OsStr) -> bool {
    name == LOCK_NAME
        || parse_mark_name(name).is_some()
        || name.to_str().is_some_and(|name| name.starts_with(PARTIAL))
}
/// Zero for a time that has yet to come, as after a clock was set back.
fn age(time: SystemTime) -> Duration {
    time.elapsed().unwrap_or_default()
}
fn session_entries(directory: &Path) -> io::Result<Vec<OsString>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory)? {
        if entries.len() >= MAX_ENTRIES {
            return Err(invalid("Too many recovery directory entries; all retained"));
        }
        entries.push(entry?.file_name());
    }
    entries.sort();
    Ok(entries)
}
fn lease_session(directory: PathBuf) -> io::Result<Option<Lease>> {
    let directory_handle = open_private_directory(&directory)?;
    let lock = open_private_file(&directory.join(LOCK_NAME), true)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    verify_directory(&directory, &directory_handle)?;
    verify_lock_path(&directory.join(LOCK_NAME), &lock)?;
    Ok(Some(Lease {
        directory,
        directory_handle,
        lock: Lock(lock),
    }))
}
fn lock_error(error: TryLockError) -> io::Error {
    match error {
        TryLockError::WouldBlock => io::Error::new(
            io::ErrorKind::WouldBlock,
            "Recovery session is already locked",
        ),
        TryLockError::Error(error) => error,
    }
}
fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
fn private_permissions(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}
fn private_metadata(metadata: &fs::Metadata, directory: bool) -> io::Result<()> {
    if metadata.file_type().is_symlink()
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        return Err(invalid(
            "Recovery entries must be real directories or regular files, never symlinks",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Recovery entries must be private and owned by the current user",
            ));
        }
        if !directory && metadata.nlink() != 1 {
            return Err(invalid("Hard-linked recovery files are refused"));
        }
    }
    Ok(())
}
fn no_follow(options: &mut OpenOptions, directory: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            libc::O_NOFOLLOW | libc::O_NONBLOCK | if directory { libc::O_DIRECTORY } else { 0 },
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000 | if directory { 0x02000000 } else { 0 });
    }
}
fn open_private_directory(path: &Path) -> io::Result<File> {
    private_metadata(&fs::symlink_metadata(path)?, true)?;
    let mut options = OpenOptions::new();
    options.read(true);
    no_follow(&mut options, true);
    let file = options.open(path)?;
    private_metadata(&file.metadata()?, true)?;
    Ok(file)
}
fn open_private_file(path: &Path, write: bool) -> io::Result<File> {
    private_metadata(&fs::symlink_metadata(path)?, false)?;
    let mut options = OpenOptions::new();
    options.read(true).write(write);
    no_follow(&mut options, false);
    let file = options.open(path)?;
    private_metadata(&file.metadata()?, false)?;
    Ok(file)
}
fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    no_follow(&mut options, false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    private_metadata(&file.metadata()?, false)?;
    Ok(file)
}
fn same_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        left.dev() == right.dev() && left.ino() == right.ino()
    }
    #[cfg(not(unix))]
    {
        left.is_dir() == right.is_dir() && left.created().ok() == right.created().ok()
    }
}
fn verify_directory(path: &Path, handle: &File) -> io::Result<()> {
    let current = open_private_directory(path)?;
    if !same_file(&current.metadata()?, &handle.metadata()?) {
        return Err(invalid("Recovery directory identity changed"));
    }
    Ok(())
}
fn verify_lock_path(path: &Path, handle: &File) -> io::Result<()> {
    let current = open_private_file(path, false)?;
    if !same_file(&current.metadata()?, &handle.metadata()?) {
        return Err(invalid("Recovery session lock identity changed"));
    }
    Ok(())
}
fn sync_directory(directory: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        directory.sync_all()?;
    }
    Ok(())
}
fn read_bounded(path: &Path, max: usize) -> io::Result<Vec<u8>> {
    let file = open_private_file(path, false)?;
    if file.metadata()?.len() > max as u64 {
        return Err(invalid(
            "Recovery snapshot exceeds the bounded read limit; retained",
        ));
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(invalid(
            "Recovery snapshot grew beyond the bounded read limit; retained",
        ));
    }
    Ok(bytes)
}
fn read_record(path: &Path, max: usize) -> io::Result<Snapshot> {
    let (tab, generation) = path
        .file_name()
        .and_then(parse_record_name)
        .ok_or_else(|| invalid("Invalid recovery filename"))?;
    decode(&read_bounded(path, max)?, tab, generation)
}

fn encode(tab: u64, generation: u64, snapshot: &Snapshot) -> io::Result<Vec<u8>> {
    validate_snapshot(snapshot)?;
    let (path_kind, path) = encode_path(snapshot.original_path.as_deref())?;
    let mut payload =
        Vec::with_capacity(64 + snapshot.label.len() + path.len() + snapshot.source.len());
    for value in [
        tab,
        generation,
        snapshot.selection.anchor as u64,
        snapshot.selection.head as u64,
    ] {
        payload.extend_from_slice(&value.to_le_bytes());
    }
    payload.push(u8::from(snapshot.live) | u8::from(snapshot.markdown) << 1);
    payload.push(path_kind);
    payload.extend_from_slice(&(snapshot.label.len() as u32).to_le_bytes());
    payload.extend_from_slice(&(path.len() as u32).to_le_bytes());
    payload.extend_from_slice(&(snapshot.source.len() as u64).to_le_bytes());
    let baseline = match snapshot.baseline {
        Baseline::Unknown => None,
        Baseline::Missing => Some((1u8, 0, 0)),
        Baseline::Text { length, checksum } => Some((2, length, checksum)),
    };
    if let Some((kind, length, checksum)) = baseline {
        payload.push(kind);
        payload.extend_from_slice(&length.to_le_bytes());
        payload.extend_from_slice(&checksum.to_le_bytes());
    }
    payload.extend_from_slice(snapshot.label.as_bytes());
    payload.extend_from_slice(&path);
    payload.extend_from_slice(snapshot.source.as_bytes());
    let mut bytes = Vec::with_capacity(20 + payload.len());
    bytes.extend_from_slice(match baseline {
        None => MAGIC,
        Some(_) => MAGIC_WITH_BASELINE,
    });
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&crc32(&payload).to_le_bytes());
    bytes.extend_from_slice(&payload);
    Ok(bytes)
}
/// What comes before the source, read alike for a whole record and a peek.
struct Header {
    tab: u64,
    generation: u64,
    selection: Selection,
    flags: u8,
    label: String,
    path: Option<PathBuf>,
    source_length: usize,
    baseline: Baseline,
}
/// Whether a record that starts with `magic` notes its file's baseline.
fn notes_baseline(magic: &[u8]) -> io::Result<bool> {
    match magic {
        magic if magic == MAGIC => Ok(false),
        magic if magic == MAGIC_WITH_BASELINE => Ok(true),
        _ => Err(invalid("Unknown recovery format/version; retained")),
    }
}
fn read_header(input: &mut Reader, with_baseline: bool) -> io::Result<Header> {
    let (tab, generation) = (input.u64()?, input.u64()?);
    let anchor = usize::try_from(input.u64()?).map_err(|_| invalid("Selection offset overflow"))?;
    let head = usize::try_from(input.u64()?).map_err(|_| invalid("Selection offset overflow"))?;
    let flags = input.take(1)?[0];
    let kind = input.take(1)?[0];
    if flags > 3 {
        return Err(invalid("Invalid recovery flags"));
    }
    let label_length = input.u32()? as usize;
    let path_length = input.u32()? as usize;
    let source_length =
        usize::try_from(input.u64()?).map_err(|_| invalid("Source length overflow"))?;
    if label_length > MAX_LABEL_BYTES
        || path_length > MAX_PATH_BYTES
        || source_length > MAX_SOURCE_BYTES
    {
        return Err(invalid("Recovery field exceeds size limit"));
    }
    let baseline = if with_baseline {
        match (input.take(1)?[0], input.u64()?, input.u32()?) {
            (1, 0, 0) => Baseline::Missing,
            (2, length, checksum) => Baseline::Text { length, checksum },
            _ => return Err(invalid("Invalid recovery baseline")),
        }
    } else {
        Baseline::Unknown
    };
    let label = std::str::from_utf8(input.take(label_length)?)
        .map_err(|_| invalid("Recovery label is not UTF-8"))?
        .to_owned();
    Ok(Header {
        tab,
        generation,
        selection: Selection { anchor, head },
        flags,
        label,
        path: decode_path(kind, input.take(path_length)?)?,
        source_length,
        baseline,
    })
}
/// The path a record says its text belongs to. The checksum covers the whole
/// record, so this only decides whether to read it, and `decode` has the word.
fn peek_path(path: &Path) -> io::Result<Option<PathBuf>> {
    let mut bytes = Vec::new();
    open_private_file(path, false)?
        .take(MAX_HEADER_BYTES as u64)
        .read_to_end(&mut bytes)?;
    let mut input = Reader(&bytes);
    let with_baseline = notes_baseline(input.take(8)?)?;
    input.take(12)?; // Length and checksum.
    Ok(read_header(&mut input, with_baseline)?.path)
}
fn decode(bytes: &[u8], tab: u64, generation: u64) -> io::Result<Snapshot> {
    let mut input = Reader(bytes);
    let with_baseline = notes_baseline(input.take(8)?)?;
    let length = input.u64()?;
    let checksum = input.u32()?;
    if length != input.0.len() as u64 || checksum != crc32(input.0) {
        return Err(invalid("Truncated or corrupt recovery checksum; retained"));
    }
    let header = read_header(&mut input, with_baseline)?;
    if (header.tab, header.generation) != (tab, generation) {
        return Err(invalid("Recovery record identity mismatch; retained"));
    }
    let source = std::str::from_utf8(input.take(header.source_length)?)
        .map_err(|_| invalid("Recovery source is not UTF-8"))?
        .to_owned();
    if !input.0.is_empty() {
        return Err(invalid("Trailing recovery data; retained"));
    }
    let snapshot = Snapshot {
        source,
        original_path: header.path,
        selection: header.selection,
        live: header.flags & 1 != 0,
        markdown: header.flags & 2 != 0,
        label: header.label,
        baseline: header.baseline,
    };
    validate_snapshot(&snapshot)?;
    Ok(snapshot)
}
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if n > self.0.len() {
            return Err(invalid("Truncated recovery record; retained"));
        }
        let (out, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(out)
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}
fn validate_snapshot(snapshot: &Snapshot) -> io::Result<()> {
    if snapshot.source.len() > MAX_SOURCE_BYTES {
        return Err(invalid(
            "Buffer exceeds the 16 MiB recovery limit; previous checkpoint retained",
        ));
    }
    if snapshot.label.len() > MAX_LABEL_BYTES || snapshot.label.chars().any(char::is_control) {
        return Err(invalid("Invalid recovery label"));
    }
    let mut anchor = snapshot.selection.anchor == snapshot.source.len();
    let mut head = snapshot.selection.head == snapshot.source.len();
    for (offset, _) in snapshot.source.grapheme_indices(true) {
        anchor |= offset == snapshot.selection.anchor;
        head |= offset == snapshot.selection.head;
        if anchor && head {
            break;
        }
    }
    if !anchor || !head {
        return Err(invalid(
            "Recovery selection is not on source grapheme boundaries",
        ));
    }
    Ok(())
}
fn encode_path(path: Option<&Path>) -> io::Result<(u8, Vec<u8>)> {
    let Some(path) = path else {
        return Ok((0, vec![]));
    };
    #[cfg(unix)]
    let (kind, bytes) = {
        use std::os::unix::ffi::OsStrExt;
        (1, path.as_os_str().as_bytes().to_vec())
    };
    #[cfg(not(unix))]
    let (kind, bytes) = (
        2,
        path.to_str()
            .ok_or_else(|| invalid("Recovery path cannot be encoded on this platform"))?
            .as_bytes()
            .to_vec(),
    );
    if bytes.len() > MAX_PATH_BYTES || bytes.contains(&0) {
        return Err(invalid("Recovery path is too long or contains NUL"));
    }
    Ok((kind, bytes))
}
fn decode_path(kind: u8, bytes: &[u8]) -> io::Result<Option<PathBuf>> {
    if kind == 0 && bytes.is_empty() {
        return Ok(None);
    }
    if bytes.contains(&0) {
        return Err(invalid("Recovery path contains NUL"));
    }
    #[cfg(unix)]
    if kind == 1 {
        use std::os::unix::ffi::OsStringExt;
        return Ok(Some(PathBuf::from(OsString::from_vec(bytes.to_vec()))));
    }
    if kind == 2 {
        return Ok(Some(PathBuf::from(
            std::str::from_utf8(bytes).map_err(|_| invalid("Recovery path is not UTF-8"))?,
        )));
    }
    Err(invalid(
        "Recovery path encoding is unsupported on this platform; retained",
    ))
}
fn crc32(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut value = i as u32;
            let mut bit = 0;
            while bit < 8 {
                value = (value >> 1) ^ if value & 1 != 0 { 0xedb88320 } else { 0 };
                bit += 1;
            }
            table[i] = value;
            i += 1;
        }
        table
    };
    let mut value = u32::MAX;
    for byte in bytes {
        value = (value >> 8) ^ TABLE[((value ^ u32::from(*byte)) & 255) as usize];
    }
    !value
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot(source: &str) -> Snapshot {
        Snapshot {
            source: source.into(),
            original_path: None,
            selection: Selection {
                anchor: 0,
                head: source.len(),
            },
            live: true,
            markdown: true,
            label: "Recovered draft.md".into(),
            baseline: Baseline::Unknown,
        }
    }
    fn state() -> tempfile::TempDir {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        builder.tempdir().unwrap()
    }
    fn write_record(path: &Path, bytes: &[u8]) {
        let mut file = create_private(path).unwrap();
        file.write_all(bytes).unwrap();
        file.sync_all().unwrap();
    }

    #[test]
    fn pre_rename_recovery_record_remains_readable_and_byte_compatible() {
        // Frozen MLREC001 record: tab 7, generation 2, untitled UTF-8 source.
        // This fixture does not derive its header/checksum from the encoder.
        const RECORD: &[u8] = &[
            0x4d, 0x4c, 0x52, 0x45, 0x43, 0x30, 0x30, 0x31, 0x3e, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x0f, 0xda, 0x83, 0x51, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x06, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x4c, 0x65, 0x67, 0x61, 0x63, 0x79, 0x63, 0x61, 0x66, 0xc3, 0xa9, 0x0a,
        ];
        let expected = Snapshot {
            source: "café\n".into(),
            original_path: None,
            selection: Selection { anchor: 0, head: 3 },
            live: true,
            markdown: true,
            label: "Legacy".into(),
            baseline: Baseline::Unknown,
        };
        assert_eq!(decode(RECORD, 7, 2).unwrap(), expected);
        assert_eq!(encode(7, 2, &expected).unwrap(), RECORD);
    }

    #[test]
    fn a_record_for_a_file_notes_its_baseline_in_the_newer_format() {
        // Frozen MLREC002 record: tab 1, generation 1, path "/n", a file that
        // held "hello". It was put together apart from the encoder.
        const RECORD: &[u8] = &[
            0x4d, 0x4c, 0x52, 0x45, 0x43, 0x30, 0x30, 0x32, 0x44, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x48, 0x2f, 0xad, 0x13, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x00,
            0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x02, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x86, 0xa6, 0x10, 0x36, 0x6e,
            0x2f, 0x6e, 0x68, 0x69,
        ];
        let mut expected = snapshot("hi");
        expected.selection.anchor = 2;
        expected.markdown = false;
        expected.label = "n".into();
        expected.original_path = Some("/n".into());
        expected.baseline = Baseline::of(Some(b"hello"));
        #[cfg(unix)]
        assert_eq!(encode(1, 1, &expected).unwrap(), RECORD);
        assert_eq!(decode(RECORD, 1, 1).unwrap(), expected);
        // A file that was not there yet has no length or checksum.
        expected.baseline = Baseline::of(None);
        let mut missing = encode(1, 1, &expected).unwrap();
        assert_eq!(decode(&missing, 1, 1).unwrap(), expected);
        missing[71] = 1;
        let crc = crc32(&missing[20..]);
        missing[16..20].copy_from_slice(&crc.to_le_bytes());
        assert!(decode(&missing, 1, 1).is_err());
    }

    /// Make everything in `directory` `age` old, itself included.
    #[cfg(unix)]
    fn grow_old(directory: &Path, age: Duration) {
        let then = SystemTime::now() - age;
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            OpenOptions::new()
                .write(true)
                .open(path)
                .and_then(|file| file.set_modified(then))
                .unwrap();
        }
        let directory = File::open(directory).unwrap();
        directory.set_modified(then).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn tidying_removes_empty_folders_but_never_one_in_use_or_one_with_records() {
        let directory = state();
        let hour = Duration::from_secs(3600);
        let folder = |name: &str| {
            use std::os::unix::fs::DirBuilderExt;
            let path = directory.path().join(name);
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            path
        };
        let bare = folder("session-bare");
        // A crash while a checkpoint was being written, after a mark.
        let partial = folder("session-partial");
        create_private(&partial.join(LOCK_NAME)).unwrap();
        create_private(&partial.join(mark_name(3))).unwrap();
        write_record(&partial.join(".checkpoint-x1y2"), b"MLREC0");
        let corrupt = folder("session-corrupt");
        create_private(&corrupt.join(LOCK_NAME)).unwrap();
        write_record(&corrupt.join(record_name(1, 1)), b"MLREC001 cut");
        let foreign = folder("session-foreign");
        create_private(&foreign.join(LOCK_NAME)).unwrap();
        write_record(&foreign.join("notes"), b"not pica's");
        let elsewhere = folder("backup");
        for path in [&bare, &partial, &corrupt, &foreign, &elsewhere] {
            grow_old(path, hour);
        }
        let running = Store::open(directory.path()).unwrap();
        grow_old(&running.session, hour);
        // Another pica that has made its folder and not yet its lock.
        let starting = folder("session-starting");
        let mut store = Store::open(directory.path()).unwrap();
        assert!(!store.tidy().unwrap());
        assert!(!bare.exists() && !partial.exists());
        for path in [&corrupt, &foreign, &elsewhere, &running.session, &starting] {
            assert!(path.exists(), "{path:?}");
        }
        assert_eq!(fs::read(foreign.join("notes")).unwrap(), b"not pica's");
        assert!(corrupt.join(record_name(1, 1)).exists());
    }

    #[cfg(unix)]
    #[test]
    fn untitled_text_goes_after_two_weeks_and_edits_to_files_never_do() {
        let directory = state();
        let mut writer = Store::open(directory.path()).unwrap();
        let mut named = snapshot("edits");
        named.original_path = Some("/somewhere/notes.md".into());
        writer.checkpoint(1, &snapshot("scrap")).unwrap();
        writer.checkpoint(2, &named).unwrap();
        writer.checkpoint(3, &snapshot(" \n\n")).unwrap();
        let session = writer.session.clone();
        drop(writer);
        let mut store = Store::open(directory.path()).unwrap();
        let texts = |store: &Store| {
            let mut texts: Vec<_> = store
                .find(|_| true)
                .into_iter()
                .map(|kept| (kept.snapshot.source, kept.seen))
                .collect();
            texts.sort();
            texts
        };
        // Blank text is not worth a word. The rest is news until it is marked.
        assert!(store.tidy().unwrap());
        assert!(store.tidy().unwrap());
        let edits = ("edits".to_owned(), false);
        assert_eq!(texts(&store), [edits.clone(), ("scrap".to_owned(), false)]);
        for kept in store.find(|path| path.is_none()) {
            store.mark_seen(&kept).unwrap();
            store.mark_seen(&kept).unwrap();
        }
        assert!(!store.tidy().unwrap());
        assert_eq!(texts(&store), [edits.clone(), ("scrap".to_owned(), true)]);
        let days = |days: u64| Duration::from_secs(days * 24 * 3600);
        grow_old(&session, days(13));
        store.tidy().unwrap();
        assert_eq!(texts(&store).len(), 2);
        grow_old(&session, days(15));
        store.tidy().unwrap();
        assert_eq!(texts(&store), std::slice::from_ref(&edits));
        grow_old(&session, days(1500));
        store.tidy().unwrap();
        assert_eq!(texts(&store), [edits]);
        // Discarding the last record takes the folder and its marks along,
        // and only the store that found it may do so.
        let kept = store.find(|_| true);
        let mut other = Store::open(directory.path()).unwrap();
        assert!(other.discard(&kept[0]).is_err());
        store.discard(&kept[0]).unwrap();
        assert!(!session.exists());
    }

    #[test]
    fn records_outlive_the_process_at_once_and_settle_to_one_each() {
        for settled in [false, true] {
            let directory = state();
            let mut store = Store::open(directory.path()).unwrap();
            store.checkpoint(1, &snapshot("one")).unwrap();
            store.checkpoint(2, &snapshot("two")).unwrap();
            store.settle().unwrap();
            store.checkpoint(1, &snapshot("one more")).unwrap();
            store.checkpoint(1, &snapshot("one more time")).unwrap();
            store.checkpoint(3, &snapshot("three")).unwrap();
            store.remove(2).unwrap();
            if settled {
                store.settle().unwrap();
            }
            let session = store.session.clone();
            drop(store);
            let files = session_entries(&session).unwrap().len();
            // Without the disk's word for the newest, the last one that has it
            // stays. What came between them is of no use to anyone.
            assert_eq!(files, if settled { 3 } else { 4 });
            let mut store = Store::open(directory.path()).unwrap();
            let found = store.find(|_| true);
            let mut texts: Vec<_> = found.iter().map(|kept| &kept.snapshot.source).collect();
            texts.sort();
            assert_eq!(texts, ["one more time", "three"]);
            for kept in &found {
                store.discard(kept).unwrap();
            }
            assert!(!session.exists());
        }
        // With nothing left to keep, leaving takes the folder along.
        let directory = state();
        let mut store = Store::open(directory.path()).unwrap();
        store.checkpoint(1, &snapshot("one")).unwrap();
        store.settle().unwrap();
        store.checkpoint(1, &snapshot("one more")).unwrap();
        store.finish_clean().unwrap();
        assert!(!store.session.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_session_is_let_go_of_even_while_a_copy_of_its_lock_is_open() {
        let directory = state();
        let mut store = Store::open(directory.path()).unwrap();
        store.checkpoint(1, &snapshot("kept")).unwrap();
        // What a child process holds between its start and its own program.
        let copy = store.lock.as_ref().unwrap().try_clone().unwrap();
        let reader = Store::open(directory.path()).unwrap();
        assert_eq!(reader.scan(|_| true).unwrap().candidates.len(), 0);
        drop(store);
        let listing = reader.scan(|_| true).unwrap();
        assert_eq!(listing.candidates.len(), 1);
        let leased = listing.candidates[0].lease.lock.try_clone().unwrap();
        let other = Store::open(directory.path()).unwrap();
        assert_eq!(other.scan(|_| true).unwrap().candidates.len(), 0);
        drop(listing);
        assert_eq!(other.scan(|_| true).unwrap().candidates.len(), 1);
        drop((copy, leased));
    }

    #[test]
    fn named_and_untitled_round_trip_exact_source_selection_and_metadata() {
        let directory = state();
        let original = directory.path().join("original.md");
        fs::write(&original, b"original").unwrap();
        let root = directory.path().join("state");
        let mut writer = Store::open(&root).unwrap();
        let mut named = snapshot("\u{feff}# Café\r\n- [ ] 界 e\u{301}\n");
        named.original_path = Some(original.clone());
        named.selection = Selection {
            anchor: named.source.len(),
            head: 3,
        };
        writer.checkpoint(41, &named).unwrap();
        writer.checkpoint(42, &snapshot("")).unwrap();
        let reader = Store::open(&root).unwrap();
        assert!(reader.scan(|_| true).unwrap().candidates.is_empty());
        drop(writer);
        let mut listing = reader.scan(|_| true).unwrap();
        assert!(listing.diagnostics.is_empty(), "{:?}", listing.diagnostics);
        assert_eq!(listing.candidates.len(), 2);
        listing.candidates.sort_by_key(|candidate| candidate.tab);
        assert_eq!(listing.candidates[0].snapshot, named);
        assert_eq!(listing.candidates[0].tab, 41);
        assert_eq!(listing.candidates[1].snapshot.source, "");
        assert_eq!(fs::read(original).unwrap(), b"original");
    }

    #[test]
    fn leases_exclude_live_sessions_and_competing_recovery_dialogs() {
        let directory = state();
        let mut writer = Store::open(directory.path()).unwrap();
        writer.checkpoint(1, &snapshot("draft")).unwrap();
        let first = Store::open(directory.path()).unwrap();
        let second = Store::open(directory.path()).unwrap();
        assert!(first.scan(|_| true).unwrap().candidates.is_empty());
        drop(writer);
        let lease = first.scan(|_| true).unwrap();
        assert_eq!(lease.candidates.len(), 1);
        assert!(second.scan(|_| true).unwrap().candidates.is_empty());
        drop(lease);
        assert_eq!(second.scan(|_| true).unwrap().candidates.len(), 1);
    }

    #[test]
    fn typing_goes_on_while_the_disk_is_asked_and_loses_no_good_generation() {
        let directory = state();
        let mut store = Store::open(directory.path()).unwrap();
        let names = |store: &Store| {
            let mut found = vec![];
            for name in session_entries(&store.session).unwrap() {
                found.extend(parse_record_name(&name).map(|(_, generation)| generation));
            }
            found
        };
        store.checkpoint(1, &snapshot("one")).unwrap();
        store.settle().unwrap();
        assert!(!store.is_unconfirmed());
        store.checkpoint(1, &snapshot("two")).unwrap();
        let asked = store.unconfirmed().unwrap();
        for text in ["three", "four", "five"] {
            store.checkpoint(1, &snapshot(text)).unwrap();
        }
        // The one the disk has, the one it is asked about, and the newest.
        assert_eq!(names(&store), [1, 2, 5]);
        assert!(store.is_unconfirmed());
        store.confirm(&asked, true);
        assert_eq!(names(&store), [2, 5]);
        // A disk that refuses gets asked again, and nothing good goes.
        let asked = store.unconfirmed().unwrap();
        store.confirm(&asked, false);
        assert!(store.is_unconfirmed());
        let asked = store.unconfirmed().unwrap();
        store.checkpoint(1, &snapshot("six")).unwrap();
        store.confirm(&asked, false);
        assert_eq!(names(&store), [2, 6]);
        // Saved while the disk was still busy with it.
        let asked = store.unconfirmed().unwrap();
        store.remove(1).unwrap();
        store.confirm(&asked, true);
        assert!(names(&store).is_empty() && store.is_idle());
    }

    #[test]
    fn a_restored_text_keeps_its_old_copy_until_the_disk_has_the_new_one() {
        let directory = state();
        let mut writer = Store::open(directory.path()).unwrap();
        let original = snapshot("precious");
        writer.checkpoint(1, &original).unwrap();
        let old = writer.session.clone();
        drop(writer);
        let mut reader = Store::open(directory.path()).unwrap();
        let mut other = Store::open(directory.path()).unwrap();
        let find = |store: &Store| store.find(|_| true).remove(0);
        // Only its own text can take its place, and only where it was found.
        assert!(
            reader
                .adopt(1, &snapshot("different"), find(&reader))
                .is_err()
        );
        assert!(other.adopt(1, &original, find(&reader)).is_err());
        assert!(old.exists() && reader.is_idle() && other.is_idle());
        // More is typed before the disk has confirmed the first copy.
        reader.adopt(1, &original, find(&reader)).unwrap();
        assert!(!reader.is_idle());
        let asked = reader.unconfirmed().unwrap();
        reader.checkpoint(1, &snapshot("precious more")).unwrap();
        reader.confirm(&asked, false);
        assert!(old.exists());
        reader.settle().unwrap();
        assert!(!old.exists());
        drop(reader);
        assert_eq!(find(&other).snapshot.source, "precious more");
        // Saving, undoing or discarding it is the end of both.
        for clean in [false, true] {
            let mut reader = Store::open(directory.path()).unwrap();
            reader.checkpoint(3, &original).unwrap();
            drop(reader);
            let mut reader = Store::open(directory.path()).unwrap();
            let kept = reader
                .find(|_| true)
                .into_iter()
                .find(|kept| kept.snapshot == original)
                .unwrap();
            let old = kept.lease.directory.clone();
            reader.adopt(9, &original, kept).unwrap();
            assert!(old.exists());
            if clean {
                reader.finish_clean().unwrap();
            } else {
                reader.remove(9).unwrap();
            }
            assert!(!old.exists());
        }
    }

    #[test]
    fn failed_atomic_publish_and_invalid_updates_retain_previous_generation() {
        let directory = state();
        let mut store = Store::open(directory.path()).unwrap();
        store.checkpoint(7, &snapshot("good")).unwrap();
        let old = store.owned[&7].path.clone();
        let blocked = store.session.join(record_name(7, 2));
        fs::create_dir(&blocked).unwrap();
        assert!(store.checkpoint(7, &snapshot("new")).is_err());
        assert_eq!(read_record(&old, MAX_RECORD_BYTES).unwrap().source, "good");
        fs::remove_dir(blocked).unwrap();
        let mut invalid = snapshot("e\u{301}");
        invalid.selection.head = 1;
        assert!(store.checkpoint(7, &invalid).is_err());
        assert!(
            store
                .checkpoint(7, &snapshot(&"x".repeat(MAX_SOURCE_BYTES + 1)))
                .is_err()
        );
        assert_eq!(read_record(&old, MAX_RECORD_BYTES).unwrap().source, "good");
        store.checkpoint(7, &snapshot("new")).unwrap();
        assert!(!old.exists());
        let next = store.owned[&7].path.clone();
        drop(store);
        let listing = Store::open(directory.path())
            .unwrap()
            .scan(|_| true)
            .unwrap();
        assert_eq!(listing.candidates.len(), 1);
        assert_eq!(listing.candidates[0].snapshot.source, "new");
        assert!(next.exists());
    }

    #[test]
    fn corrupt_new_generation_falls_back_and_all_invalid_data_stays_on_disk() {
        let directory = state();
        let mut store = Store::open(directory.path()).unwrap();
        store.checkpoint(1, &snapshot("good")).unwrap();
        let corrupt = store.session.join(record_name(1, 2));
        let mut bytes = encode(1, 2, &snapshot("new")).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        write_record(&corrupt, &bytes);
        let truncated = store.session.join(record_name(2, 1));
        write_record(&truncated, b"MLREC001");
        let version = store.session.join(record_name(3, 1));
        let mut bytes = encode(3, 1, &snapshot("later")).unwrap();
        bytes[7] = b'9';
        write_record(&version, &bytes);
        let huge = store.session.join(record_name(4, 1));
        let file = create_private(&huge).unwrap();
        file.set_len(MAX_RECORD_BYTES as u64 + 1).unwrap();
        drop(store);
        let mut reader = Store::open(directory.path()).unwrap();
        let listing = reader.scan(|_| true).unwrap();
        assert_eq!(listing.candidates.len(), 1);
        assert_eq!(listing.candidates[0].snapshot.source, "good");
        assert_eq!(listing.diagnostics.len(), 4);
        let kept = listing.candidates.into_iter().next().unwrap();
        let good = kept.records[0].0.clone();
        reader.adopt(1, &kept.snapshot.clone(), kept).unwrap();
        reader.settle().unwrap();
        assert!(!good.exists());
        for path in [corrupt, truncated, version, huge] {
            assert!(path.exists());
        }
    }

    #[test]
    fn checksum_correct_invalid_utf8_lengths_identity_and_selection_are_rejected() {
        let source = snapshot("hi");
        let original = encode(1, 1, &source).unwrap();
        let repair = |bytes: &mut Vec<u8>| {
            let crc = crc32(&bytes[20..]);
            bytes[16..20].copy_from_slice(&crc.to_le_bytes());
        };
        let mut utf8 = original.clone();
        *utf8.last_mut().unwrap() = 255;
        repair(&mut utf8);
        assert!(decode(&utf8, 1, 1).is_err());
        let mut size = original.clone();
        size[62..70].copy_from_slice(&u64::MAX.to_le_bytes());
        repair(&mut size);
        assert!(decode(&size, 1, 1).is_err());
        let mut selection = original.clone();
        selection[36..44].copy_from_slice(&999u64.to_le_bytes());
        repair(&mut selection);
        assert!(decode(&selection, 1, 1).is_err());
        assert!(decode(&original, 2, 1).is_err());
        for length in [0, 7, 19, 20, original.len() - 1] {
            assert!(decode(&original[..length], 1, 1).is_err());
        }
        assert_eq!(crc32(b"123456789"), 0xcbf43926);
    }

    #[test]
    fn known_removal_clean_exit_and_drop_have_distinct_scopes() {
        let directory = state();
        let mut first = Store::open(directory.path()).unwrap();
        let mut other = Store::open(directory.path()).unwrap();
        first.checkpoint(1, &snapshot("one")).unwrap();
        other.checkpoint(1, &snapshot("other")).unwrap();
        let foreign = other.owned[&1].path.clone();
        first.remove(999).unwrap();
        assert!(first.owned[&1].path.exists());
        first.remove(1).unwrap();
        assert!(first.owned.is_empty());
        assert!(foreign.exists());
        let path = first.session.clone();
        first.finish_clean().unwrap();
        assert!(!path.exists());
        assert!(foreign.exists());
        assert!(first.checkpoint(2, &snapshot("closed")).is_err());
        drop(other);
        let reader = Store::open(directory.path()).unwrap();
        assert_eq!(reader.scan(|_| true).unwrap().candidates.len(), 1);
    }

    #[test]
    fn cleanup_refuses_unknown_or_corrupt_entries_without_partial_removal() {
        let directory = state();
        let mut store = Store::open(directory.path()).unwrap();
        store.checkpoint(1, &snapshot("keep")).unwrap();
        let known = store.owned[&1].path.clone();
        let unknown = store.session.join("unexpected");
        write_record(&unknown, b"unknown");
        assert!(store.finish_clean().is_err());
        assert!(known.exists());
        assert!(unknown.exists());
        fs::remove_file(unknown).unwrap();
        let unknown = store.session.join(record_name(99, 1));
        write_record(&unknown, &encode(99, 1, &snapshot("unowned")).unwrap());
        store.remove(99).unwrap();
        assert!(unknown.exists());
        assert!(store.finish_clean().is_err());
        assert!(known.exists());
        fs::remove_file(unknown).unwrap();
        let corrupt = store.session.join(record_name(1, 2));
        write_record(&corrupt, b"bad");
        assert!(store.remove(1).is_err());
        assert!(known.exists());
        assert!(store.finish_clean().is_err());
        assert!(corrupt.exists());
    }

    #[test]
    fn changed_candidate_is_retained_even_after_a_matching_checkpoint() {
        let directory = state();
        let mut writer = Store::open(directory.path()).unwrap();
        writer.checkpoint(1, &snapshot("old")).unwrap();
        drop(writer);
        let mut reader = Store::open(directory.path()).unwrap();
        let listing = reader.scan(|_| true).unwrap();
        let candidate = listing.candidates.into_iter().next().unwrap();
        let path = candidate.records[0].0.clone();
        reader
            .adopt(1, &candidate.snapshot.clone(), candidate)
            .unwrap();
        fs::write(&path, b"changed").unwrap();
        reader.settle().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"changed");
    }

    #[test]
    fn discovery_counts_are_bounded_and_overflow_is_reported_without_deleting() {
        let directory = state();
        let mut writer = Store::open(directory.path()).unwrap();
        for id in 0..(MAX_RECORDS as u64 + 2) {
            writer.checkpoint(id, &snapshot("small")).unwrap();
        }
        let session = writer.session.clone();
        drop(writer);
        let reader = Store::open(directory.path()).unwrap();
        let listing = reader.scan(|_| true).unwrap();
        assert_eq!(listing.candidates.len(), MAX_RECORDS);
        assert!(!listing.diagnostics.is_empty());
        assert_eq!(session_entries(&session).unwrap().len(), MAX_RECORDS + 3);
    }

    #[cfg(unix)]
    #[test]
    fn private_permissions_non_utf8_paths_and_symlinks_are_handled_conservatively() {
        use std::os::unix::{
            ffi::OsStringExt,
            fs::{MetadataExt, PermissionsExt, symlink},
        };
        let directory = state();
        let root = directory.path().join("state");
        let mut store = Store::open(&root).unwrap();
        let mut snap = snapshot("draft");
        snap.original_path = Some(PathBuf::from(OsString::from_vec(
            b"/tmp/non-utf8-\xff.md".to_vec(),
        )));
        store.checkpoint(1, &snap).unwrap();
        for path in [&root, &store.session] {
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o700);
        }
        for path in [&store.owned[&1].path, &store.session.join(LOCK_NAME)] {
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o600);
        }
        let original = directory.path().join("original");
        fs::write(&original, b"untouched").unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(0o600)).unwrap();
        let linked = store.session.join(record_name(2, 1));
        symlink(&original, &linked).unwrap();
        let hard = store.session.join(record_name(3, 1));
        fs::hard_link(&original, &hard).unwrap();
        let fifo = store.session.join(record_name(4, 1));
        let fifo_c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        drop(store);
        let reader = Store::open(&root).unwrap();
        let listing = reader.scan(|_| true).unwrap();
        assert_eq!(listing.candidates.len(), 1);
        assert_eq!(listing.candidates[0].snapshot, snap);
        assert_eq!(listing.diagnostics.len(), 3);
        assert_eq!(fs::read(&original).unwrap(), b"untouched");
        let alias = directory.path().join("alias");
        symlink(&root, &alias).unwrap();
        assert!(Store::open(alias).is_err());
        let public = directory.path().join("public");
        fs::create_dir(&public).unwrap();
        fs::set_permissions(&public, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Store::open(public).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_and_replaced_session_entries_are_retained() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let directory = state();
        let mut writer = Store::open(directory.path()).unwrap();
        writer.checkpoint(1, &snapshot("keep")).unwrap();
        let session = writer.session.clone();
        let record = writer.owned[&1].path.clone();
        drop(writer);
        fs::set_permissions(&record, fs::Permissions::from_mode(0o0)).unwrap();
        let reader = Store::open(directory.path()).unwrap();
        let listing = reader.scan(|_| true).unwrap();
        if unsafe { libc::geteuid() } != 0 {
            assert!(listing.candidates.is_empty());
            assert_eq!(listing.diagnostics.len(), 1);
        }
        assert!(record.exists());
        fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
        drop(listing);
        let saved = directory.path().join("moved");
        fs::rename(&session, &saved).unwrap();
        symlink(&saved, &session).unwrap();
        let listing = reader.scan(|_| true).unwrap();
        assert!(listing.candidates.is_empty());
        assert!(!listing.diagnostics.is_empty());
        assert!(saved.exists());
    }

    #[test]
    fn crash_writer_subprocess() {
        let Some(root) = std::env::var_os("PICA_RECOVERY_TEST_ROOT") else {
            return;
        };
        let mut store = Store::open(root).unwrap();
        store
            .checkpoint(8, &snapshot("survives an abrupt exit"))
            .unwrap();
        fs::write(
            std::env::var_os("PICA_RECOVERY_TEST_READY").unwrap(),
            b"ready",
        )
        .unwrap();
        loop {
            std::thread::park();
        }
    }

    #[test]
    fn process_death_releases_lock_and_preserves_the_last_durable_snapshot() {
        use std::{
            process::{Child, Command, Stdio},
            time::{Duration, Instant},
        };
        struct ChildGuard(Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let directory = state();
        let root = directory.path().join("state");
        let ready = directory.path().join("ready");
        let mut child = ChildGuard(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "recovery::tests::crash_writer_subprocess",
                    "--nocapture",
                ])
                .env("PICA_RECOVERY_TEST_ROOT", &root)
                .env("PICA_RECOVERY_TEST_READY", &ready)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let until = Instant::now() + Duration::from_secs(5);
        while !ready.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready.exists(), "child failed to checkpoint");
        let reader = Store::open(&root).unwrap();
        assert!(reader.scan(|_| true).unwrap().candidates.is_empty());
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let listing = reader.scan(|_| true).unwrap();
        assert_eq!(listing.candidates.len(), 1);
        assert_eq!(
            listing.candidates[0].snapshot.source,
            "survives an abrupt exit"
        );
    }
    #[test]
    fn maximum_source_round_trips_and_a_candidate_changed_in_memory_is_never_adopted() {
        let directory = state();
        let mut writer = Store::open(directory.path()).unwrap();
        let large = snapshot(&"x".repeat(MAX_SOURCE_BYTES));
        writer.checkpoint(1, &large).unwrap();
        drop(writer);
        let mut reader = Store::open(directory.path()).unwrap();
        let mut listing = reader.scan(|_| true).unwrap();
        assert_eq!(listing.candidates.len(), 1);
        assert_eq!(listing.candidates[0].snapshot, large);
        let original = listing.candidates[0].records[0].0.clone();
        listing.candidates[0].snapshot.source = "different".into();
        let changed = listing.candidates.remove(0);
        assert!(reader.adopt(1, &snapshot("different"), changed).is_err());
        reader.settle().unwrap();
        assert!(original.exists());
    }

    #[test]
    fn superseded_corrupt_generation_is_preserved_and_blocks_destructive_cleanup() {
        let directory = state();
        let mut writer = Store::open(directory.path()).unwrap();
        writer.checkpoint(1, &snapshot("first")).unwrap();
        let old = writer.owned[&1].path.clone();
        fs::write(&old, b"corrupted old snapshot").unwrap();
        writer.checkpoint(1, &snapshot("second")).unwrap();
        assert!(old.exists());
        assert!(writer.remove(1).is_err());
        assert!(writer.owned[&1].path.exists());
        drop(writer);
        let reader = Store::open(directory.path()).unwrap();
        let listing = reader.scan(|_| true).unwrap();
        assert_eq!(listing.candidates.len(), 1);
        assert_eq!(listing.candidates[0].snapshot.source, "second");
        assert_eq!(listing.diagnostics.len(), 1);
    }
}
