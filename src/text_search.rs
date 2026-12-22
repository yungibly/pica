//! Finds text in many files at once, on threads of its own.
//!
//! The view that owns a `TextSearch` gives it a `FileList`: the files to look
//! through, in the order their results should appear. The list may still be
//! growing while a search runs. Then
//!
//! - `start(query, &files)` begins a search and abandons the one before,
//! - `tick()` takes what was found since; `true` asks for a new frame. While
//!   `busy()` is true, tick every 10 to 20 ms,
//! - `results()` are files with their matching lines. During one search they
//!   only ever grow at the end, so a selection stays where it is,
//! - `stale()` tells that they still belong to the query before. They are kept
//!   for a moment so that typing does not make the list blink, but nothing
//!   should be opened from them,
//! - `stop()` ends the search and forgets the results.
//!
//! A query is literal and ignores case unless it has a capital (see
//! `needle`). Files pica could not open are passed over: binaries, other
//! encodings, very large files, and anything that is not an ordinary file.
//! A search ends early, with `Results::more` set, once it has more lines than
//! anyone would scroll through.
use crate::{
    needle::{Needle, lead_in},
    peek,
    projection::safe_text,
};
use std::{
    collections::BTreeMap,
    ops::Range,
    path::Path,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Matching lines kept in all, and from one file. Every match still counts.
const MAX_LINES: usize = 5_000;
const MAX_FILE_LINES: usize = 100;
/// The most text of one line that is kept before and after its first match.
const BEFORE: usize = 120;
const AFTER: usize = 360;
/// Files a thread takes at a time. The first batches are smaller, so that the
/// files listed first, which matter most, are soon done.
const BATCH: usize = 16;
const THREADS: usize = 4;
/// Threads there may be at once, with those of earlier searches that are still
/// inside a slow read. A search that finds no room waits for them to end.
const MAX_THREADS: usize = 16;
/// How long the results of the query before may stay on screen.
const HOLD: Duration = Duration::from_millis(150);
/// A search with nothing to show for this long says that it is still going.
const SLOW: Duration = Duration::from_millis(500);
/// How long results wait for those of a file listed before them.
const PATIENCE: Duration = Duration::from_secs(2);

/// Files to search, in the order their results appear. Clones share one list.
#[derive(Clone, Default)]
pub struct FileList(Arc<Listing>);

#[derive(Default)]
struct Listing {
    state: Mutex<Listed>,
    changed: Condvar,
}

#[derive(Default)]
struct Listed {
    files: Vec<Arc<Path>>,
    finished: bool,
}

impl FileList {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add files at the end. Each path must open as it is.
    pub fn extend(&self, files: impl IntoIterator<Item = Arc<Path>>) {
        let files: Vec<_> = files.into_iter().collect();
        self.state().files.extend(files);
        self.0.changed.notify_all();
    }

    /// No more files will come: a search can end once it has read them all.
    pub fn finish(&self) {
        self.state().finished = true;
        self.0.changed.notify_all();
    }

    fn state(&self) -> MutexGuard<'_, Listed> {
        locked(&self.0.state)
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
pub struct Results {
    pub files: Vec<FileHits>,
    /// Matches in all of `files`.
    pub matches: usize,
    /// The search ended early: there may be more than this.
    pub more: bool,
}

#[derive(Debug)]
pub struct FileHits {
    pub path: Arc<Path>,
    /// Every match in the file, including those on lines not kept.
    pub matches: usize,
    /// The first matching lines, top to bottom; never empty.
    pub lines: Vec<Hit>,
}

/// A line with at least one match.
#[derive(Debug, PartialEq, Eq)]
pub struct Hit {
    /// Counted from 1, as the editor numbers lines.
    pub line: usize,
    /// The line without its indentation, or the part of a long one around its
    /// first match. Safe to draw: control characters are visible symbols.
    pub snippet: String,
    /// Where the matches are in `snippet`; never empty.
    pub marks: Vec<Range<usize>>,
    /// Text before `snippet` on the same line was left out.
    pub cut: bool,
}

impl Hit {
    /// The snippet for a row of `width` cells, in pieces that are matches or
    /// are not. Its start gives way to "…" where the first match would
    /// otherwise not be seen.
    pub fn fitted(&self, width: usize) -> Vec<(String, bool)> {
        let mark = self.marks.first().cloned().unwrap_or(0..0);
        let (mut start, mut cut) = (0, self.cut);
        if self.snippet[..mark.end].width() + usize::from(cut) > width {
            let room = width.saturating_sub(self.snippet[mark.clone()].width() + 1);
            // What follows the match gets the rest of the row, if it needs it.
            let after = self.snippet[mark.end..].width();
            let room = room.saturating_sub(after).max(room.min(12));
            start = lead_in(&self.snippet[..mark.start], room, |text| text.width());
            cut |= start > 0;
        }
        let mut pieces: Vec<(String, bool)> = Vec::new();
        let mut left = width;
        if cut && left > 0 {
            pieces.push(("…".to_owned(), false));
            left -= 1;
        }
        for (at, grapheme) in self.snippet[start..].grapheme_indices(true) {
            let cells = grapheme.width();
            if cells > left {
                break;
            }
            left -= cells;
            let at = start + at;
            let next = self.marks.partition_point(|mark| mark.end <= at);
            let marked = self.marks.get(next).is_some_and(|mark| mark.start <= at);
            match pieces.last_mut() {
                Some((text, same)) if *same == marked => text.push_str(grapheme),
                _ => pieces.push((grapheme.to_owned(), marked)),
            }
        }
        pieces
    }
}

pub struct TextSearch {
    job: Option<Arc<Job>>,
    /// Threads `job` is still to get, and whether it has had any.
    owed: usize,
    begun: bool,
    results: Results,
    /// `results` belong to the search before.
    stale: bool,
    slow: bool,
    started: Instant,
    /// The batch whose results come next, and since when it is awaited.
    next: usize,
    awaited: Instant,
    /// Held by every running thread, to count them.
    threads: Arc<()>,
}

impl TextSearch {
    pub fn new() -> Self {
        Self {
            job: None,
            owed: 0,
            begun: false,
            results: Results::default(),
            stale: false,
            slow: false,
            started: Instant::now(),
            next: 0,
            awaited: Instant::now(),
            threads: Arc::new(()),
        }
    }

    pub fn start(&mut self, query: &str, files: &FileList) {
        self.abandon();
        let Some(needle) = Needle::new(query) else {
            return self.stop();
        };
        let job = Arc::new(Job {
            needle,
            files: files.clone(),
            stopped: AtomicBool::new(false),
            claimed: Mutex::new((0, 0)),
            lines: AtomicUsize::new(0),
            found: Mutex::new(Found::default()),
        });
        self.owed =
            thread::available_parallelism().map_or(THREADS, |cores| cores.get().min(THREADS));
        self.begun = false;
        self.employ(&job);
        self.job = Some(job);
        self.stale = !self.results.files.is_empty() || self.results.more;
        self.slow = false;
        self.started = Instant::now();
        self.next = 0;
        self.awaited = self.started;
    }

    /// Put the threads it is owed to work on `job`, as far as those of earlier
    /// searches leave room. The rest are tried for again at the next `tick`.
    fn employ(&mut self, job: &Arc<Job>) {
        let running = Arc::strong_count(&self.threads) - 1;
        for _ in 0..self.owed.min(MAX_THREADS.saturating_sub(running)) {
            locked(&job.found).running += 1;
            let worker = Worker {
                job: job.clone(),
                _counted: self.threads.clone(),
            };
            // A closure that never runs is dropped, and counted as ended.
            let started = thread::Builder::new()
                .name("text search".into())
                .spawn(move || worker.job.run())
                .is_ok();
            self.owed -= usize::from(started);
            if started && !self.begun {
                self.begun = true;
                self.awaited = Instant::now();
            }
        }
    }

    /// End the search and forget what it found.
    pub fn stop(&mut self) {
        self.abandon();
        self.results = Results::default();
        self.stale = false;
        self.slow = false;
    }

    /// Whether the search is still running.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn stale(&self) -> bool {
        self.stale
    }

    /// Whether the search has run for a while and found nothing yet.
    pub fn slow(&self) -> bool {
        self.slow
    }

    pub fn results(&self) -> &Results {
        &self.results
    }

    pub fn tick(&mut self) -> bool {
        let Some(job) = self.job.clone() else {
            return false;
        };
        let mut arrived = Vec::new();
        let mut found = locked(&job.found);
        // Before its first thread a search has not looked anywhere: that is
        // no end, however long it takes, and never "nothing found".
        let done = self.begun && found.running == 0;
        while let Some(batch) = found.batches.first_entry() {
            // Results wait for those listed before them, unless that file
            // sits on a disk that does not answer. Late ones go to the end.
            let overdue = self.awaited.elapsed() >= PATIENCE;
            if *batch.key() > self.next && !done && !overdue {
                break;
            }
            self.next = self.next.max(batch.key() + 1);
            self.awaited = Instant::now();
            arrived.append(&mut batch.remove());
        }
        let more = found.more;
        drop(found);
        let mut changed = !arrived.is_empty() || done;
        if self.stale && (changed || self.started.elapsed() >= HOLD) {
            self.results = Results::default();
            self.stale = false;
            changed = true;
        }
        self.results.matches += arrived.iter().map(|file| file.matches).sum::<usize>();
        self.results.files.append(&mut arrived);
        if done {
            self.results.more = more;
            self.job = None;
        } else if self.owed > 0 {
            self.employ(&job);
        }
        let slow = !done && self.results.files.is_empty() && self.started.elapsed() >= SLOW;
        changed |= slow != self.slow;
        self.slow = slow;
        changed
    }

    fn abandon(&mut self) {
        if let Some(job) = self.job.take() {
            job.stopped.store(true, Relaxed);
            // Taking the lock first means no thread is between looking at
            // `stopped` and going to sleep.
            drop(job.files.state());
            job.files.0.changed.notify_all();
        }
    }
}

impl Drop for TextSearch {
    fn drop(&mut self) {
        self.abandon();
    }
}

/// One search, shared by its threads.
struct Job {
    needle: Needle,
    files: FileList,
    stopped: AtomicBool,
    /// Batches and files handed out so far.
    claimed: Mutex<(usize, usize)>,
    /// Lines kept so far, by all threads.
    lines: AtomicUsize,
    found: Mutex<Found>,
}

#[derive(Default)]
struct Found {
    /// Results by batch number, until `tick` takes them.
    batches: BTreeMap<usize, Vec<FileHits>>,
    running: usize,
    more: bool,
}

/// A thread's share in a job, which counts as ended however it ends.
struct Worker {
    job: Arc<Job>,
    /// One of `TextSearch::threads`.
    _counted: Arc<()>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        locked(&self.job.found).running -= 1;
    }
}

impl Job {
    fn run(&self) {
        let mut bytes = Vec::new();
        while let Some((number, files)) = self.claim() {
            let hits: Vec<FileHits> = files
                .into_iter()
                .filter_map(|path| self.search(path, &mut bytes))
                .collect();
            if self.stopped.load(Relaxed) {
                return;
            }
            locked(&self.found).batches.insert(number, hits);
        }
    }

    /// The next files to read. Waits while the list is still growing.
    fn claim(&self) -> Option<(usize, Vec<Arc<Path>>)> {
        let mut claimed = locked(&self.claimed);
        let (batch, first) = *claimed;
        let mut listed = self.files.state();
        loop {
            if self.stopped.load(Relaxed) {
                return None;
            }
            let left = listed.files.get(first..).unwrap_or_default();
            if left.is_empty() && listed.finished {
                return None;
            }
            if self.lines.load(Relaxed) >= MAX_LINES {
                locked(&self.found).more = true;
                return None;
            }
            if !left.is_empty() {
                let files = left[..left.len().min(BATCH).min(batch + 1)].to_vec();
                *claimed = (batch + 1, first + files.len());
                return Some((batch, files));
            }
            let changed = self.files.0.changed.wait(listed);
            listed = changed.unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn search(&self, path: Arc<Path>, bytes: &mut Vec<u8>) -> Option<FileHits> {
        if self.stopped.load(Relaxed) {
            return None;
        }
        peek::read(&path, bytes).ok()?;
        // Most files end here, without a look at whether they are text.
        let first = self.needle.first_chance(bytes)?;
        if memchr::memchr(0, bytes).is_some() {
            return None;
        }
        let text = std::str::from_utf8(bytes).ok()?;
        let mut lines = Lines::new(text);
        let mut hits = Vec::new();
        // The line being collected: its number, its start, and its matches.
        let mut open: Option<(usize, usize, Vec<Range<usize>>)> = None;
        let mut matches = 0;
        for found in self.needle.matches(text, first) {
            matches += 1;
            if matches % 4096 == 0 && self.stopped.load(Relaxed) {
                return None;
            }
            if hits.len() == MAX_FILE_LINES {
                continue;
            }
            let (line, start) = lines.at(found.start);
            match &mut open {
                Some((same, _, marks)) if *same == line => {
                    if found.end <= marks[0].start + AFTER {
                        marks.push(found);
                    }
                }
                _ => {
                    let done = open.replace((line, start, vec![found]));
                    hits.extend(done.map(|(line, start, marks)| hit(text, line, start, &marks)));
                }
            }
        }
        if hits.len() < MAX_FILE_LINES {
            hits.extend(open.map(|(line, start, marks)| hit(text, line, start, &marks)));
        }
        if hits.is_empty() {
            return None;
        }
        self.lines.fetch_add(hits.len(), Relaxed);
        Some(FileHits {
            path,
            matches,
            lines: hits,
        })
    }
}

/// Counts lines on the way through a text, as the editor numbers them.
struct Lines<'a> {
    text: &'a str,
    /// Files without a carriage return, nearly all, are counted faster.
    returns: bool,
    seen: usize,
    line: usize,
    start: usize,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            returns: memchr::memchr(b'\r', text.as_bytes()).is_some(),
            seen: 0,
            line: 1,
            start: if text.starts_with('\u{feff}') { 3 } else { 0 },
        }
    }

    /// The number and the start of the line at `offset`. Offsets only grow.
    fn at(&mut self, offset: usize) -> (usize, usize) {
        let all = self.text.as_bytes();
        let passed = &all[self.seen..offset];
        if self.returns {
            for at in memchr::memchr2_iter(b'\n', b'\r', passed) {
                let at = self.seen + at;
                if all[at] == b'\n' || all.get(at + 1) != Some(&b'\n') {
                    self.line += 1;
                    self.start = at + 1;
                }
            }
        } else if let Some(last) = memchr::memrchr(b'\n', passed) {
            self.line += memchr::memchr_iter(b'\n', passed).count();
            self.start = self.seen + last + 1;
        }
        self.seen = offset;
        (self.line, self.start)
    }
}

/// The part of the line beginning at `start` that is worth showing.
fn hit(text: &str, line: usize, start: usize, marks: &[Range<usize>]) -> Hit {
    // Only a byte order mark comes before the first line, and a query copied
    // along with one matches from there.
    let first = marks[0].start.max(start);
    // Not into the match itself, for a query that begins with spaces.
    let indent = |text: &str| text.len() - text.trim_start().len();
    let mut from = first.saturating_sub(BEFORE).max(start);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let cut = !text[start..from].trim_start().is_empty();
    from += indent(&text[from..first]);
    let mut end = text
        .len()
        .min(marks[marks.len() - 1].end.max(first + AFTER));
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let ending = text[first..end].find(['\n', '\r']);
    let end = ending.map_or(end, |at| first + at);
    let mut snippet = String::with_capacity(end - from);
    let mut add = |range: Range<usize>| {
        let before = snippet.len();
        if range.start < range.end {
            snippet.push_str(&safe_text(&text[range].replace('\t', " ")));
        }
        before..snippet.len()
    };
    let mut kept = Vec::with_capacity(marks.len());
    let mut at = from;
    for mark in marks {
        let begin = mark.start.clamp(from, end);
        add(at..begin);
        // A match that runs over the line's end is marked as far as it goes.
        kept.push(add(begin..mark.end.min(end)));
        at = mark.end;
    }
    add(at..end);
    let length = snippet.trim_end().len().max(kept[kept.len() - 1].end);
    snippet.truncate(length);
    Hit {
        line,
        snippet,
        marks: kept,
        cut,
    }
}

#[cfg(test)]
#[path = "text_search_tests.rs"]
mod tests;
