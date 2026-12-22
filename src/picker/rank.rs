//! Which files a few sloppy letters mean, best first.
//!
//! Each word of the query has to match, letters in order, with any others
//! between them. A match is worth more where its letters begin words of the
//! path or run on from each other, and more in a file's own name than in the
//! folders it is in. When nothing matches well, one slip in each word is
//! forgiven: a letter too many, a wrong one, or two that changed places.
use super::index::File;
use std::{ops::Range, thread};

/// Longer words are cut: a pasted path is as long as they get.
const MAX_WORD: usize = 256;
/// Files one thread ranks before another is worth starting.
const SHARE: usize = 8_000;

const LETTER: i32 = 16;
/// The first letter of the name, or of a folder.
const PART: i32 = 10;
/// The first letter after `_`, `-`, `.`, a space and the like, and any of
/// those themselves.
const WORD: i32 = 8;
/// A capital after a small letter, or a digit after a letter.
const HUMP: i32 = 7;
/// Any letter right after another that matched.
const RUN: i32 = 4;
/// Letters skipped cost this much each, and nothing after the last: where
/// the next word begins matters, not how long this one is.
const GAP: [i32; 4] = [-3, -1, -1, -1];

/// A word matched perfectly in the name.
const FULL: i32 = 1000;
/// The same in the folders.
const FOLDER: i32 = 800;
/// What a name taken from the folder is worth less than one of its own.
const NAMED_AFTER: i32 = 30;
/// How long the usual ending of a name is.
const ENDING: usize = 3;
/// What it costs that two letters changed places.
const SWAPPED: i32 = 120;
/// The same for a letter that should not be there, by how much of the word
/// it was.
fn extra_letter(word: usize) -> i32 {
    150 + 1000 / word as i32
}
/// Slips are looked for when nothing matches better than this.
const GOOD: i32 = 850;
/// A slip that leads to a match worse than this was no slip.
const DOUBTFUL: i32 = 400;
/// Next to a match worth ten, one worth less than this is noise.
const NOISE: i32 = 6;

/// What a file no person writes gives up.
const MADE: i32 = 40;

/// How much a change a minute old, and a file opened daily, add: enough to
/// settle near ties, not to beat a better match.
const CHANGED: f64 = 50.0;
const OPENED: f64 = 50.0;

/// Which letters, digits and marks `text` has, one bit each.
pub fn letters(text: &str) -> u64 {
    if text.is_ascii() {
        return text.bytes().fold(0, |bits, byte| {
            bits | bit(byte.to_ascii_lowercase() as char)
        });
    }
    text.chars()
        .filter_map(fold)
        .fold(0, |bits, c| bits | bit(c))
}

fn bits(letters: &[char]) -> u64 {
    letters.iter().fold(0, |bits, c| bits | bit(*c))
}

fn bit(c: char) -> u64 {
    1 << match c {
        'a'..='z' => c as u32 - 'a' as u32,
        '0'..='9' => 26 + (c as u32 - '0' as u32),
        '/' => 36,
        '.' => 37,
        '_' => 38,
        '-' => 39,
        ' ' => 40,
        _ if c.is_ascii() => 41,
        // Spread the rest a little.
        _ => 42 + (c as u32 % 22),
    }
}

/// A letter without its case or its accent, so `resume` finds `Résumé`
/// however the disk spells it. `None` for an accent on its own.
fn fold(c: char) -> Option<char> {
    if c.is_ascii() {
        return Some(c.to_ascii_lowercase());
    }
    let c = c.to_lowercase().next().unwrap_or(c);
    Some(match c {
        '\u{300}'..='\u{36f}' => return None,
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ę' | 'ě' => 'e',
        'ì'..='ï' | 'ī' | 'ı' => 'i',
        'ł' => 'l',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ř' => 'r',
        'ś' | 'š' | 'ş' | 'ș' => 's',
        'ť' | 'ţ' | 'ț' => 't',
        'ù'..='ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        c => c,
    })
}

struct Word {
    letters: Vec<char>,
    bits: u64,
    /// With a slash in it, a word is about the path, never the name alone.
    slash: bool,
    /// The word with one slip undone, and what the slip costs.
    slips: Vec<Slip>,
}

struct Slip {
    letters: Vec<char>,
    bits: u64,
    cost: i32,
}

/// What was typed, ready to be matched against many files.
pub struct Query {
    words: Vec<Word>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let words = text
            .split_whitespace()
            .filter_map(|word| {
                let letters: Vec<char> = word.chars().filter_map(fold).take(MAX_WORD).collect();
                (!letters.is_empty()).then(|| Word {
                    bits: bits(&letters),
                    slash: letters.contains(&'/'),
                    slips: slips(&letters),
                    letters,
                })
            })
            .collect();
        Self { words }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}

/// Every way to undo one slip. Short words are taken as typed: with three
/// letters, dropping one matches nearly anything.
fn slips(word: &[char]) -> Vec<Slip> {
    if !(4..=32).contains(&word.len()) {
        return vec![];
    }
    let mut found = Vec::with_capacity(word.len() * 2);
    let mut add = |letters: Vec<char>, cost| {
        let bits = bits(&letters);
        found.push(Slip {
            letters,
            bits,
            cost,
        });
    };
    for at in 1..word.len() {
        if word[at] != word[at - 1] {
            let mut swapped = word.to_vec();
            swapped.swap(at - 1, at);
            add(swapped, SWAPPED);
        }
    }
    for at in 0..word.len() {
        // Dropping either of two equal letters is one slip, not two.
        if at == 0 || word[at] != word[at - 1] {
            let mut shorter = word.to_vec();
            shorter.remove(at);
            add(shorter, extra_letter(word.len()));
        }
    }
    found
}

/// What a letter is to its neighbors.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Slash,
    Mark,
    Small,
    Capital,
    Digit,
}

const KINDS: [Kind; 128] = {
    let mut kinds = [Kind::Mark; 128];
    let mut at = 0;
    while at < 128 {
        kinds[at] = match at as u8 {
            b'/' => Kind::Slash,
            b'a'..=b'z' => Kind::Small,
            b'A'..=b'Z' => Kind::Capital,
            b'0'..=b'9' => Kind::Digit,
            _ => Kind::Mark,
        };
        at += 1;
    }
    kinds
};

impl Kind {
    fn of(c: char) -> Self {
        match KINDS.get(c as usize) {
            Some(kind) => *kind,
            None if c.is_uppercase() => Self::Capital,
            None if c.is_alphanumeric() => Self::Small,
            None => Self::Mark,
        }
    }

    /// What matching a letter of this kind adds after one of the kind
    /// `before`.
    fn bonus(self, before: Self) -> i32 {
        match (before, self) {
            (_, Self::Slash | Self::Mark) => WORD,
            (Self::Slash, _) => PART,
            (Self::Mark, _) => WORD,
            (Self::Small | Self::Digit, Self::Capital) => HUMP,
            (Self::Small | Self::Capital, Self::Digit) => HUMP,
            _ => 0,
        }
    }
}

/// A path spelled out for matching. Reused from one file to the next.
#[derive(Default)]
struct Text {
    letters: Vec<char>,
    /// What matching each letter adds, by where it stands.
    bonus: Vec<i32>,
    /// Where each letter starts in the path, unless each is one byte.
    offsets: Vec<u32>,
    /// Where the name starts in `letters`.
    name: usize,
    /// How long the name is without its last ending.
    stem: usize,
    /// Where the folder starts that gives the file its name, when its own
    /// says nothing.
    folder: Option<usize>,
}

/// Names a file has for its place, not for what is in it. People ask for
/// `logging/__init__.py` as `logging`, and for `button/index.ts` as `button`.
const NAMELESS: [&str; 11] = [
    "__init__", "__main__", "default", "index", "init", "layout", "lib", "main", "mod", "page",
    "readme",
];

impl Text {
    fn offset(&self, place: usize) -> usize {
        self.offsets.get(place).map_or(place, |at| *at as usize)
    }

    fn read(&mut self, file: &File) {
        self.offsets.clear();
        if file.path.is_ascii() {
            // Nearly every path, and there may be a hundred thousand.
            let bytes = file.path.as_bytes();
            self.letters.clear();
            let small = bytes.iter().map(|byte| byte.to_ascii_lowercase() as char);
            self.letters.extend(small);
            self.bonus.clear();
            let mut before = Kind::Slash;
            self.bonus.extend(bytes.iter().map(|byte| {
                let kind = KINDS[usize::from(*byte)];
                kind.bonus(std::mem::replace(&mut before, kind))
            }));
            self.name = file.name as usize;
            let name = &bytes[self.name..];
            let dot = name.iter().rposition(|byte| *byte == b'.');
            self.stem = dot.filter(|at| *at > 0).unwrap_or(name.len());
            self.find_folder();
            return;
        }
        self.letters.clear();
        self.bonus.clear();
        self.name = 0;
        let mut dot = None;
        let mut before = Kind::Slash;
        for (offset, c) in file.path.char_indices() {
            let Some(letter) = fold(c) else { continue };
            if offset == file.name as usize {
                self.name = self.letters.len();
            }
            if c == '.' && offset > file.name as usize {
                dot = Some(self.letters.len());
            }
            let kind = Kind::of(c);
            self.bonus.push(kind.bonus(before));
            self.letters.push(letter);
            self.offsets.push(offset as u32);
            before = kind;
        }
        self.stem = dot.unwrap_or(self.letters.len()) - self.name;
        self.find_folder();
    }

    fn find_folder(&mut self) {
        let stem = &self.letters[self.name..self.name + self.stem];
        let same = |name: &&str| name.len() == stem.len() && name.chars().eq(stem.iter().copied());
        self.folder = (self.name > 1 && NAMELESS.iter().any(same)).then(|| {
            let above = &self.letters[..self.name - 1];
            above.iter().rposition(|c| *c == '/').map_or(0, |at| at + 1)
        });
    }
}

/// The best way to end a match of some letters of a word at one place.
#[derive(Clone, Copy)]
struct Cell {
    /// Matching this letter here.
    here: i32,
    /// What the run this letter belongs to gives each letter.
    run: i32,
    /// The best of `here` and of matching it earlier, less the gap since.
    best: i32,
    /// Letters skipped since the match `best` counts.
    skipped: u32,
    /// Whether `here` runs on from the letter before.
    joined: bool,
}

impl Cell {
    /// `best`, had one more letter been skipped.
    fn waited(self) -> i32 {
        self.best + GAP.get(self.skipped as usize).copied().unwrap_or(0)
    }
}

const NEVER: i32 = i32::MIN / 2;

/// The best alignment of `word` in `range` of `text`, from 0 to 1000, and the
/// places of its letters when `places` is given.
fn align(
    word: &[char],
    text: &Text,
    range: Range<usize>,
    cells: &mut Vec<Cell>,
    places: Option<&mut Vec<usize>>,
) -> Option<i32> {
    let letters = &text.letters[range.clone()];
    let bonus = &text.bonus[range.clone()];
    // Most files fail here. The rest need only the stretch between the first
    // place the first letter can be and the last place the last one can.
    let first = letters.iter().position(|c| *c == word[0])?;
    let mut needed = word.iter();
    let mut next = needed.next();
    for c in &letters[first..] {
        if next == Some(c) {
            next = needed.next();
            if next.is_none() {
                break;
            }
        }
    }
    if next.is_some() {
        return None;
    }
    let last = letters.iter().rposition(|c| Some(c) == word.last())?;
    let width = last - first + 1;
    let empty = Cell {
        here: NEVER,
        run: 0,
        best: NEVER,
        skipped: 0,
        joined: false,
    };
    // Going back over the places needs every row, a score only the last one.
    let rows = if places.is_some() { word.len() } else { 2 };
    let line = |row: usize| (row % rows) * width;
    if cells.len() < rows * width {
        cells.resize(rows * width, empty);
    }
    for (row, wanted) in word.iter().enumerate() {
        let (this, above) = (line(row), line(row + rows - 1));
        for column in row..width {
            let at = first + column;
            let mut cell = empty;
            if letters[at] == *wanted && row == 0 {
                // Where a match begins says the most about it.
                cell.here = LETTER + 2 * bonus[at];
                cell.run = bonus[at].max(RUN);
            } else if letters[at] == *wanted {
                let before = cells[above + column - 1];
                let run = before.run.max(bonus[at]);
                let joined = before.here + LETTER + run;
                let mut parted = NEVER;
                if column > row {
                    let earlier = cells[above + column - 2];
                    parted = earlier.waited() + LETTER + bonus[at];
                }
                cell.joined = joined >= parted;
                (cell.here, cell.run) = if cell.joined {
                    (joined, run)
                } else {
                    (parted, bonus[at].max(RUN))
                };
            }
            if column > row {
                let left = cells[this + column - 1];
                cell.best = left.waited();
                cell.skipped = left.skipped + 1;
            }
            if cell.here >= cell.best {
                cell.best = cell.here;
                cell.skipped = 0;
            }
            cells[this + column] = cell;
        }
    }
    let bottom = line(word.len() - 1);
    let (mut column, score) = (word.len() - 1..width)
        .map(|column| (column, cells[bottom + column].here))
        .max_by_key(|(column, score)| (*score, std::cmp::Reverse(*column)))?;
    if score < NEVER / 2 {
        return None;
    }
    if let Some(places) = places {
        // Back from the best end, a letter at a time.
        let mut joined = true;
        for row in (0..word.len()).rev() {
            while !joined && cells[row * width + column].here < cells[row * width + column].best {
                column -= 1;
            }
            places.push(range.start + first + column);
            joined = cells[row * width + column].joined;
            if row > 0 {
                column -= if joined { 1 } else { 2 };
            }
        }
    }
    let most = LETTER + 2 * PART + (word.len() as i32 - 1) * (LETTER + PART);
    Some((1000 * score / most).clamp(0, 1000))
}

/// Room to work in, kept from one file to the next.
#[derive(Default)]
struct Desk {
    text: Text,
    cells: Vec<Cell>,
}

impl Desk {
    /// How well `letters` match the path on the desk, and where if asked.
    fn score(
        &mut self,
        letters: &[char],
        slash: bool,
        mut places: Option<&mut Vec<usize>>,
    ) -> Option<i32> {
        let Self { text, cells } = self;
        let (name, end) = (text.name, text.letters.len());
        let mut best = None;
        if !slash {
            let spelled = &text.letters[name..];
            // A name without an ending is no better than the same with one, or
            // a `README` deep in the project would come before the `README.md`
            // that tells of it.
            let bare = text.stem == spelled.len() && spelled.first() != Some(&'.');
            let length = spelled.len() + if bare { ENDING } else { 0 };
            best = align(letters, text, name..end, cells, places.as_deref_mut()).map(|quality| {
                let mut score = FULL * quality / 1000 + 60 * letters.len() as i32 / length as i32;
                if letters == spelled && !bare {
                    score += 200;
                } else if letters == &spelled[..text.stem] {
                    score += 150;
                }
                score
            });
            if name == 0 || best.is_some_and(|score| score >= FOLDER) {
                return best;
            }
            if let Some(folder) = text.folder {
                let mut other = Vec::new();
                let spelled = &text.letters[folder..name - 1];
                let wanted = places.is_some().then_some(&mut other);
                let found = align(letters, text, folder..name - 1, cells, wanted).map(|quality| {
                    let covered = 60 * letters.len() as i32 / spelled.len() as i32;
                    let whole = if letters == spelled { 130 } else { 0 };
                    FULL * quality / 1000 + covered + whole - NAMED_AFTER
                });
                if found > best {
                    best = found;
                    if let Some(places) = places.as_deref_mut() {
                        *places = other;
                    }
                }
                if best.is_some_and(|score| score >= FOLDER) {
                    return best;
                }
            }
        }
        let mut other = Vec::new();
        let found = align(
            letters,
            text,
            0..end,
            cells,
            places.is_some().then_some(&mut other),
        );
        let path = found.map(|quality| {
            let mut score = if slash { FULL } else { FOLDER } * quality / 1000;
            if slash && text.letters.ends_with(letters) {
                let start = end - letters.len();
                if start == 0 {
                    score += 200;
                } else if text.bonus[start] >= PART || text.letters[start] == '/' {
                    score += 150;
                }
            }
            score
        });
        if path > best {
            if let Some(places) = places {
                *places = other;
            }
            return path;
        }
        best
    }
}

/// How well `file` matches, with slips forgiven or not.
fn score(file: &File, query: &Query, forgiving: bool, desk: &mut Desk) -> Option<i32> {
    let has = |bits: u64| bits & !file.letters == 0;
    let possible =
        |word: &Word| has(word.bits) || forgiving && word.slips.iter().any(|slip| has(slip.bits));
    if !query.words.iter().all(possible) {
        return None;
    }
    desk.text.read(file);
    let mut total = 0;
    for word in &query.words {
        let mut best = None;
        if has(word.bits) {
            best = desk.score(&word.letters, word.slash, None);
        }
        if forgiving {
            for slip in word.slips.iter().filter(|slip| has(slip.bits)) {
                let slipped = desk
                    .score(&slip.letters, word.slash, None)
                    .map(|score| score - slip.cost);
                best = best.max(slipped.filter(|score| *score >= DOUBTFUL));
            }
        }
        total += best?;
    }
    let made = if made_by_a_program(file.name()) {
        MADE
    } else {
        0
    };
    Some(total / query.words.len() as i32 - made)
}

/// Lock files and the like are rarely what someone means to read when a
/// file beside them is called the same.
pub fn made_by_a_program(name: &str) -> bool {
    [
        ".lock",
        "-lock.json",
        "-lock.yaml",
        ".min.js",
        ".min.css",
        ".map",
        ".snap",
    ]
    .iter()
    .any(|ending| name.ends_with(ending))
}

/// What else speaks for a file, for near ties.
#[derive(Clone, Copy, Debug, Default)]
pub struct Signal {
    /// How long ago somebody changed it, in milliseconds, if lately.
    pub changed: Option<i64>,
    /// How much it is opened; see `History::below`.
    pub opened: f64,
}

impl Signal {
    fn worth(self) -> i32 {
        // Half after an hour, a quarter after three.
        let changed = self
            .changed
            .map_or(0.0, |age| CHANGED / (1.0 + age.max(0) as f64 / 3_600_000.0));
        let opened = OPENED * (self.opened / (self.opened + 1.0));
        (changed + opened) as i32
    }
}

/// The files `query` matches, best first, as places in `files`. `signal` says
/// what else is known of a file, and `position` gives its place in the list
/// before anything is typed, which settles what is left.
pub fn rank(
    files: &[File],
    query: &Query,
    signal: impl Fn(u32) -> Signal,
    position: &[u32],
) -> Vec<u32> {
    let mut found = matches(files, query, false);
    let best = |found: &[(i32, u32)]| found.iter().map(|(score, _)| *score).max();
    let typed = best(&found).unwrap_or(0);
    if typed < GOOD && query.words.iter().any(|word| !word.slips.is_empty()) {
        // A slip is assumed only where it explains what was typed better
        // than taking it at its word.
        found.extend(
            matches(files, query, true)
                .into_iter()
                .filter(|(score, _)| *score > typed),
        );
        found.sort_unstable_by_key(|(score, file)| (*file, std::cmp::Reverse(*score)));
        found.dedup_by_key(|(_, file)| *file);
    }
    let Some(best) = best(&found) else {
        return vec![];
    };
    found.retain(|(score, _)| score * 10 >= best * NOISE);
    for (score, file) in &mut found {
        *score += signal(*file).worth();
    }
    found.sort_unstable_by_key(|(score, file)| {
        (std::cmp::Reverse(*score), position[*file as usize])
    });
    found.into_iter().map(|(_, file)| file).collect()
}

fn matches(files: &[File], query: &Query, forgiving: bool) -> Vec<(i32, u32)> {
    let search = |start: usize, files: &[File]| {
        let mut desk = Desk::default();
        files
            .iter()
            .enumerate()
            .filter_map(|(index, file)| {
                let score = score(file, query, forgiving, &mut desk)?;
                Some((score, (start + index) as u32))
            })
            .collect::<Vec<_>>()
    };
    let threads = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(files.len().div_ceil(SHARE))
        .clamp(1, 8);
    if threads == 1 {
        return search(0, files);
    }
    let share = files.len().div_ceil(threads);
    thread::scope(|scope| {
        let search = &search;
        let others: Vec<_> = files
            .chunks(share)
            .enumerate()
            .skip(1)
            .map(|(index, files)| scope.spawn(move || search(index * share, files)))
            .collect();
        let mut found = search(0, &files[..share]);
        for other in others {
            found.extend(other.join().unwrap_or_default());
        }
        found
    })
}

/// The letters of `file` the query matched, as the byte offsets in its path
/// where each starts, in order.
pub fn matched(file: &File, query: &Query) -> Vec<usize> {
    let mut desk = Desk::default();
    desk.text.read(file);
    let mut offsets = Vec::new();
    for word in &query.words {
        let mut best = None;
        let mut places = Vec::new();
        let whole = std::iter::once((&word.letters, 0));
        let slips = word.slips.iter().map(|slip| (&slip.letters, slip.cost));
        for (letters, cost) in whole.chain(slips) {
            let mut here = Vec::new();
            let score = desk
                .score(letters, word.slash, Some(&mut here))
                .map(|score| score - cost);
            if score > best {
                best = score;
                places = here;
            }
            // Slips are only looked at when the word as typed does not match.
            if cost == 0 && best.is_some_and(|score| score >= GOOD) {
                break;
            }
        }
        offsets.extend(places.into_iter().map(|place| desk.text.offset(place)));
    }
    offsets.sort_unstable();
    offsets.dedup();
    offsets
}

#[cfg(test)]
#[path = "rank_tests.rs"]
mod tests;
