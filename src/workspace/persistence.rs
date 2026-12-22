//! Workspace policy for preferences and crash checkpoints. No original file is written here.
use super::{Tab, Workspace};
use crate::{
    file_io::explain,
    keeper::{Draft, Keeper, Outcome},
    recovery::{Baseline, Candidate, Snapshot},
    settings::Settings,
    theme::Theme,
};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, mpsc::Receiver},
    time::{Duration, Instant},
};

/// How long a closed window waits for the last saves. The copies of unsaved
/// edits still have to follow.
const LAST_SAVES: Duration = Duration::from_secs(4);

/// What a copy holds.
struct Stamp {
    revision: u64,
    path: Option<PathBuf>,
    live: bool,
    /// What was on disk then.
    disk: Option<Arc<[u8]>>,
}

impl PartialEq for Stamp {
    fn eq(&self, other: &Self) -> bool {
        (self.revision, &self.path, self.live) == (other.revision, &other.path, other.live)
            && self.same_disk(other.disk.as_ref())
    }
}

impl Stamp {
    fn of(tab: &Tab) -> Self {
        Self {
            revision: tab.editor.document.revision(),
            path: tab.editor.path().map(Path::to_owned),
            live: tab.editor.live,
            disk: tab.editor.disk_text().cloned(),
        }
    }

    /// Whether the file has been neither saved nor read again since.
    fn same_disk(&self, disk: Option<&Arc<[u8]>>) -> bool {
        match (&self.disk, disk) {
            (Some(then), Some(now)) => Arc::ptr_eq(then, now),
            (then, now) => then.is_none() && now.is_none(),
        }
    }
}

pub(super) struct Persistence {
    pub settings: Option<Settings>,
    pub keeper: Option<Keeper>,
    /// Whether a crash left untitled text, once the keeper has looked.
    tidied: Option<Receiver<io::Result<bool>>>,
    /// There is untitled text from a crash that nobody has been told about.
    pub news: bool,
    /// Nothing can be kept, and nobody has been told yet.
    pub notice: Option<String>,
    /// The tabs with a copy, and what it holds, or will as soon as the keeper
    /// gets to it. `None` where it is out of date and has to be made again.
    copies: HashMap<usize, Option<Stamp>>,
    /// The tabs whose text cannot be kept, and why.
    failing: HashMap<usize, String>,
}

impl Persistence {
    /// Have a copy made of `tab` as it is now.
    fn keep(&mut self, tab: &Tab) {
        if let Some(keeper) = &self.keeper {
            keeper.keep(tab.number as u64, draft(tab));
            self.copies.insert(tab.number, Some(Stamp::of(tab)));
        }
    }

    /// The same, for a tab that now holds the text of `kept`, which goes once
    /// the new copy is safe.
    pub fn adopt(&mut self, tab: &Tab, kept: Candidate) {
        if let Some(keeper) = &self.keeper {
            keeper.adopt(tab.number as u64, draft(tab), kept);
            self.copies.insert(tab.number, Some(Stamp::of(tab)));
        }
    }

    /// Drop the copy of tab `number`: saved, undone or discarded.
    fn forget(&mut self, number: usize) {
        self.failing.remove(&number);
        if self.copies.remove(&number).is_some()
            && let Some(keeper) = &self.keeper
        {
            keeper.forget(number as u64);
        }
    }

    /// Take in what has come of earlier requests. Returns what the user has to
    /// know: each problem once.
    fn hear(&mut self) -> Option<String> {
        let mut problem = None;
        for outcome in self.keeper.iter().flat_map(Keeper::outcomes) {
            match outcome {
                Outcome::Kept(tab) => {
                    self.failing.remove(&(tab as usize));
                }
                Outcome::NotKept(tab, error) => {
                    let Some(copy) = self.copies.get_mut(&(tab as usize)) else {
                        continue;
                    };
                    *copy = None;
                    let why = explain(&error);
                    if self.failing.insert(tab as usize, why.clone()).as_ref() != Some(&why) {
                        problem = Some(format!("Could not keep a copy of your edits · {why}"));
                    }
                }
                Outcome::NotDiscarded(error) => {
                    problem = Some(format!(
                        "Could not remove a kept copy · {}",
                        explain(&error)
                    ));
                }
                Outcome::Lost => self.copies.values_mut().for_each(|copy| *copy = None),
            }
        }
        problem
    }

    /// Whether the keeper has looked over what earlier sessions left.
    pub fn has_tidied(&mut self) -> bool {
        match self.tidied.as_ref().map(Receiver::try_recv) {
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) => return false,
            Some(Ok(Ok(news))) => self.news = news,
            Some(Ok(Err(error))) => {
                self.notice = Some(format!(
                    "Unsaved text will not survive a crash · {}",
                    explain(&error)
                ));
            }
            _ => {}
        }
        self.tidied = None;
        true
    }
}

/// The user's `keys.conf`, if there is one. Only a small regular file is
/// read, and never written.
fn read_keys(path: &Path) -> std::io::Result<Option<String>> {
    const LIMIT: u64 = 64 * 1024;
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Err(std::io::Error::other("keys.conf is not a regular file"));
    }
    if metadata.len() > LIMIT {
        return Err(std::io::Error::other("keys.conf is larger than 64 KiB"));
    }
    std::fs::read_to_string(path).map(Some)
}

/// The first mistake in a file, and how many there are besides.
fn first_of(name: &str, mistakes: &[String]) -> Option<String> {
    let first = mistakes.first()?;
    Some(match mistakes.len() - 1 {
        0 => format!("{name} {first}"),
        more => format!("{name} {first}, and {more} more"),
    })
}

impl Workspace {
    pub fn enable_state(&mut self, config: &Path, state: &Path, explicit_theme: bool) {
        let mut warnings = Vec::new();
        let settings = match Settings::load(config) {
            Ok(settings) => {
                self.sidebar.preference = settings.sidebar();
                self.guides = settings.guides();
                self.wrap = settings.wrap();
                if settings.markdown_live() == Some(false) {
                    self.markdown_live = false;
                    for tab in &mut self.tabs {
                        if tab.editor.is_markdown() {
                            tab.editor.live = false;
                        }
                    }
                }
                if let Some(icons) = settings.icons() {
                    crate::icons::set(icons);
                }
                crate::app::set_indent_preference(settings.indent());
                pica::editing::set_tab_width(settings.tab_width().unwrap_or(4));
                crate::search::set_match_case(settings.find_match_case());
                if !explicit_theme && let Some(theme) = settings.theme() {
                    self.editor_mut().set_theme(theme);
                }
                if let Some(name) = settings.unknown_theme() {
                    warnings.push(format!("Unknown theme {name:?} in settings.conf"));
                }
                warnings.extend(first_of("settings.conf", &settings.mistakes));
                Some(settings)
            }
            Err(error) => {
                warnings.push(format!(
                    "Could not read settings.conf · {}",
                    crate::file_io::explain(&error)
                ));
                None
            }
        };
        match read_keys(&config.join("keys.conf")) {
            Ok(Some(text)) => {
                let (bindings, problems) = super::bindings::Bindings::parse(&text);
                self.bindings = bindings;
                warnings.extend(first_of("keys.conf", &problems));
            }
            Ok(None) => {}
            Err(error) => warnings.push(format!(
                "Could not read keys.conf · {}",
                crate::file_io::explain(&error)
            )),
        }
        self.enable_history(state);
        let keeper = Keeper::new(state.join("recovery"), !cfg!(test));
        self.persistence = Some(Persistence {
            settings,
            tidied: Some(keeper.tidy()),
            keeper: Some(keeper),
            news: false,
            notice: None,
            copies: HashMap::new(),
            failing: HashMap::new(),
        });
        if !warnings.is_empty() {
            self.editor_mut().news(warnings.join(" · "));
        }
    }

    pub(super) fn keeper(&self) -> Option<&Keeper> {
        self.persistence.as_ref()?.keeper.as_ref()
    }

    /// Save one setting for the next launch. The choice holds for this one
    /// even when it cannot be saved.
    pub(super) fn remember(&mut self, save: impl FnOnce(&mut Settings)) {
        if let Some(settings) = self.settings() {
            save(settings);
            if cfg!(test) {
                settings.finish();
            }
        }
        self.hear_of_settings();
    }

    fn settings(&mut self) -> Option<&mut Settings> {
        self.persistence.as_mut()?.settings.as_mut()
    }

    /// Say so if a choice could not be saved. Returns whether to redraw.
    fn hear_of_settings(&mut self) -> bool {
        let Some(error) = self.settings().and_then(|settings| settings.failure()) else {
            return false;
        };
        self.editor_mut()
            .news(format!("Could not save this setting · {}", explain(&error)));
        true
    }
    pub(super) fn persist_theme(&mut self, theme: Theme) {
        self.remember(|settings| settings.save_theme(theme));
    }
    pub(super) fn persist_icons(&mut self) {
        self.remember(|settings| settings.save_icons(crate::icons::current()));
    }
    /// Remember an explicit live/source switch for Markdown opened later.
    pub(super) fn persist_markdown_view(&mut self, live: bool) {
        self.markdown_live = live;
        self.remember(|settings| settings.save_markdown_live(live));
    }
    pub(super) fn persist_find_case(&mut self) {
        self.remember(|settings| settings.save_find_match_case(crate::search::match_case()));
    }
    pub(super) fn persist_tab_width(&mut self) {
        self.remember(|settings| settings.save_tab_width(pica::editing::tab_width()));
    }
    pub(super) fn persist_indent(&mut self) {
        self.remember(|settings| settings.save_indent(crate::app::indent_preference()));
    }
    pub(super) fn persist_guides(&mut self) {
        let on = self.guides;
        self.remember(|settings| settings.save_guides(on));
    }
    pub(super) fn persist_wrap(&mut self) {
        let on = self.wrap;
        self.remember(|settings| settings.save_wrap(on));
    }
    pub(super) fn persist_sidebar(&mut self) {
        let preference = self.sidebar.preference;
        self.remember(|settings| settings.save_sidebar(preference));
    }

    pub(super) fn clear_recovery(&mut self, number: usize) {
        if let Some(state) = &mut self.persistence {
            state.forget(number);
        }
    }

    pub fn tick(&mut self) -> bool {
        // An outline change that typing held back waits for a pause, and a
        // message leaves once it has had its time.
        let idle = self.editor_mut().expire_message() | (self.sidebar.held && !self.typing());
        let idle = self.tabs.iter_mut().fold(idle, |idle, tab| {
            tab.editor.take_saved(Duration::ZERO) | idle
        });
        // A file may have been opened with no event, by work in the background,
        // and what was kept for it may have been found since.
        let idle = self.tick_picker() | self.offer_kept() | self.hear_of_settings() | idle;
        let idle = self.editor_mut().pull_on(Instant::now()) | idle;
        let due = self.last_tick.elapsed() >= Duration::from_secs(1);
        if !due && !self.has_overtaken_copies() {
            return idle;
        }
        let mut changed = idle;
        if due {
            self.last_tick = Instant::now();
            changed |= self.editor_mut().check_external_change();
        }
        let Some(mut state) = self.persistence.take() else {
            return changed;
        };
        if state
            .keeper
            .as_ref()
            .is_some_and(|keeper| !keeper.is_behind())
        {
            for tab in &self.tabs {
                if tab.editor.document.is_dirty()
                    && state.copies.get(&tab.number) != Some(&Some(Stamp::of(tab)))
                {
                    state.keep(tab);
                }
            }
        }
        let gone: Vec<_> = state
            .copies
            .keys()
            .copied()
            .filter(|number| {
                !self
                    .tabs
                    .iter()
                    .any(|tab| tab.number == *number && tab.editor.document.is_dirty())
            })
            .collect();
        for number in gone {
            state.forget(number);
        }
        if let Some(problem) = state.hear() {
            self.editor_mut().news(problem);
            changed = true;
        }
        self.persistence = Some(state);
        changed
    }

    /// Whether a file was saved since a copy of its tab was made. After a crash
    /// the copy would look like edits that are still to be saved, so it cannot
    /// wait for its turn.
    fn has_overtaken_copies(&self) -> bool {
        let Some(state) = &self.persistence else {
            return false;
        };
        self.tabs.iter().any(|tab| {
            let copy = state.copies.get(&tab.number).and_then(Option::as_ref);
            copy.is_some_and(|copy| !copy.same_disk(tab.editor.disk_text()))
        })
    }

    /// The user quit: every text was saved or discarded, so no copy stays.
    pub fn finish_state(&mut self) -> io::Result<()> {
        if let Some(settings) = self.settings() {
            settings.finish();
        }
        match self
            .persistence
            .as_mut()
            .and_then(|state| state.keeper.take())
        {
            Some(keeper) => keeper.quit(),
            None => Ok(()),
        }
    }

    /// The window closed with nobody left to ask. Unsaved edits to files are
    /// kept, because a dropped connection looks the same from here. Text that
    /// was never given a file goes, as it does on quitting, and so do edits
    /// the user had just chosen to discard on the way out.
    pub fn close_window(&mut self) -> io::Result<()> {
        // A save that is almost there makes a copy unnecessary.
        let end = Instant::now() + LAST_SAVES;
        for tab in &mut self.tabs {
            while tab.editor.is_saving() && Instant::now() < end {
                tab.editor
                    .take_saved(end.saturating_duration_since(Instant::now()));
            }
        }
        let Some(keeper) = self
            .persistence
            .as_mut()
            .and_then(|state| state.keeper.take())
        else {
            return Ok(());
        };
        let discarded = self.pending.take().map(|pending| pending.discarded);
        let discarded = discarded.unwrap_or_default();
        let edits = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| {
                tab.editor.document.is_dirty()
                    && tab.editor.path().is_some()
                    && !discarded.contains(&tab.number)
            })
            .map(|(index, tab)| (tab.number as u64, self.name(index), draft(tab)))
            .collect();
        let result = keeper.close(edits);
        if let Some(settings) = self.settings() {
            settings.finish();
        }
        result
    }
}

/// A tab's text on its way to the keeper, which does the slow part.
fn draft(tab: &Tab) -> Draft {
    let editor = &tab.editor;
    // The file's real path, which stays true wherever pica starts next.
    let path = editor.path().map(|path| {
        tab.identity
            .clone()
            .or_else(|| std::path::absolute(path).ok())
            .unwrap_or_else(|| path.to_owned())
    });
    let label = match &path {
        Some(path) => path.to_string_lossy().into_owned(),
        None => super::untitled(tab.number),
    };
    Draft {
        disk: path.is_some().then(|| editor.disk_text().cloned()),
        snapshot: Snapshot {
            source: editor.document.text().to_owned(),
            baseline: Baseline::Unknown,
            original_path: path,
            selection: editor.document.selection(),
            live: editor.live,
            markdown: editor.is_markdown(),
            label: crate::projection::safe_text(&label)
                .chars()
                .take(1024)
                .collect(),
        },
    }
}
