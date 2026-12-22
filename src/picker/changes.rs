//! Which files somebody just changed.
//!
//! A file's modification time alone cannot tell. Cloning a repository or
//! switching its branch writes files too, and gives each a time of now. Two
//! things give that away:
//!
//! - Git keeps a log of where `HEAD` has been, with the second of each move.
//!   Files written in one unbroken run up to such a move were written by it,
//!   as far as they came at a program's pace.
//! - Many files written within seconds, whatever did it, are not somebody at
//!   work: an unpacked archive, a copied folder, a formatter.
//!
//! A pull, a merge or a rebase brings in changes somebody made, so the files
//! it writes count, unless there are many.
use super::index::File;
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
};

/// How long ago a change may be and still be news.
const RECENT: i64 = 24 * 60 * 60 * 1000;
/// Files written closer together than this belong to one run, in
/// milliseconds. Some file systems keep whole seconds.
pub const GAP: i64 = 1000;
/// More files than this in one run within `BURST` are a program's doing.
const MANY: usize = 12;
/// In milliseconds. Several agents at work write a few files a second at most,
/// and may go on for hours. What unpacks, copies or formats is much faster.
const BURST: i64 = 3000;
/// The end of Git's log that is read.
const LOG_BYTES: u64 = 32 * 1024;

/// When Git last rewrote the files of one repository.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Moves(Vec<Move>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Move {
    /// In seconds since 1970.
    at: i64,
    /// A clone, or a new worktree, records itself and then writes the
    /// files. Everything else writes the files first.
    files_follow: bool,
}

/// The folder Git keeps for the checkout in `folder`: `.git`, or what the
/// `.git` file of a worktree or submodule names.
fn git_directory(folder: &Path) -> Option<PathBuf> {
    let path = folder.join(".git");
    let metadata = fs::metadata(&path).ok()?;
    if metadata.is_dir() {
        return Some(path);
    }
    if !metadata.is_file() || metadata.len() > 4096 {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    let named = text.strip_prefix("gitdir:")?.trim();
    Some(folder.join(named))
}

/// Where a repository's worktrees keep what they share.
pub fn common_directory(folder: &Path) -> Option<PathBuf> {
    let own = git_directory(folder)?;
    let shared = own.join("commondir");
    if fs::metadata(&shared).is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 4096)
        && let Ok(text) = fs::read_to_string(&shared)
    {
        return Some(own.join(text.trim()));
    }
    Some(own)
}

/// What Git's own log says of the checkout in `folder`, if it keeps one.
pub fn read_moves(folder: &Path) -> Option<Moves> {
    let path = git_directory(folder)?.join("logs/HEAD");
    if !fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(LOG_BYTES)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(LOG_BYTES).read_to_end(&mut bytes).ok()?;
    Some(parse(&String::from_utf8_lossy(&bytes)))
}

/// Each line is `<old> <new> <name> <email> <seconds> <zone>\t<what>`. A line
/// cut off at the start of what was read does not parse, and is skipped.
fn parse(log: &str) -> Moves {
    let parse_line = |line: &str| {
        let (who, what) = line.split_once('\t').unwrap_or((line, ""));
        let mut ids = who.split(' ');
        let (old, new) = (ids.next()?, ids.next()?);
        if old.len() < 40 || new.len() < 40 {
            return None;
        }
        let at = who.rsplit(' ').nth(1)?.parse().ok()?;
        let born = old.bytes().all(|byte| byte == b'0');
        if what.starts_with("clone") || born && what.is_empty() {
            return Some(Move {
                at,
                files_follow: true,
            });
        }
        // `checkout -b` moves HEAD to another name for the same commit, and
        // a reset to the same commit may only touch the index.
        let rewrites = what.starts_with("checkout:") || what.starts_with("reset:");
        (rewrites && old != new).then_some(Move {
            at,
            files_follow: false,
        })
    };
    Moves(log.lines().filter_map(parse_line).collect())
}

/// The files somebody changed lately, newest first, as places in `files`.
/// `moves` pairs each repository's folder, ending in a slash or empty, with
/// what Git did there.
pub fn changed(files: &[File], moves: &[(String, Moves)], now: i64) -> Vec<u32> {
    changed_since(files, moves, now, now - RECENT)
}

/// The same for changes after `since`. Further back it is a good guess, as
/// Git's log is only read so far.
pub fn changed_since(files: &[File], moves: &[(String, Moves)], now: i64, since: i64) -> Vec<u32> {
    // A file from the future, past what clocks disagree by, says nothing, and
    // neither does one without a time.
    let window = since.max(1)..now + 60_000;
    let mut recent: Vec<u32> = files
        .iter()
        .enumerate()
        .filter(|(_, file)| window.contains(&file.modified))
        // Programs keep writing the dot files of a home folder. In a
        // repository they are somebody's work like the rest.
        .filter(|(_, file)| {
            let within = |(prefix, _): &(String, Moves)| file.path.starts_with(prefix.as_str());
            !file.hidden || moves.iter().any(within)
        })
        .map(|(index, _)| index as u32)
        .collect();
    let time = |index: u32| files[index as usize].modified;
    recent.sort_unstable_by_key(|index| (time(*index), *index));
    let mut ours = vec![true; recent.len()];
    for (prefix, moves) in moves {
        let within: Vec<usize> = (0..recent.len())
            .filter(|place| {
                files[recent[*place] as usize]
                    .path
                    .starts_with(prefix.as_str())
            })
            .collect();
        let times: Vec<i64> = within.iter().map(|place| time(recent[*place])).collect();
        for step in moves
            .0
            .iter()
            .filter(|step| step.at * 1000 > window.start - GAP)
        {
            for place in written_by(*step, &times) {
                ours[within[place]] = false;
            }
        }
    }
    let (mut end, mut filled) = (0, 0);
    for start in 0..recent.len() {
        end = end.max(start + 1);
        while end < recent.len()
            && time(recent[end]) - time(recent[end - 1]) <= GAP
            && time(recent[end]) - time(recent[start]) <= BURST
        {
            end += 1;
        }
        let run = end - start;
        // All of a small project at once is a copy of it, too.
        if run > MANY || run >= 4 && run * 2 > files.len() {
            ours[filled.max(start)..end].fill(false);
            filled = end;
        }
    }
    recent
        .into_iter()
        .zip(ours)
        .filter_map(|(index, ours)| ours.then_some(index))
        .rev()
        .collect()
}

/// The run of `times`, which are sorted, that `step` accounts for. Others may
/// be writing as it begins or ends, so away from its second it goes on only
/// while there are many files at once.
fn written_by(step: Move, times: &[i64]) -> Range<usize> {
    // Git notes the second and drops the rest of it.
    let second = step.at * 1000..step.at * 1000 + 1000;
    if step.files_follow {
        let start = times.partition_point(|time| *time < second.start);
        let mut end = start;
        let mut last = second.end;
        while end < times.len()
            && times[end] - last <= GAP
            && (times[end] - second.end <= GAP
                || end - start >= MANY && times[end] - times[end - MANY] <= BURST)
        {
            last = last.max(times[end]);
            end += 1;
        }
        start..end
    } else {
        let end = times.partition_point(|time| *time < second.end);
        let mut start = end;
        let mut last = second.start;
        while start > 0
            && last - times[start - 1] <= GAP
            && (second.start - times[start - 1] <= GAP
                || end - start >= MANY && times[start - 1 + MANY] - times[start - 1] <= BURST)
        {
            last = last.min(times[start - 1]);
            start -= 1;
        }
        start..end
    }
}

/// How long ago, in as few letters as say it.
pub fn ago(milliseconds: i64) -> String {
    let minutes = milliseconds.max(0) / 60_000;
    match minutes {
        0 => "now".into(),
        1..60 => format!("{minutes}m"),
        _ => format!("{}h", minutes / 60),
    }
}

#[cfg(test)]
#[path = "changes_tests.rs"]
mod tests;
