//! What a text query matches in a file: the query as written, in any letter
//! case unless it has a capital. Find in an open document accepts the same
//! matches (`Document::find_matches_with`), so a result seen in the picker is
//! a match in the editor; this one is built to get through a whole project.
use memchr::memmem::Finder;
use std::{ops::Range, sync::OnceLock};
use unicode_segmentation::UnicodeSegmentation;

pub struct Needle(Kind);

enum Kind {
    /// Only the same bytes match.
    Exact(Box<Finder<'static>>),
    /// ASCII letters in either case.
    Ascii {
        query: Box<[u8]>,
        /// Where the least common character of the query is, and its two
        /// cases: the one worth looking for.
        rare: usize,
        cases: (u8, u8),
    },
    /// Any letters, compared through their lowercase forms.
    Folded {
        lower: Box<[char]>,
        /// First bytes of every character a match can begin with.
        leads: Box<[u8]>,
        /// Every form of one character that no plain ASCII file contains.
        /// A file without any of them has no match.
        required: Box<[Finder<'static>]>,
    },
}

impl Needle {
    /// `None` for an empty query, which matches nothing.
    pub fn new(query: &str) -> Option<Self> {
        if query.is_empty() {
            return None;
        }
        let exact = || Kind::Exact(Box::new(Finder::new(query).into_owned()));
        if query.chars().any(char::is_uppercase) {
            return Some(Self(exact()));
        }
        if query.is_ascii() {
            if !query.bytes().any(|byte| byte.is_ascii_alphabetic()) {
                return Some(Self(exact()));
            }
            let bytes = query.as_bytes();
            let rare = (0..bytes.len())
                .max_by_key(|&at| rarity(bytes[at]))
                .expect("the query is not empty");
            return Some(Self(Kind::Ascii {
                rare,
                cases: (bytes[rare], bytes[rare].to_ascii_uppercase()),
                query: bytes.into(),
            }));
        }
        let lower: Box<[char]> = query.chars().flat_map(char::to_lowercase).collect();
        let forms: Vec<Vec<char>> = lower.iter().map(|&letter| forms(letter)).collect();
        if forms.iter().all(|forms| forms.len() == 1) && lower.iter().copied().eq(query.chars()) {
            return Some(Self(exact()));
        }
        let mut leads: Vec<u8> = forms[0]
            .iter()
            .map(|form| form.encode_utf8(&mut [0; 4]).as_bytes()[0])
            .collect();
        leads.sort_unstable();
        leads.dedup();
        let required = forms
            .iter()
            .find(|forms| forms.iter().all(|form| !form.is_ascii()))
            .map(|forms| {
                forms
                    .iter()
                    .map(|form| Finder::new(form.encode_utf8(&mut [0; 4])).into_owned())
                    .collect()
            })
            .unwrap_or_default();
        Some(Self(Kind::Folded {
            lower,
            leads: leads.into(),
            required,
        }))
    }

    /// The place in a file before which nothing can match, or `None` when
    /// nothing can match at all. Quick, and needs no valid UTF-8.
    pub fn first_chance(&self, bytes: &[u8]) -> Option<usize> {
        match &self.0 {
            Kind::Folded { required, .. } => (required.is_empty()
                || required.iter().any(|form| form.find(bytes).is_some()))
            .then_some(0),
            _ => self.candidate(bytes, 0).map(|range| range.start),
        }
    }

    /// Matches from `from` on, in order, none overlapping another. Each
    /// begins and ends between whole characters as a person sees them.
    pub fn matches<'a>(
        &'a self,
        text: &'a str,
        from: usize,
    ) -> impl Iterator<Item = Range<usize>> + 'a {
        let mut cursor = from;
        std::iter::from_fn(move || {
            loop {
                let found = match &self.0 {
                    Kind::Folded { lower, leads, .. } => folded(text, cursor, lower, leads),
                    _ => self.candidate(text.as_bytes(), cursor),
                }?;
                if boundary(text, found.start) && boundary(text, found.end) {
                    cursor = found.end;
                    return Some(found);
                }
                // A match refused for splitting a character must not hide a
                // later one that overlaps it.
                let refused = text[found.start..].chars().next();
                cursor = found.start + refused.map_or(1, char::len_utf8);
            }
        })
    }

    /// The next run of bytes equal to the query, for all but folded queries.
    fn candidate(&self, bytes: &[u8], from: usize) -> Option<Range<usize>> {
        match &self.0 {
            Kind::Exact(finder) => {
                let start = from + finder.find(bytes.get(from..)?)?;
                Some(start..start + finder.needle().len())
            }
            Kind::Ascii { query, rare, cases } => {
                let mut at = from + rare;
                loop {
                    let hit = at + memchr::memchr2(cases.0, cases.1, bytes.get(at..)?)?;
                    let range = hit - rare..hit - rare + query.len();
                    if bytes.get(range.clone())?.eq_ignore_ascii_case(query) {
                        return Some(range);
                    }
                    at = hit + 1;
                }
            }
            Kind::Folded { .. } => unreachable!("folded queries compare characters"),
        }
    }
}

fn folded(text: &str, from: usize, lower: &[char], leads: &[u8]) -> Option<Range<usize>> {
    let bytes = text.as_bytes();
    let mut at = from;
    loop {
        let rest = bytes.get(at..)?;
        // A character's first byte never occurs inside another character.
        at += match *leads {
            [a] => memchr::memchr(a, rest),
            [a, b] => memchr::memchr2(a, b, rest),
            [a, b, c] => memchr::memchr3(a, b, c, rest),
            _ => rest.iter().position(|byte| leads.contains(byte)),
        }?;
        if let Some(end) = folded_end(text, at, lower) {
            return Some(at..end);
        }
        at += text[at..].chars().next()?.len_utf8();
    }
}

/// Where the match beginning at `start` ends, if there is one.
fn folded_end(text: &str, start: usize, lower: &[char]) -> Option<usize> {
    let mut left = lower;
    for (offset, letter) in text[start..].char_indices() {
        if left.is_empty() {
            return Some(start + offset);
        }
        for folded in letter.to_lowercase() {
            left = left.strip_prefix(&[folded])?;
        }
    }
    left.is_empty().then_some(text.len())
}

/// Whether `at` lies between two whole characters as a person sees them.
/// Only the text nearby is considered, so a file that is one endless run of
/// joining characters costs no more than any other.
fn boundary(text: &str, at: usize) -> bool {
    let mut start = at.saturating_sub(256);
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (at + 64).min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    pica::document::is_boundary(&text[start..end], at - start)
}

/// Every character whose lowercase form contains `letter`.
fn forms(letter: char) -> Vec<char> {
    // Letters with cases all lie in the first two planes; there are about
    // 1,400 of them, collected once and only for a query that needs them.
    static CASED: OnceLock<Vec<(char, char)>> = OnceLock::new();
    let cased = CASED.get_or_init(|| {
        let mut pairs: Vec<(char, char)> = ('\0'..='\u{1ffff}')
            .flat_map(|upper| upper.to_lowercase().map(move |lower| (lower, upper)))
            .filter(|(lower, upper)| lower != upper)
            .collect();
        pairs.sort_unstable();
        pairs
    });
    let first = cased.partition_point(|(lower, _)| *lower < letter);
    std::iter::once(letter)
        .chain(
            cased[first..]
                .iter()
                .take_while(|(lower, _)| *lower == letter)
                .map(|(_, upper)| *upper),
        )
        .collect()
}

/// How seldom a character turns up in code and prose, roughly.
fn rarity(byte: u8) -> usize {
    const COMMON: &[u8] = b" etaoinsrlcdupmhfgby_w.(),v=-\":;/'k01x2";
    COMMON
        .iter()
        .position(|common| *common == byte.to_ascii_lowercase())
        .unwrap_or(COMMON.len())
}

/// Where to begin the text that leads up to a match when only `room` cells of
/// it fit: as early as they allow, but not with the last letters of a word.
pub fn lead_in(text: &str, room: usize, cells: impl Fn(&str) -> usize) -> usize {
    let (mut from, mut used) = (text.len(), 0);
    for (at, grapheme) in text.grapheme_indices(true).rev() {
        used += cells(grapheme);
        if used > room {
            break;
        }
        from = at;
    }
    let shown = &text[from..];
    let broken = text[..from].ends_with(|letter: char| !letter.is_whitespace());
    // The end of something long, such as a path, still says a lot.
    if broken && let Some(space @ ..=12) = shown.find(char::is_whitespace) {
        let word = text.len() - shown[space..].trim_start().len();
        if word < text.len() {
            return word;
        }
    }
    from
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica::Document;

    fn found(query: &str, text: &str) -> Vec<Range<usize>> {
        let needle = Needle::new(query).unwrap();
        let ranges: Vec<_> = needle.matches(text, 0).collect();
        match needle.first_chance(text.as_bytes()) {
            Some(first) => {
                assert!(ranges.iter().all(|range| range.start >= first));
                assert_eq!(needle.matches(text, first).collect::<Vec<_>>(), ranges);
            }
            None => assert!(ranges.is_empty(), "{query:?} in {text:?}"),
        }
        ranges
    }

    #[test]
    fn case_matters_only_when_the_query_has_a_capital() {
        let text = "osc 52, OSC 52, Osc 52";
        assert_eq!(found("osc 52", text), vec![0..6, 8..14, 16..22]);
        assert_eq!(found("OSC 52", text), vec![8..14]);
        assert_eq!(found("Osc", text), vec![16..19]);
        assert_eq!(found("52", text), vec![4..6, 12..14, 20..22]);
        assert_eq!(found("a.*", "abc a.* A.*"), vec![4..7, 8..11]);
        assert!(found("missing", text).is_empty());
        assert!(Needle::new("").is_none());
    }

    #[test]
    fn letters_outside_ascii_match_in_either_case_and_never_in_part() {
        assert_eq!(found("éa", "Éa éA ea"), vec![0..3, 4..7]);
        assert_eq!(found("привет", "ПРИВЕТ привет").len(), 2);
        assert_eq!(found("Привет", "ПРИВЕТ Привет").len(), 1);
        assert_eq!(found("straße", "STRASSE STRAẞE straße").len(), 2);
        assert_eq!(found("界面", "用户界面"), vec![6..12]);
        // The Kelvin sign is a K, and the dotted capital I two characters.
        assert_eq!(found("ké", "\u{212a}É"), vec![0..5]);
        assert_eq!(found("i\u{307}é", "\u{130}é"), vec![0..4]);
        for part in ["e", "\u{301}", "👩", "🏽", "🇺"] {
            assert!(found(part, "e\u{301} 👩🏽‍💻 🇺🇸").is_empty(), "{part:?}");
        }
        assert_eq!(found("👩🏽‍💻", "e\u{301} 👩🏽‍💻"), vec![4..19]);
    }

    #[test]
    fn matches_are_the_ones_find_shows_in_an_open_document() {
        let mut state = 7u64;
        let mut below = |limit: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % limit as u64) as usize
        };
        const PARTS: &[&str] = &[
            "a", "A", "b", "B", "k", "K", "\u{212a}", "é", "É", "e", "\u{301}", "i", "I",
            "\u{130}", "\u{307}", "ß", "ẞ", "ω", "Ω", "\u{2126}", "д", "Д", "界", " ", "\n",
            "\r\n", "👩", "🏽", "\u{200d}", "💻", "🇺", "🇸", ".", "1", "ǆ", "ǅ", "Ǆ", "σ", "ς", "Σ",
        ];
        let mut some = 0;
        for _ in 0..30_000 {
            let mut take = |most: usize| -> String {
                let kinds = 2 + below(PARTS.len() - 1);
                let first = below(PARTS.len());
                (0..below(most + 1))
                    .map(|_| PARTS[(first + below(kinds)) % PARTS.len()])
                    .collect()
            };
            let (text, query) = (take(24), take(3));
            if query.is_empty() {
                continue;
            }
            let capital = query.chars().any(char::is_uppercase);
            let expected = Document::new(text.as_str()).find_matches_with(&query, capital);
            some += usize::from(!expected.is_empty());
            assert_eq!(found(&query, &text), expected, "{query:?} in {text:?}");
        }
        assert!(some > 1_000, "only {some} texts had a match");
    }

    #[test]
    fn hostile_text_takes_no_longer_than_its_size_deserves() {
        let spent = crate::cpu_time::spent(|| {
            assert!(found("e", &"e\u{301}".repeat(20_000)).is_empty());
            found("🇦", &"🇦".repeat(20_000));
            assert!(found("👩", &"👩\u{200d}".repeat(20_000)).len() <= 1);
            assert_eq!(found("a", &"a".repeat(40_000)).len(), 40_000);
        });
        assert!(spent.as_secs() < 20, "{spent:?}");
    }
}
