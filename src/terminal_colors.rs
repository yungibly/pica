//! Asks the terminal for its own colors, and takes the answers out of the
//! input before they could be read as typing.
//!
//! An answer looks like `ESC ] 11 ; rgb:1616/1818/1d1d BEL`. Crossterm 0.28
//! does not know it and hands it over as keys: Alt+], then each character,
//! then Ctrl+G. So the answers are recognized among the events, whenever they
//! come. Nothing waits for them, there is no limit after which a late one
//! would be taken for typing, and a terminal that never answers costs
//! nothing. That also makes the usual sentinel question, whose answer would
//! say that no more are coming, unnecessary; it would only be one more reply
//! to keep out of the text.
//!
//! Events that may begin an answer are held for a moment and passed on
//! unchanged when they turn out not to. Once `] 11 ;` or its like has been
//! seen, the rest is never passed on, even when the answer is cut short.
//!
//! On a slow line an answer can come in pieces. One that ends right after the
//! first byte looks exactly like the Esc key, so an Esc is held as well, but
//! only while answers are to be expected.
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use std::time::{Duration, Instant};

/// The palette entries pica draws with, then the background and, last, the
/// foreground. Answers come in the order of the questions, so the last one
/// says that the others are in, or never will be.
const QUESTION: &str = "\x1b]4;1;?\x07\x1b]4;2;?\x07\x1b]4;3;?\x07\x1b]4;4;?\x07\
    \x1b]4;5;?\x07\x1b]4;6;?\x07\x1b]4;8;?\x07\x1b]11;?\x07\x1b]10;?\x07";

/// How long an Alt+] is held, in case it opens an answer.
const HOLD: Duration = Duration::from_millis(100);
/// How long an Esc is held before the first answer. Someone who does press
/// Esc on the first screen of a terminal that never answers waits this long.
const ESCAPE: Duration = Duration::from_millis(300);
/// How far apart the pieces of an answer may arrive, and one answer from the
/// next once the terminal has begun to give them.
const GAP: Duration = Duration::from_secs(1);
/// An answer is expected for this long after the question or the answer
/// before it. A later one is still recognized, but nothing waits for it.
const SOON: Duration = Duration::from_secs(2);
/// How long the page does without colors before the plain ones take their
/// place, in case the terminal never answers.
const AWAIT: Duration = Duration::from_millis(500);
/// Ask again when input follows this much later: the terminal may have
/// changed between its light and dark colors in the meantime.
const AGAIN: Duration = Duration::from_secs(60);
/// Longer than any answer.
const LONGEST: usize = 64;

pub type Rgb = [u8; 3];

/// What the terminal said its colors are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub foreground: Rgb,
    pub background: Rgb,
    /// Entries 0 to 15 of its palette, as far as it named them.
    pub palette: [Option<Rgb>; 16],
}

#[derive(Debug)]
enum State {
    Idle,
    /// An Esc or Alt+] was passed on; what follows may still be the rest of
    /// an answer that arrived in pieces.
    Passed {
        bracket: bool,
        at: Instant,
    },
    /// A held Esc that may be the first byte of an answer.
    Escape {
        event: Event,
        until: Instant,
    },
    /// Held events that may begin an answer: the characters after `]`.
    Opening {
        held: Vec<Event>,
        text: String,
        until: Instant,
    },
    /// An answer for certain. `escape` is an Esc that may begin its end.
    Answer {
        text: String,
        escape: Option<Event>,
        until: Instant,
    },
}

/// The question and its answers, for one session.
pub struct Colors {
    allowed: bool,
    asked: Option<Instant>,
    /// Answers are still outstanding.
    waiting: bool,
    /// When the last piece of an answer came, since the last question.
    heard: Option<Instant>,
    state: State,
    found: Report,
    seen: [bool; 2],
    ready: Option<Report>,
}

/// What an event is to an answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Text(char),
    /// Alt+], which is how `ESC ]` arrives.
    Open,
    /// Ctrl+G or Alt+\, which is how BEL and `ESC \` arrive.
    Close,
    Escape,
    Other,
}

fn part(event: &Event) -> Part {
    let Event::Key(key) = event else {
        return Part::Other;
    };
    if key.kind != KeyEventKind::Press {
        return Part::Other;
    }
    let plain = (key.modifiers - KeyModifiers::SHIFT).is_empty();
    match key.code {
        KeyCode::Char(c) if plain => Part::Text(c),
        KeyCode::Char(']') if key.modifiers == KeyModifiers::ALT => Part::Open,
        KeyCode::Char('\\') if key.modifiers == KeyModifiers::ALT => Part::Close,
        KeyCode::Char('g') if key.modifiers == KeyModifiers::CONTROL => Part::Close,
        KeyCode::Esc if key.modifiers.is_empty() => Part::Escape,
        _ => Part::Other,
    }
}

impl Colors {
    /// Terminals known to print such a question instead of reading it are
    /// never asked, nor are those that say they have too few colors for the
    /// shades that would follow from the answer.
    pub fn new(env: impl Fn(&str) -> Option<String>) -> Self {
        let term = env("TERM").unwrap_or_default();
        let deaf = term.is_empty()
            || ["linux", "dumb", "cons25", "eterm"]
                .iter()
                .any(|name| term.starts_with(name));
        let few = ["-8color", "-16color"]
            .iter()
            .any(|name| term.ends_with(name))
            || ["vt1", "vt2", "vt3", "vt4", "vt5", "ansi"]
                .iter()
                .any(|name| term.starts_with(name));
        Self {
            allowed: cfg!(unix) && !deaf && (!few || truecolor(env)),
            asked: None,
            waiting: false,
            heard: None,
            state: State::Idle,
            found: Report::default(),
            seen: [false; 2],
            ready: None,
        }
    }

    /// The question, when it is time to ask it. `active` says that the user
    /// has just done something.
    pub fn question(&mut self, active: bool, now: Instant) -> Option<&'static str> {
        let due = match self.asked {
            None => true,
            // A terminal that did not answer is not asked again.
            Some(asked) => active && !self.waiting && now.duration_since(asked) > AGAIN,
        };
        if !self.allowed || !due {
            return None;
        }
        self.asked = Some(now);
        self.waiting = true;
        self.heard = None;
        self.found = Report::default();
        self.seen = [false; 2];
        Some(QUESTION)
    }

    /// The colors, once the last answer is in.
    pub fn report(&mut self) -> Option<Report> {
        self.ready.take()
    }

    /// How long the caller may wait for input before calling `expire`. Never
    /// zero: what has already arrived is to be read before giving up on it.
    pub fn patience(&self, most: Duration, now: Instant) -> Duration {
        self.deadline()
            .map_or(most, |at| at.saturating_duration_since(now).min(most))
            .max(Duration::from_millis(1))
    }

    /// Whether to hold the page back from colors that would soon be replaced.
    pub fn awaited(&self, now: Instant) -> bool {
        self.allowed
            && self.asked.is_none_or(|asked| {
                let last = self.heard.unwrap_or(asked);
                self.waiting && now.saturating_duration_since(last) < AWAIT
            })
    }

    /// Whether answers may still be on their way.
    pub fn expected(&self, now: Instant) -> bool {
        self.waiting
            && self
                .heard
                .or(self.asked)
                .is_some_and(|last| now.saturating_duration_since(last) < SOON)
    }

    /// How long to hold an Esc that came just now, if at all.
    fn escape_hold(&self, now: Instant) -> Option<Duration> {
        self.expected(now)
            .then(|| self.heard.map_or(ESCAPE, |_| GAP))
    }

    fn deadline(&self) -> Option<Instant> {
        match &self.state {
            State::Escape { until, .. }
            | State::Opening { until, .. }
            | State::Answer { until, .. } => Some(*until),
            State::Idle | State::Passed { .. } => None,
        }
    }

    /// Give up on what was held or read for too long: returns the events
    /// that were not part of an answer.
    pub fn expire(&mut self, now: Instant) -> Vec<Event> {
        if self.deadline().is_none_or(|at| now < at) {
            return Vec::new();
        }
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Escape { event, .. } => {
                self.state = State::Passed {
                    bracket: false,
                    at: now,
                };
                vec![event]
            }
            State::Opening { held, text, .. } => {
                if text.is_empty() {
                    self.state = State::Passed {
                        bracket: true,
                        at: now,
                    };
                }
                held
            }
            State::Answer { escape, .. } => escape.into_iter().collect(),
            State::Idle | State::Passed { .. } => Vec::new(),
        }
    }

    /// Take an event in and return those to handle now, in order: usually
    /// just that one, none while it is or may be part of an answer.
    pub fn take(&mut self, event: Event, now: Instant) -> Vec<Event> {
        // The window's size comes by another way and can fall anywhere.
        if !self.waiting || matches!(event, Event::Resize(..)) {
            return vec![event];
        }
        let part = part(&event);
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Idle => self.begin(event, part, now),
            State::Passed { bracket, at } => {
                let next = match part {
                    Part::Text(']') if !bracket => Some(String::new()),
                    Part::Text(c @ ('1' | '4')) if bracket => Some(c.into()),
                    _ => None,
                };
                match next.filter(|_| now.duration_since(at) < GAP) {
                    Some(text) => {
                        self.state = State::Opening {
                            held: vec![event],
                            text,
                            until: now + GAP,
                        };
                        Vec::new()
                    }
                    None => self.begin(event, part, now),
                }
            }
            State::Escape { event: escape, .. } => {
                if part == Part::Text(']') {
                    self.state = State::Opening {
                        held: vec![escape, event],
                        text: String::new(),
                        until: now + self.escape_hold(now).unwrap_or(HOLD),
                    };
                    return Vec::new();
                }
                // It was the key.
                let mut events = vec![escape];
                events.extend(self.begin(event, part, now));
                events
            }
            State::Opening {
                mut held, mut text, ..
            } => {
                if let Part::Text(c) = part {
                    text.push(c);
                    if ["10;", "11;", "4;"].contains(&text.as_str()) {
                        self.heard = Some(now);
                        self.state = State::Answer {
                            text,
                            escape: None,
                            until: now + GAP,
                        };
                        return Vec::new();
                    }
                    if ["1", "10", "11", "4"].contains(&text.as_str()) {
                        held.push(event);
                        self.state = State::Opening {
                            held,
                            text,
                            until: now + GAP,
                        };
                        return Vec::new();
                    }
                }
                // Only typing after all.
                held.extend(self.begin(event, part, now));
                held
            }
            State::Answer {
                mut text, escape, ..
            } => {
                let ended = match part {
                    Part::Close => escape.is_none(),
                    Part::Text('\\') => escape.is_some(),
                    _ => false,
                };
                if ended {
                    self.heard = Some(now);
                    self.finish(&text);
                    return Vec::new();
                }
                if let Some(escape) = escape {
                    // That Esc was a key, or the start of the next answer.
                    self.state = State::Escape {
                        event: escape,
                        until: now + GAP,
                    };
                    return self.take(event, now);
                }
                match part {
                    Part::Escape => {
                        self.state = State::Answer {
                            text,
                            escape: Some(event),
                            until: now + GAP,
                        };
                        Vec::new()
                    }
                    Part::Text(c) if text.len() < LONGEST && belongs(c) => {
                        self.heard = Some(now);
                        text.push(c);
                        self.state = State::Answer {
                            text,
                            escape: None,
                            until: now + GAP,
                        };
                        Vec::new()
                    }
                    // Cut short. This event is the user's.
                    _ => self.begin(event, part, now),
                }
            }
        }
    }

    fn begin(&mut self, event: Event, part: Part, now: Instant) -> Vec<Event> {
        match part {
            Part::Open => {
                self.state = State::Opening {
                    held: vec![event],
                    text: String::new(),
                    until: now + self.escape_hold(now).unwrap_or(HOLD),
                };
                Vec::new()
            }
            Part::Escape => {
                if let Some(hold) = self.escape_hold(now) {
                    self.state = State::Escape {
                        event,
                        until: now + hold,
                    };
                    return Vec::new();
                }
                self.state = State::Passed {
                    bracket: false,
                    at: now,
                };
                vec![event]
            }
            _ => vec![event],
        }
    }

    fn finish(&mut self, text: &str) {
        let Some((which, value)) = text.split_once(';') else {
            return;
        };
        match which {
            "4" => {
                if let Some((index, value)) = value.split_once(';')
                    && let Ok(index) = index.parse::<usize>()
                    && let Some(slot) = self.found.palette.get_mut(index)
                {
                    *slot = color(value);
                }
            }
            "11" => {
                if let Some(value) = color(value) {
                    self.found.background = value;
                    self.seen[0] = true;
                }
            }
            _ => {
                if let Some(value) = color(value) {
                    self.found.foreground = value;
                    self.seen[1] = true;
                }
                self.waiting = false;
                self.ready = (self.seen == [true; 2]).then_some(self.found);
            }
        }
    }
}

/// Characters that occur in a color specification.
fn belongs(c: char) -> bool {
    c.is_ascii_hexdigit() || matches!(c, 'r' | 'g' | ':' | '/' | ';' | '#' | '?')
}

/// `rgb:16/18/1d` with one to four digits each, also with an alpha value.
fn color(text: &str) -> Option<Rgb> {
    let parts = text
        .strip_prefix("rgb:")
        .or_else(|| text.strip_prefix("rgba:"))?;
    let mut parts = parts.split('/').map(|part| {
        let most = match part.len() {
            digits @ 1..=4 => (1u32 << (4 * digits)) - 1,
            _ => return None,
        };
        let value = u32::from_str_radix(part, 16).ok()?;
        Some(((value * 255 + most / 2) / most) as u8)
    });
    Some([parts.next()??, parts.next()??, parts.next()??])
}

/// Whether the terminal is known to draw 24-bit colors. Over SSH there is
/// often no sign of it; the nearest of its 256 colors serves then.
pub fn truecolor(env: impl Fn(&str) -> Option<String>) -> bool {
    let has = |name: &str, values: &[&str]| {
        env(name).is_some_and(|value| {
            let value = value.to_ascii_lowercase();
            values.iter().any(|part| value.contains(part))
        })
    };
    // tmux takes them from any program and reduces them itself if it must.
    env("TMUX").is_some()
        || has("COLORTERM", &["truecolor", "24bit"])
        || has(
            "TERM",
            &[
                "direct",
                "ghostty",
                "kitty",
                "alacritty",
                "wezterm",
                "foot",
                "contour",
                "rio",
            ],
        )
        || has(
            "TERM_PROGRAM",
            &["ghostty", "wezterm", "iterm", "vscode", "rio"],
        )
        || has("LC_TERMINAL", &["iterm"])
}

#[cfg(test)]
#[path = "terminal_colors_tests.rs"]
mod tests;
