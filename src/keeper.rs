//! Copies of unsaved text, kept beside the editor rather than in its way.
//!
//! Every use of the recovery folder can wait: for a busy disk, a full one, or
//! one across a network. The keeper has a thread for that, which works through
//! the editor's requests in order. The editor never waits for it while someone
//! is typing. On the way out it takes over whatever is left to do.
//!
//! Records are in place, and so outlive a crash, as soon as the thread gets to
//! them. The disk is asked to confirm them only now and then, by yet another
//! thread: that is for a power cut, and it can take seconds.
use crate::recovery::{Baseline, Candidate, Snapshot, Store};
use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

/// How long a record may wait before the disk is asked to confirm it. Most
/// edits are saved sooner than this and never cost the disk anything.
const CONFIRM_AFTER: Duration = Duration::from_secs(5);

/// An unsaved text on its way to the recovery folder.
pub struct Draft {
    pub snapshot: Snapshot,
    /// What its file held when the edits began, if it has a file: the bytes,
    /// or `None` where there was no file yet.
    pub disk: Option<Option<Arc<[u8]>>>,
}

impl Draft {
    fn finish(mut self) -> Snapshot {
        if let Some(disk) = self.disk {
            self.snapshot.baseline = Baseline::of(disk.as_deref());
        }
        self.snapshot
    }
}

/// Picks records by the path they were kept for; untitled text has none.
type Wanted = Box<dyn Fn(Option<&Path>) -> bool + Send>;

enum Job {
    Tidy(Sender<io::Result<bool>>),
    Find(Wanted, Sender<Vec<Candidate>>),
    Keep(u64, Draft),
    Adopt(u64, Draft, Candidate),
    Forget(u64),
    Discard(Candidate),
    Seen(Candidate),
    /// Everything untitled has been mentioned.
    Announced,
}

/// How a request went, where the editor has to know.
pub enum Outcome {
    Kept(u64),
    /// The tab's text is not kept. Ask again.
    NotKept(u64, io::Error),
    NotDiscarded(io::Error),
    /// The folder was cleared by someone else, and with it every copy.
    Lost,
}

/// The recovery folder. A session of our own in it exists only while there is
/// something to put there, so starting, reading and quitting leave it alone.
struct Shelf {
    root: PathBuf,
    store: Option<Store>,
    outcomes: Sender<Outcome>,
    /// The editor is leaving and has taken over.
    over: bool,
    /// The disk is being asked to confirm records.
    asking: bool,
}

impl Shelf {
    fn store(&mut self) -> io::Result<&mut Store> {
        if self.store.is_none() {
            self.store = Some(Store::open(&self.root)?);
        }
        Ok(self.store.as_mut().expect("just opened"))
    }

    fn tell(&self, outcome: Outcome) {
        let _ = self.outcomes.send(outcome);
    }

    fn run(&mut self, job: Job) {
        match job {
            Job::Tidy(reply) => {
                let _ = reply.send(self.tidy());
            }
            Job::Find(wanted, reply) => {
                // Without a place to look there is nothing to find.
                let _ = reply.send(self.find(wanted).unwrap_or_default());
            }
            Job::Keep(tab, draft) => {
                let snapshot = draft.finish();
                let kept = self.keep(tab, &snapshot);
                self.tell(match kept {
                    Ok(()) => Outcome::Kept(tab),
                    Err(error) => Outcome::NotKept(tab, error),
                });
            }
            Job::Adopt(tab, draft, kept) => {
                let snapshot = draft.finish();
                let adopted = self
                    .store()
                    .and_then(|store| store.adopt(tab, &snapshot, kept));
                self.tell(match adopted {
                    Ok(()) => Outcome::Kept(tab),
                    Err(error) => Outcome::NotKept(tab, error),
                });
            }
            Job::Forget(tab) => {
                if let Some(store) = &mut self.store
                    && let Err(error) = store.remove(tab)
                    && !store.is_lost()
                {
                    self.tell(Outcome::NotDiscarded(error));
                }
            }
            Job::Discard(kept) => {
                if let Err(error) = self.store().and_then(|store| store.discard(&kept)) {
                    self.tell(Outcome::NotDiscarded(error));
                }
            }
            Job::Seen(kept) => {
                let _ = self.store().and_then(|store| store.mark_seen(&kept));
            }
            Job::Announced => {
                if let Ok(found) = self.find(Box::new(|path| path.is_none()))
                    && let Some(store) = &self.store
                {
                    for kept in found {
                        let _ = store.mark_seen(&kept);
                    }
                }
            }
        }
    }

    fn tidy(&mut self) -> io::Result<bool> {
        if self.store.is_none() && !Store::has_sessions(&self.root)? {
            return Ok(false);
        }
        self.store()?.tidy()
    }

    fn find(&mut self, wanted: Wanted) -> io::Result<Vec<Candidate>> {
        if self.store.is_none() && !Store::has_sessions(&self.root)? {
            return Ok(vec![]);
        }
        Ok(self.store()?.find(wanted))
    }

    /// Put a record in place, in a new folder if the last one was cleared away.
    fn keep(&mut self, tab: u64, snapshot: &Snapshot) -> io::Result<()> {
        let store = self.store()?;
        let result = store.checkpoint(tab, snapshot);
        if result.is_ok() || !store.is_lost() {
            return result;
        }
        self.store = None;
        self.tell(Outcome::Lost);
        self.store()?.checkpoint(tab, snapshot)
    }

    /// Leave no folder behind while there is nothing in it.
    fn rest(&mut self) {
        if !self.asking
            && let Some(store) = &mut self.store
            && store.is_idle()
            && store.finish_clean().is_ok()
        {
            self.store = None;
        }
    }
}

#[derive(Default)]
struct Requests {
    jobs: VecDeque<Job>,
    /// When to ask the disk to confirm what is in place.
    confirm: Option<Instant>,
    over: bool,
}

struct Shared {
    requests: Mutex<Requests>,
    wake: Condvar,
    /// Whoever holds this may take from `requests`, and nobody waits for it
    /// while holding `requests`. So a job is never between the two when the
    /// editor takes over.
    shelf: Mutex<Shelf>,
}

/// A panic elsewhere is no reason to give up on the copies.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// The thread's whole life.
    fn work(self: &Arc<Self>) {
        while self.wait() {
            let mut shelf = lock(&self.shelf);
            if shelf.over {
                return;
            }
            let job = lock(&self.requests).jobs.pop_front();
            match job {
                Some(job) => self.carry_out(&mut shelf, job),
                None => self.ask(&mut shelf),
            }
        }
    }

    /// Wait for something to do; `false` once there is no more.
    fn wait(&self) -> bool {
        let mut requests = lock(&self.requests);
        loop {
            if requests.over {
                return false;
            }
            if !requests.jobs.is_empty() {
                return true;
            }
            let Some(at) = requests.confirm else {
                requests = self
                    .wake
                    .wait(requests)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                requests.confirm = None;
                return true;
            }
            requests = self
                .wake
                .wait_timeout(requests, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn carry_out(&self, shelf: &mut Shelf, job: Job) {
        // An old copy waits for the new one to be confirmed, so do not dawdle.
        let after = match &job {
            Job::Adopt(..) => Duration::ZERO,
            _ => CONFIRM_AFTER,
        };
        shelf.run(job);
        let mut requests = lock(&self.requests);
        if shelf.store.as_ref().is_some_and(Store::is_unconfirmed) {
            let at = Instant::now() + after;
            requests.confirm = Some(requests.confirm.map_or(at, |before| before.min(at)));
        }
        if requests.jobs.is_empty() {
            drop(requests);
            shelf.rest();
        }
    }

    /// Have the disk confirm what is in place, without holding anything up.
    fn ask(self: &Arc<Self>, shelf: &mut Shelf) {
        let Some(store) = shelf.store.as_mut().filter(|store| store.is_unconfirmed()) else {
            return;
        };
        let asked = if shelf.asking {
            None // Still at it from the last time.
        } else {
            store.unconfirmed().ok()
        };
        let Some(asked) = asked else {
            lock(&self.requests).confirm = Some(Instant::now() + CONFIRM_AFTER);
            return;
        };
        let shared = Arc::clone(self);
        // If this thread cannot start, nothing is confirmed until the end. The
        // records are in place all the same.
        shelf.asking = thread::Builder::new()
            .name("confirm".into())
            .spawn(move || {
                let taken = asked.wait().is_ok();
                let mut shelf = lock(&shared.shelf);
                if shelf.over {
                    return;
                }
                shelf.asking = false;
                let Some(store) = &mut shelf.store else {
                    return;
                };
                store.confirm(&asked, taken);
                if store.is_unconfirmed() {
                    let at = Instant::now() + CONFIRM_AFTER;
                    lock(&shared.requests).confirm.get_or_insert(at);
                    shared.wake.notify_one();
                }
                shelf.rest();
            })
            .is_ok();
    }
}

pub struct Keeper {
    shared: Arc<Shared>,
    outcomes: Receiver<Outcome>,
    /// Without a thread of its own, each request is seen to on the spot.
    alone: bool,
    ended: bool,
}

impl Keeper {
    /// Look after `root`, which need not exist. Unit tests, which look at the
    /// disk after every step, and a system without a thread to spare, get a
    /// keeper that does everything on the spot.
    pub fn new(root: PathBuf, threaded: bool) -> Self {
        let (sender, outcomes) = mpsc::channel();
        let shared = Arc::new(Shared {
            requests: Mutex::default(),
            wake: Condvar::new(),
            shelf: Mutex::new(Shelf {
                root,
                store: None,
                outcomes: sender,
                over: false,
                asking: false,
            }),
        });
        let worker = Arc::clone(&shared);
        let started = threaded
            && thread::Builder::new()
                .name("keeper".into())
                .spawn(move || worker.work())
                .is_ok();
        Self {
            shared,
            outcomes,
            alone: !started,
            ended: false,
        }
    }

    fn request(&self, job: Job) {
        if self.alone {
            let mut shelf = lock(&self.shared.shelf);
            shelf.run(job);
            if let Some(store) = &mut shelf.store {
                let _ = store.settle();
            }
            shelf.rest();
            return;
        }
        lock(&self.shared.requests).jobs.push_back(job);
        self.shared.wake.notify_one();
    }

    /// Clear out what has expired. The answer is whether there is untitled
    /// text from a crash that the user has not been told about.
    pub fn tidy(&self) -> Receiver<io::Result<bool>> {
        let (reply, answer) = mpsc::channel();
        self.request(Job::Tidy(reply));
        answer
    }

    /// Look for what earlier sessions kept, newest first.
    pub fn find(
        &self,
        wanted: impl Fn(Option<&Path>) -> bool + Send + 'static,
    ) -> Receiver<Vec<Candidate>> {
        let (reply, answer) = mpsc::channel();
        self.request(Job::Find(Box::new(wanted), reply));
        answer
    }

    /// Keep a copy of tab `tab` as it is now.
    pub fn keep(&self, tab: u64, draft: Draft) {
        self.request(Job::Keep(tab, draft));
    }

    /// Keep a copy of tab `tab`, which now holds the text of `kept`, in place
    /// of the old one.
    pub fn adopt(&self, tab: u64, draft: Draft, kept: Candidate) {
        self.request(Job::Adopt(tab, draft, kept));
    }

    /// Drop the copy of tab `tab`: saved, undone or discarded.
    pub fn forget(&self, tab: u64) {
        self.request(Job::Forget(tab));
    }

    /// Remove what the user chose not to keep.
    pub fn discard(&self, kept: Candidate) {
        self.request(Job::Discard(kept));
    }

    /// Do not bring `kept` up again. It stays where it is.
    pub fn seen(&self, kept: Candidate) {
        self.request(Job::Seen(kept));
    }

    /// The user has been told about the untitled text there is.
    pub fn announced(&self) {
        self.request(Job::Announced);
    }

    /// Whether it has yet to get to the last copies. More of them would only
    /// pile up on a disk that is slow as it is.
    pub fn is_behind(&self) -> bool {
        lock(&self.shared.requests)
            .jobs
            .iter()
            .any(|job| matches!(job, Job::Keep(..)))
    }

    pub fn outcomes(&self) -> impl Iterator<Item = Outcome> {
        self.outcomes.try_iter()
    }

    /// Take over from the thread: nothing it does after this counts. What is
    /// under way is waited for, but never the disk's word on it.
    fn take_over(&mut self) -> (MutexGuard<'_, Shelf>, VecDeque<Job>) {
        self.ended = true;
        lock(&self.shared.requests).over = true;
        self.shared.wake.notify_one();
        let mut shelf = lock(&self.shared.shelf);
        shelf.over = true;
        let jobs = std::mem::take(&mut lock(&self.shared.requests).jobs);
        (shelf, jobs)
    }

    /// The user quit, and every text was saved or discarded: leave nothing.
    pub fn quit(mut self) -> io::Result<()> {
        let (mut shelf, jobs) = self.take_over();
        for job in jobs {
            match job {
                Job::Adopt(_, _, kept) => shelf.run(Job::Discard(kept)),
                Job::Discard(_) | Job::Seen(_) | Job::Announced => shelf.run(job),
                Job::Tidy(_) | Job::Find(..) | Job::Keep(..) | Job::Forget(_) => {}
            }
        }
        match shelf.store.take() {
            Some(mut store) => store.finish_clean(),
            None => Ok(()),
        }
    }

    /// The window closed. `edits` are all that is to be kept, by tab, with
    /// what each is called.
    pub fn close(mut self, edits: Vec<(u64, String, Draft)>) -> io::Result<()> {
        let (mut shelf, jobs) = self.take_over();
        let wanted: Vec<u64> = edits.iter().map(|(tab, ..)| *tab).collect();
        for job in jobs {
            match job {
                Job::Adopt(tab, _, kept) if !wanted.contains(&tab) => {
                    shelf.run(Job::Discard(kept));
                }
                // Newer copies are on their way.
                Job::Tidy(_) | Job::Find(..) | Job::Keep(..) => {}
                job => shelf.run(job),
            }
        }
        // The terminal may end pica before a slow disk has answered, so every
        // copy goes into place before the disk is asked about any.
        let mut result = Ok(());
        for (tab, name, draft) in edits {
            if let Err(error) = shelf.keep(tab, &draft.finish()) {
                result = Err(io::Error::new(
                    error.kind(),
                    format!("the last edits to {name} were not kept: {error}"),
                ));
            }
        }
        let Some(mut store) = shelf.store.take() else {
            return result;
        };
        for tab in store.tabs() {
            if !wanted.contains(&tab)
                && let Err(error) = store.remove(tab)
            {
                result = Err(error);
            }
        }
        if store.tabs().is_empty() {
            store.finish_clean()?;
        } else {
            store.settle()?;
        }
        result
    }
}

impl Drop for Keeper {
    /// Neither quit nor closed, so something went wrong. What was asked for is
    /// still put in place, for the next session to find.
    fn drop(&mut self) {
        if !self.ended {
            let (mut shelf, jobs) = self.take_over();
            for job in jobs {
                if !matches!(job, Job::Tidy(_) | Job::Find(..)) {
                    shelf.run(job);
                }
            }
            // Lets go of the session's lock, whatever the thread still holds.
            shelf.store = None;
        }
    }
}

#[cfg(test)]
#[path = "keeper_tests.rs"]
mod tests;
