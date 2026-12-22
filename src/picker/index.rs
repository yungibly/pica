//! Every file of a project, found in the background. Folders nearest the root
//! come first, so a folder too large to list whole still offers the files a
//! person is likely to want. Nothing here blocks the caller, and dropping a
//! `Walk` stops it.
use super::changes::{self, Moves};
use crate::syntax::Language;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsStr,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};

/// The most files one project lists.
pub const MAX_FILES: usize = 200_000;
/// Folders waiting to be read, at most. Reached only in trees far past
/// `MAX_FILES`.
const MAX_WAITING: usize = 200_000;
/// Names read from one folder, at most.
const MAX_NAMES: usize = 100_000;
/// Repositories inside the project whose history is read, at most.
const MAX_REPOSITORIES: usize = 256;
/// Files handed over at a time from a large folder.
const BATCH: usize = 1024;
const SNIFF_BYTES: u64 = 512;

/// One file, named by its path below the root with `/` between folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: Box<str>,
    /// Where the file's own name starts in `path`.
    pub name: u32,
    /// How many folders it is in.
    pub depth: u16,
    /// Whether it, or a folder it is in, is a dot file.
    pub hidden: bool,
    /// The letters in `path`, to rule files out quickly.
    pub letters: u64,
    /// When it was last written, in milliseconds since 1970, or 0.
    pub modified: i64,
    /// Its path as the system spells it, when that is not UTF-8.
    raw: Option<Box<Path>>,
}

impl File {
    pub fn new(relative: &Path, modified: i64) -> Self {
        let text = relative.to_string_lossy();
        #[cfg(windows)]
        let text = std::borrow::Cow::Owned::<str>(text.replace('\\', "/"));
        let raw = relative.to_str().is_none().then(|| relative.into());
        Self {
            name: text.rfind('/').map_or(0, |slash| slash + 1) as u32,
            depth: text.bytes().filter(|byte| *byte == b'/').count() as u16,
            hidden: text.split('/').any(|part| part.starts_with('.')),
            letters: super::rank::letters(&text),
            modified,
            path: text.into(),
            raw,
        }
    }

    pub fn name(&self) -> &str {
        &self.path[self.name as usize..]
    }

    pub fn relative(&self) -> &Path {
        self.raw
            .as_deref()
            .unwrap_or_else(|| Path::new(self.path.as_ref()))
    }
}

/// The folder a picker opened in `folder` covers: the Git repository around
/// it, or the folder itself.
pub fn project(folder: &Path) -> PathBuf {
    let folder = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_owned());
    folder
        .ancestors()
        .find(|above| is_repository(above))
        .unwrap_or(&folder)
        .to_owned()
}

/// A checkout has a `.git` folder; a worktree or a submodule has a file.
fn is_repository(folder: &Path) -> bool {
    fs::symlink_metadata(folder.join(".git")).is_ok() && !is_home(folder)
}

/// Some people keep their settings in a repository that is their home folder,
/// and have it ignore everything else. It is not the project of what is in it.
fn is_home(folder: &Path) -> bool {
    crate::paths::home().is_some_and(|home| home == folder)
}

/// What a folder's own ignore files say, and the folder above it.
struct Rules {
    above: Option<Arc<Rules>>,
    /// `.ignore`, which outranks every `.gitignore`.
    ignore: Option<Gitignore>,
    /// `.gitignore`, read only inside a repository.
    git: Option<Gitignore>,
    /// Set on a repository's top folder: `.git/info/exclude`, then the
    /// user's global excludes. Rules above it say nothing about its files.
    top: Option<[Gitignore; 2]>,
    /// Whether this folder is in a repository at all.
    repository: bool,
    /// Where that repository keeps what its worktrees share.
    common: Option<Arc<Path>>,
}

impl Rules {
    /// The rules of `folder`, below `above`. `top` says it holds a `.git`.
    fn read(folder: &Path, above: Option<Arc<Rules>>, top: bool) -> Arc<Self> {
        let repository = top || above.as_ref().is_some_and(|rules| rules.repository);
        let read = |name: &str| {
            let path = folder.join(name);
            // A FIFO by this name would block whoever opened it.
            if !fs::metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
                return None;
            }
            let mut builder = GitignoreBuilder::new(folder);
            // A line that is not a pattern is skipped, as Git skips it.
            builder.add(path);
            builder.build().ok().filter(|rules| !rules.is_empty())
        };
        let ignore = read(".ignore");
        let git = repository.then(|| read(".gitignore")).flatten();
        if !top
            && ignore.is_none()
            && git.is_none()
            && let Some(above) = above
        {
            return above;
        }
        let common = if top {
            common(folder)
        } else {
            above.as_ref().and_then(|rules| rules.common.clone())
        };
        let top = top.then(|| {
            let mut exclude = GitignoreBuilder::new(folder);
            if let Some(common) = &common {
                let path = common.join("info/exclude");
                if fs::metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
                    exclude.add(path);
                }
            }
            [
                exclude.build().unwrap_or_else(|_| Gitignore::empty()),
                GitignoreBuilder::new(folder).build_global().0,
            ]
        });
        Arc::new(Self {
            above,
            ignore,
            git,
            top,
            repository,
            common,
        })
    }

    /// The rules above `root` that reach into it: those of the repository it
    /// is in, when it is not the repository's top folder itself.
    fn above(root: &Path) -> Option<Arc<Self>> {
        if is_repository(root) {
            return None;
        }
        let top = root
            .ancestors()
            .skip(1)
            .find(|above| is_repository(above))?;
        let mut folders: Vec<_> = root
            .ancestors()
            .skip(1)
            .take_while(|above| above.starts_with(top))
            .collect();
        folders.reverse();
        let mut rules = None;
        for folder in folders {
            rules = Some(Self::read(folder, rules.take(), folder == top));
        }
        rules
    }

    fn ignores(&self, path: &Path, directory: bool) -> bool {
        let chain = || std::iter::successors(Some(self), |rules| rules.above.as_deref());
        for rules in chain() {
            if let Some(found) = rules.ignore.as_ref().map(|r| r.matched(path, directory))
                && !found.is_none()
            {
                return found.is_ignore();
            }
        }
        for rules in chain() {
            let own = rules.git.iter().chain(rules.top.iter().flatten());
            for set in own {
                let found = set.matched(path, directory);
                if !found.is_none() {
                    return found.is_ignore();
                }
            }
            if rules.top.is_some() {
                break;
            }
        }
        false
    }
}

/// Where the repository checked out in `folder` keeps what all its worktrees
/// share, with links resolved, so that two of them can be told to be one.
fn common(folder: &Path) -> Option<Arc<Path>> {
    let common = changes::common_directory(folder)?;
    Some(fs::canonicalize(&common).unwrap_or(common).into())
}

/// A folder to read.
struct Folder {
    /// Below the root; empty for the root itself.
    relative: PathBuf,
    rules: Option<Arc<Rules>>,
    /// Whether it is a dot folder, or in one.
    hidden: bool,
}

#[derive(Default)]
struct Queue {
    /// Folders on the way to files the user has opened before.
    first: VecDeque<Folder>,
    next: VecDeque<Folder>,
    /// Dot folders outside a repository, where most hold caches.
    last: VecDeque<Folder>,
    /// Folders being read now.
    active: usize,
    finished: bool,
}

impl Queue {
    fn pop(&mut self) -> Option<Folder> {
        self.first
            .pop_front()
            .or_else(|| self.next.pop_front())
            .or_else(|| self.last.pop_front())
    }
    fn waiting(&self) -> usize {
        self.first.len() + self.next.len() + self.last.len()
    }
    fn clear(&mut self) {
        self.first.clear();
        self.next.clear();
        self.last.clear();
    }
}

struct Shared {
    root: PathBuf,
    /// Folders, below the root, to read before others.
    favorites: HashSet<PathBuf>,
    /// The most files to list.
    limit: usize,
    stop: AtomicBool,
    queue: Mutex<Queue>,
    /// Woken when a folder is queued, and when the walk ends.
    changed: Condvar,
    found: Mutex<Found>,
    count: AtomicUsize,
    /// Whether some files were left out for want of room.
    cut: AtomicBool,
}

/// What the walk has found since it was last asked.
#[derive(Default)]
pub struct Found {
    pub files: Vec<File>,
    /// Repositories, by their folder below the root, and what Git last did
    /// to the files in each.
    pub moves: Vec<(String, Moves)>,
}

/// Panics elsewhere must not take the picker with them.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub struct Walk(Arc<Shared>);

impl Walk {
    /// Start listing `root`. The folders in `favorites`, given below the root,
    /// are read first.
    pub fn start(root: PathBuf, favorites: HashSet<PathBuf>) -> Self {
        Self::bounded(root, favorites, MAX_FILES)
    }

    fn bounded(root: PathBuf, favorites: HashSet<PathBuf>, limit: usize) -> Self {
        let shared = Arc::new(Shared {
            root,
            favorites,
            limit,
            stop: AtomicBool::new(false),
            queue: Mutex::new(Queue::default()),
            changed: Condvar::new(),
            found: Mutex::new(Found::default()),
            count: AtomicUsize::new(0),
            cut: AtomicBool::new(false),
        });
        let threads = thread::available_parallelism().map_or(2, usize::from);
        // Reading the rules above the root is disk work too, so the first
        // folder is queued by the thread that reads them.
        locked(&shared.queue).active = 1;
        let mut started = false;
        for index in 0..threads.clamp(2, 6) {
            let shared = shared.clone();
            let spawned = thread::Builder::new()
                .name("pica-files".into())
                .spawn(move || {
                    if index == 0 {
                        let rules = Rules::above(&shared.root);
                        if rules.is_some() {
                            shared.report_repository_above();
                        }
                        let mut queue = locked(&shared.queue);
                        queue.next.push_back(Folder {
                            relative: PathBuf::new(),
                            rules,
                            hidden: false,
                        });
                        queue.active -= 1;
                        drop(queue);
                        shared.changed.notify_all();
                    }
                    shared.work();
                });
            started |= index == 0 && spawned.is_ok();
        }
        if !started {
            locked(&shared.queue).finished = true;
        }
        Self(shared)
    }

    /// Everything found since the last call.
    pub fn take(&self) -> Found {
        std::mem::take(&mut locked(&self.0.found))
    }

    /// Whether every folder has been read. Ask before `take`: what is taken
    /// after a finished walk is the last of it.
    pub fn finished(&self) -> bool {
        locked(&self.0.queue).finished
    }

    /// Whether the project holds more files than are listed.
    pub fn cut(&self) -> bool {
        self.0.cut.load(Ordering::Relaxed)
    }

    /// Give the walk up to `time` to finish; returns whether it has.
    pub fn wait(&self, time: Duration) -> bool {
        let end = Instant::now() + time;
        let mut queue = locked(&self.0.queue);
        while !queue.finished {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            queue = self
                .0
                .changed
                .wait_timeout(queue, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        true
    }
}

impl Drop for Walk {
    fn drop(&mut self) {
        // The threads are not waited for: one may be deep in a slow disk.
        self.0.stop.store(true, Ordering::Relaxed);
        self.0.changed.notify_all();
    }
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn work(&self) {
        let mut kinds = HashMap::new();
        loop {
            let folder = {
                let mut queue = locked(&self.queue);
                loop {
                    if self.stopped() || queue.finished {
                        return;
                    }
                    if let Some(folder) = queue.pop() {
                        queue.active += 1;
                        break folder;
                    }
                    if queue.active == 0 {
                        queue.finished = true;
                        self.changed.notify_all();
                        return;
                    }
                    queue = self
                        .changed
                        .wait(queue)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            };
            let mut below = self.read(folder, &mut kinds);
            let mut queue = locked(&self.queue);
            queue.active -= 1;
            if self.count.load(Ordering::Relaxed) >= self.limit {
                if queue.waiting() > 0 || !below.is_empty() {
                    self.cut.store(true, Ordering::Relaxed);
                }
                // Nothing more fits. The walk ends when the threads still
                // reading have handed over what they counted.
                queue.clear();
                below.clear();
            }
            for folder in below {
                if queue.waiting() >= MAX_WAITING {
                    self.cut.store(true, Ordering::Relaxed);
                    break;
                }
                let repository = folder.rules.as_ref().is_some_and(|rules| rules.repository);
                if self.favorites.contains(&folder.relative) {
                    queue.first.push_back(folder);
                } else if folder.hidden && !repository {
                    queue.last.push_back(folder);
                } else {
                    queue.next.push_back(folder);
                }
            }
            drop(queue);
            self.changed.notify_all();
        }
    }

    /// Read one folder: hand over its files, and return the folders in it.
    fn read(&self, folder: Folder, kinds: &mut HashMap<Box<OsStr>, Kind>) -> Vec<Folder> {
        let path = self.root.join(&folder.relative);
        let Ok(listing) = fs::read_dir(&path) else {
            return vec![];
        };
        let at_root = folder.relative.as_os_str().is_empty();
        let mut entries = Vec::new();
        let (mut repository, mut rules) = (false, false);
        for (index, entry) in listing.enumerate() {
            if self.stopped() {
                return vec![];
            }
            if index >= MAX_NAMES {
                self.cut.store(true, Ordering::Relaxed);
                break;
            }
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            match name.to_str() {
                // A file where the repository is elsewhere.
                Some(".git") => {
                    repository = !is_home(&path);
                    continue;
                }
                // Build tools and caches mark folders that hold nothing
                // worth keeping, let alone opening.
                Some("CACHEDIR.TAG") if !at_root => return vec![],
                Some(".gitignore" | ".ignore") => rules = true,
                _ => {}
            }
            entries.push((name, entry));
        }
        // Agents work in checkouts of their own, often kept inside the project.
        // Each would list every file of it once more.
        if repository
            && !at_root
            && let Some(around) = folder.rules.as_ref().and_then(|r| r.common.as_ref())
            && common(&path).as_ref() == Some(around)
        {
            return vec![];
        }
        let rules = if repository || rules {
            Some(Rules::read(&path, folder.rules, repository))
        } else {
            folder.rules
        };
        if repository {
            self.report_repository(&folder.relative, &path);
        }
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut below = Vec::new();
        let mut files = Vec::new();
        for (name, entry) in entries {
            if self.stopped() {
                return vec![];
            }
            let Ok(mut kind) = entry.file_type() else {
                continue;
            };
            let mut target = None;
            if kind.is_symlink() {
                // A link to a file is a file. A link to a folder is not
                // followed: what it leads to may be anywhere, or a loop.
                let Ok(metadata) = fs::metadata(entry.path()) else {
                    continue;
                };
                kind = metadata.file_type();
                if !kind.is_file() {
                    continue;
                }
                target = Some(metadata);
            }
            let directory = kind.is_dir();
            if !directory && !kind.is_file() || directory && skipped(&name) {
                continue;
            }
            let full = entry.path();
            if rules
                .as_ref()
                .is_some_and(|rules| rules.ignores(&full, directory))
            {
                continue;
            }
            let hidden = folder.hidden || name.as_encoded_bytes().starts_with(b".");
            let relative = folder.relative.join(&name);
            if directory {
                below.push(Folder {
                    relative,
                    rules: rules.clone(),
                    hidden,
                });
                continue;
            }
            if !is_text(&full, kinds) {
                continue;
            }
            let modified = target
                .or_else(|| entry.metadata().ok())
                .as_ref()
                .map_or(0, modified);
            files.push(File::new(&relative, modified));
            if files.len() >= BATCH && !self.hand_over(&mut files) {
                return vec![];
            }
        }
        self.hand_over(&mut files);
        below
    }

    /// Pass files on; returns whether there is room for more.
    fn hand_over(&self, files: &mut Vec<File>) -> bool {
        if files.is_empty() {
            return true;
        }
        let before = self.count.fetch_add(files.len(), Ordering::Relaxed);
        let room = self.limit.saturating_sub(before);
        if files.len() > room {
            self.cut.store(true, Ordering::Relaxed);
            files.truncate(room);
        }
        let after = before + files.len();
        locked(&self.found).files.append(files);
        after < self.limit
    }

    fn report_repository(&self, relative: &Path, folder: &Path) {
        let Some(moves) = changes::read_moves(folder) else {
            return;
        };
        let mut found = locked(&self.found);
        if found.moves.len() < MAX_REPOSITORIES {
            let mut prefix = relative.to_string_lossy().into_owned();
            if !prefix.is_empty() {
                prefix.push('/');
            }
            found.moves.push((prefix, moves));
        }
    }

    /// The root is a folder inside a repository, whose moves concern it too.
    fn report_repository_above(&self) {
        let top = self.root.ancestors().find(|above| is_repository(above));
        if let Some(top) = top {
            self.report_repository(Path::new(""), top);
        }
    }
}

pub(super) fn modified(metadata: &fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_millis() as i64)
}

/// Folders that never hold a file someone means to open: version control's
/// own, and those other programs fill and refill.
fn skipped(name: &OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(
            ".git"
                | ".hg"
                | ".svn"
                | ".jj"
                | "node_modules"
                | "__pycache__"
                | ".cache"
                | ".Trash"
                | ".venv"
                | ".tox"
                | ".mypy_cache"
        )
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Binary,
    /// The name does not tell; the file's first bytes do.
    Unknown,
}

/// Whether a file looks like text: by its name where that settles it, which
/// is nearly always, and otherwise by its first bytes.
fn is_text(path: &Path, kinds: &mut HashMap<Box<OsStr>, Kind>) -> bool {
    let kind = match path.extension() {
        Some(extension) => match kinds.get(extension) {
            Some(kind) => *kind,
            None => {
                let kind = kind(path, extension);
                // Names made up by a program can have any ending.
                if kinds.len() < 4096 {
                    kinds.insert(extension.into(), kind);
                }
                kind
            }
        },
        None if Language::for_path(path).is_some() => Kind::Text,
        None => Kind::Unknown,
    };
    match kind {
        Kind::Text => true,
        Kind::Binary => false,
        // One that cannot be read is listed, so opening it says why.
        Kind::Unknown => sniff(path).unwrap_or(true),
    }
}

/// What `is_text` says of one file on its own.
pub(super) fn looks_like_text(path: &Path) -> bool {
    is_text(path, &mut HashMap::new())
}

fn kind(path: &Path, extension: &OsStr) -> Kind {
    let Some(extension) = extension.to_str() else {
        return Kind::Unknown;
    };
    match extension.to_ascii_lowercase().as_str() {
        "md" | "markdown" | "mdown" | "mkd" | "mdx" | "txt" | "text" | "log" | "csv" | "tsv"
        | "svg" | "lock" | "conf" | "cfg" | "ini" | "env" | "example" | "snap" | "patch"
        | "diff" | "rst" | "adoc" | "org" | "tex" | "bib" | "proto" | "graphql" | "prisma"
        | "gradle" | "properties" | "plist" | "map" => Kind::Text,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "heic" | "bmp" | "tif" | "tiff"
        | "ico" | "icns" | "psd" | "pdf" | "zip" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "7z"
        | "rar" | "tar" | "jar" | "war" | "whl" | "egg" | "gem" | "crate" | "deb" | "rpm"
        | "dmg" | "iso" | "img" | "mp3" | "m4a" | "wav" | "flac" | "ogg" | "opus" | "mp4"
        | "m4v" | "mov" | "mkv" | "avi" | "webm" | "exe" | "dll" | "so" | "dylib" | "a" | "o"
        | "lib" | "obj" | "rlib" | "rmeta" | "pdb" | "wasm" | "class" | "pyc" | "pyo" | "pyd"
        | "woff" | "woff2" | "ttf" | "otf" | "eot" | "bin" | "dat" | "db" | "sqlite"
        | "sqlite3" | "parquet" | "npy" | "npz" | "pkl" | "onnx" | "safetensors" | "gguf"
        | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "swp" | "gpg" | "p12"
        | "keystore" | "jks" => Kind::Binary,
        _ if Language::for_path(path).is_some() => Kind::Text,
        _ => Kind::Unknown,
    }
}

fn sniff(path: &Path) -> std::io::Result<bool> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Ok(false);
    }
    let mut bytes = Vec::with_capacity(SNIFF_BYTES as usize);
    file.take(SNIFF_BYTES).read_to_end(&mut bytes)?;
    if bytes.contains(&0) {
        return Ok(false);
    }
    Ok(match std::str::from_utf8(&bytes) {
        Ok(_) => true,
        // A character may be cut in two at the end of the sample.
        Err(error) => error.error_len().is_none(),
    })
}

#[cfg(test)]
#[path = "index_tests.rs"]
mod tests;
