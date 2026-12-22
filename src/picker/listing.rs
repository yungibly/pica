//! The files of one project, as far as they have been found, and what is known
//! of them.
use super::{
    changes::{self, Moves},
    index::{File, Walk},
    order,
    rank::{self, Query, Signal},
};
use std::{
    cmp::Ordering as Order,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// How long files may gather before the list takes them in, at least. A large
/// list takes longer, so that sorting it never crowds out the keys.
const GATHER: Duration = Duration::from_millis(30);
/// The largest project whose files are listed by when somebody changed them,
/// however long ago. In larger folders it is mostly programs that write.
const BY_CHANGE: usize = 20_000;

pub struct Listing {
    pub root: PathBuf,
    /// In the order they were found, so a place in it lasts.
    pub files: Vec<File>,
    moves: Vec<(String, Moves)>,
    /// Places in `files`, in the plain order, and the reverse.
    plain: Vec<u32>,
    position: Vec<u32>,
    /// Files opened before, and how much, by their path below the root.
    opened: HashMap<PathBuf, f64>,
    signals: HashMap<u32, Signal>,
    /// What somebody changed lately, newest first, and at any time.
    changed: Vec<u32>,
    earlier: Vec<u32>,
    /// `None` once every file is here.
    walk: Option<Walk>,
    cut: bool,
    next: Instant,
}

/// A list on its way. Dropping this gives it up.
pub struct Making {
    receiver: Option<mpsc::Receiver<Listing>>,
    stop: Arc<AtomicBool>,
}

impl Making {
    /// The whole list, if it is there within `time`.
    pub fn done(&mut self, time: Duration) -> Option<Listing> {
        let received = self.receiver.as_ref()?.recv_timeout(time);
        if matches!(received, Err(mpsc::RecvTimeoutError::Disconnected)) {
            self.receiver = None;
        }
        received.ok()
    }

    pub fn failed(&self) -> bool {
        self.receiver.is_none()
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as i64)
}

impl Listing {
    pub fn start(root: PathBuf, opened: HashMap<PathBuf, f64>) -> Self {
        let favorites: HashSet<PathBuf> = opened
            .keys()
            .flat_map(|path| path.ancestors().skip(1))
            .filter(|folder| !folder.as_os_str().is_empty())
            .map(Path::to_owned)
            .collect();
        Self {
            walk: Some(Walk::start(root.clone(), favorites)),
            root,
            files: vec![],
            moves: vec![],
            plain: vec![],
            position: vec![],
            opened,
            signals: HashMap::new(),
            changed: vec![],
            earlier: vec![],
            cut: false,
            next: Instant::now(),
        }
    }

    pub fn complete(&self) -> bool {
        self.walk.is_none()
    }

    /// Whether the project has more files than these.
    pub fn cut(&self) -> bool {
        self.cut
    }

    /// Take in what has been found; whether there was anything.
    pub fn tick(&mut self) -> bool {
        let Some(walk) = &self.walk else {
            return false;
        };
        let finished = walk.finished();
        if !finished && Instant::now() < self.next {
            return false;
        }
        let found = walk.take();
        let news = !found.files.is_empty() || !found.moves.is_empty();
        if finished {
            self.cut = walk.cut();
            self.walk = None;
        }
        if news {
            let start = Instant::now();
            self.moves.extend(found.moves);
            self.add(found.files);
            self.next = Instant::now() + (start.elapsed() * 8).max(GATHER);
        } else if finished {
            self.weigh();
        }
        news || finished
    }

    /// Make the whole list on a thread of its own.
    pub fn whole(root: PathBuf, opened: HashMap<PathBuf, f64>) -> Making {
        let (sender, receiver) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let started = thread::Builder::new()
            .name("pica-listing".into())
            .spawn(move || {
                let mut listing = Self::start(root, opened);
                while let Some(walk) = &listing.walk
                    && !walk.wait(Duration::from_millis(100))
                {
                    if stopped.load(Ordering::Relaxed) {
                        return;
                    }
                }
                listing.tick();
                let _ = sender.send(listing);
            });
        Making {
            receiver: started.is_ok().then_some(receiver),
            stop,
        }
    }

    /// Wait up to `time` for all of it.
    pub fn wait(&mut self, time: Duration) -> bool {
        if let Some(walk) = &self.walk {
            walk.wait(time);
        }
        self.next = Instant::now();
        self.tick();
        self.complete()
    }

    fn add(&mut self, files: Vec<File>) {
        let old = self.files.len() as u32;
        self.files.extend(files);
        let files = &self.files;
        let order = |a: &u32, b: &u32| order::plain(&files[*a as usize], &files[*b as usize]);
        let mut new: Vec<u32> = (old..files.len() as u32).collect();
        sort(&mut new, &order);
        self.plain = merge(&self.plain, &new, &order);
        self.position = vec![0; self.files.len()];
        for (position, file) in self.plain.iter().enumerate() {
            self.position[*file as usize] = position as u32;
        }
        self.weigh();
    }

    /// The user has opened files since; these are the new weights.
    pub fn reopened(&mut self, opened: HashMap<PathBuf, f64>) {
        self.opened = opened;
        self.weigh();
    }

    fn weigh(&mut self) {
        let now = now();
        self.signals.clear();
        for (path, weight) in &self.opened {
            if let Some(file) = self.find(path) {
                self.signals.entry(file).or_default().opened = *weight;
            }
        }
        self.changed = changes::changed(&self.files, &self.moves, now);
        for file in &self.changed {
            let age = now - self.files[*file as usize].modified;
            self.signals.entry(*file).or_default().changed = Some(age);
        }
        self.earlier.clear();
        // Not while files still come in, or the list would not hold still.
        if self.complete() && self.files.len() <= BY_CHANGE {
            self.earlier = changes::changed_since(&self.files, &self.moves, now, 0);
            let written = |file: &u32| !rank::made_by_a_program(self.files[*file as usize].name());
            self.earlier.retain(written);
            // Those written together are in the plain order: which of them was
            // the last by a moment means nothing.
            let time = |file: u32| self.files[file as usize].modified;
            let together = |a: &u32, b: &u32| time(*a) - time(*b) <= changes::GAP;
            for run in self.earlier.chunk_by_mut(together) {
                run.sort_unstable_by_key(|file| self.position[*file as usize]);
            }
        }
    }

    /// The place of the file at `path` below the root.
    pub fn find(&self, path: &Path) -> Option<u32> {
        let wanted = File::new(path, 0);
        self.plain
            .binary_search_by(|file| order::plain(&self.files[*file as usize], &wanted))
            .ok()
            .map(|at| self.plain[at])
    }

    /// Whether somebody changed the file lately.
    pub fn changed(&self, file: u32) -> bool {
        self.signals
            .get(&file)
            .is_some_and(|signal| signal.changed.is_some())
    }

    /// Every file in the order its text is looked for: what stands out, and
    /// the rest by path, so that files side by side have their results so.
    pub fn order(&self) -> Vec<u32> {
        order::before_typing(&self.plain, &self.changed, &[], &self.signals, None)
    }

    /// Whether `other` holds the same files, none of them changed since.
    pub fn same_files(&self, other: &Self) -> bool {
        self.files.len() == other.files.len()
            && self.plain.iter().zip(&other.plain).all(|(a, b)| {
                let (a, b) = (&self.files[*a as usize], &other.files[*b as usize]);
                a.modified == b.modified && a.path == b.path
            })
    }

    /// What `query` finds, or everything when it is empty, best first.
    pub fn search(&self, query: &Query, current: Option<u32>) -> Vec<u32> {
        if query.is_empty() {
            let Self {
                plain,
                changed,
                earlier,
                signals,
                ..
            } = self;
            return order::before_typing(plain, changed, earlier, signals, current);
        }
        let signal = |file: u32| self.signals.get(&file).copied().unwrap_or_default();
        let mut found = rank::rank(&self.files, query, signal, &self.position);
        order::yield_first(&mut found, current);
        found
    }
}

/// Sort on a few threads: a hundred thousand paths take one a while.
fn sort(files: &mut Vec<u32>, order: &(impl Fn(&u32, &u32) -> Order + Sync)) {
    const SHARE: usize = 4_000;
    let threads = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    let share = files.len().div_ceil(threads).max(SHARE);
    thread::scope(|scope| {
        for part in files.chunks_mut(share) {
            if part.len() < SHARE {
                part.sort_unstable_by(order);
            } else {
                scope.spawn(move || part.sort_unstable_by(order));
            }
        }
    });
    let mut parts: Vec<Vec<u32>> = files.chunks(share).map(<[u32]>::to_vec).collect();
    while parts.len() > 1 {
        parts = parts
            .chunks(2)
            .map(|pair| merge(&pair[0], pair.get(1).map_or(&[], Vec::as_slice), order))
            .collect();
    }
    *files = parts.pop().unwrap_or_default();
}

fn merge(a: &[u32], b: &[u32], order: &impl Fn(&u32, &u32) -> Order) -> Vec<u32> {
    let mut merged = Vec::with_capacity(a.len() + b.len());
    let (mut a, mut b) = (a.iter().peekable(), b.iter().peekable());
    while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
        let first = if order(x, y).is_le() { &mut a } else { &mut b };
        merged.extend(first.next());
    }
    merged.extend(a.chain(b));
    merged
}
