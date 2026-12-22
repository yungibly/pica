//! The files of one project, as far as they have been found, and what is known
//! of them.
use super::{
    changes::{self, Moves},
    index::{File, Walk},
    order,
    rank::{self, Query, Signal},
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// How long files may gather before the list takes them in, at least. A large
/// list takes longer, so that sorting it never crowds out the keys.
const GATHER: Duration = Duration::from_millis(30);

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
    changed: Vec<u32>,
    /// `None` once every file is here.
    walk: Option<Walk>,
    cut: bool,
    next: Instant,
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
        }
        news || finished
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
        new.sort_unstable_by(order);
        if self.plain.is_empty() {
            self.plain = new;
        } else if !new.is_empty() {
            let mut merged = Vec::with_capacity(files.len());
            let (mut old, mut new) = (self.plain.iter().peekable(), new.iter().peekable());
            while let (Some(a), Some(b)) = (old.peek(), new.peek()) {
                let first = if order(a, b).is_le() {
                    &mut old
                } else {
                    &mut new
                };
                merged.extend(first.next());
            }
            merged.extend(old.chain(new));
            self.plain = merged;
        }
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

    /// Every file, what matters most first.
    pub fn order(&self) -> Vec<u32> {
        order::before_typing(&self.plain, &self.changed, &self.signals, None)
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
            return order::before_typing(&self.plain, &self.changed, &self.signals, current);
        }
        let signal = |file: u32| self.signals.get(&file).copied().unwrap_or_default();
        let mut found = rank::rank(&self.files, query, signal, &self.position);
        order::yield_first(&mut found, current);
        found
    }
}
