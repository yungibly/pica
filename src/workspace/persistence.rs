//! Workspace policy for preferences and crash checkpoints. No original file is written here.
use super::{Tab, Workspace};
use crate::{
    recovery::{Baseline, Snapshot, Store},
    settings::Settings,
    theme::Theme,
};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(PartialEq, Eq)]
struct Stamp {
    revision: u64,
    path: Option<PathBuf>,
    live: bool,
}

impl Stamp {
    fn of(tab: &Tab) -> Self {
        Self {
            revision: tab.editor.document.revision(),
            path: tab.editor.path().map(Path::to_owned),
            live: tab.editor.live,
        }
    }
}

pub(super) struct Persistence {
    pub settings: Option<Settings>,
    pub store: Option<Store>,
    /// There is untitled text from a crash that nobody has been told about.
    pub news: bool,
    checkpoints: HashMap<usize, Stamp>,
    last_error: Option<String>,
}

impl Persistence {
    /// Checkpoint `tab` as it is now.
    pub fn keep(&mut self, tab: &Tab) -> io::Result<()> {
        let store = self
            .store
            .as_mut()
            .ok_or_else(|| io::Error::other("nothing is kept in this session"))?;
        store.checkpoint(tab.number as u64, &snapshot(tab))?;
        self.checkpoints.insert(tab.number, Stamp::of(tab));
        Ok(())
    }

    /// Drop the checkpoint of tab `number`: saved, undone or discarded.
    fn forget(&mut self, number: usize) -> io::Result<()> {
        if let Some(store) = &mut self.store {
            store.remove(number as u64)?;
        }
        self.checkpoints.remove(&number);
        Ok(())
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
                    warnings.push(format!(
                        "Unknown saved theme {name:?}; choose a theme with Ctrl+E"
                    ));
                }
                Some(settings)
            }
            Err(error) => {
                warnings.push(format!("Preferences unavailable: {error}"));
                None
            }
        };
        match read_keys(&config.join("keys.conf")) {
            Ok(Some(text)) => {
                let (bindings, problems) = super::bindings::Bindings::parse(&text);
                self.bindings = bindings;
                if let Some(first) = problems.first() {
                    let more = match problems.len() - 1 {
                        0 => String::new(),
                        more => format!(", and {more} more"),
                    };
                    warnings.push(format!("keys.conf {first}{more}"));
                }
            }
            Ok(None) => {}
            Err(error) => warnings.push(format!("Key bindings unavailable: {error}")),
        }
        self.enable_history(state);
        let mut news = false;
        let mut notice = None;
        let store = match Store::open(state.join("recovery")) {
            Ok(mut store) => {
                news = store.tidy().unwrap_or(false);
                Some(store)
            }
            Err(error) => {
                notice = Some(format!("Unsaved text will not survive a crash: {error}"));
                None
            }
        };
        self.persistence = Some(Persistence {
            settings,
            store,
            news,
            checkpoints: HashMap::new(),
            last_error: None,
        });
        if !warnings.is_empty() {
            self.editor_mut().set_message(warnings.join(" · "));
        } else if let Some(notice) = notice {
            self.editor_mut().inform(notice);
        }
    }

    pub(super) fn store(&mut self) -> Option<&mut Store> {
        self.persistence.as_mut()?.store.as_mut()
    }

    pub(super) fn persist_theme(&mut self, theme: Theme) {
        let result = self
            .persistence
            .as_mut()
            .and_then(|state| state.settings.as_mut())
            .map(|settings| settings.save_theme(theme));
        if let Some(Err(error)) = result {
            self.editor_mut().set_message(format!(
                "Theme applied for this session; could not save preferences: {error}"
            ));
        }
    }
    pub(super) fn persist_icons(&mut self) {
        let result = self
            .persistence
            .as_mut()
            .and_then(|state| state.settings.as_mut())
            .map(|settings| settings.save_icons(crate::icons::current()));
        if let Some(Err(error)) = result {
            self.editor_mut().set_message(format!(
                "Icons changed for this session; could not save preferences: {error}"
            ));
        }
    }
    /// Remember an explicit live/source switch for Markdown opened later.
    pub(super) fn persist_markdown_view(&mut self, live: bool) {
        self.markdown_live = live;
        let result = self
            .persistence
            .as_mut()
            .and_then(|state| state.settings.as_mut())
            .map(|settings| settings.save_markdown_live(live));
        if let Some(Err(error)) = result {
            self.editor_mut().set_message(format!(
                "View changed for this session; could not save preferences: {error}"
            ));
        }
    }
    pub(super) fn persist_find_case(&mut self) {
        let on = crate::search::match_case();
        let result = self
            .persistence
            .as_mut()
            .and_then(|state| state.settings.as_mut())
            .map(|settings| settings.save_find_match_case(on));
        if let Some(Err(error)) = result {
            self.editor_mut().set_message(format!(
                "Find changed for this session; could not save preferences: {error}"
            ));
        }
    }
    pub(super) fn persist_tab_width(&mut self) {
        let width = pica::editing::tab_width();
        let result = self
            .persistence
            .as_mut()
            .and_then(|state| state.settings.as_mut())
            .map(|settings| settings.save_tab_width(width));
        if let Some(Err(error)) = result {
            self.editor_mut().set_message(format!(
                "Tab width changed for this session; could not save preferences: {error}"
            ));
        }
    }
    pub(super) fn persist_indent(&mut self) {
        let indent = crate::app::indent_preference();
        let result = self
            .persistence
            .as_mut()
            .and_then(|state| state.settings.as_mut())
            .map(|settings| settings.save_indent(indent));
        if let Some(Err(error)) = result {
            self.editor_mut().set_message(format!(
                "Indentation changed for this session; could not save preferences: {error}"
            ));
        }
    }
    pub(super) fn persist_guides(&mut self) {
        let on = self.guides;
        let result = self
            .persistence
            .as_mut()
            .and_then(|state| state.settings.as_mut())
            .map(|settings| settings.save_guides(on));
        if let Some(Err(error)) = result {
            self.editor_mut().set_message(format!(
                "Guides changed for this session; could not save preferences: {error}"
            ));
        }
    }
    pub(super) fn persist_wrap(&mut self) {
        let on = self.wrap;
        let result = self
            .persistence
            .as_mut()
            .and_then(|state| state.settings.as_mut())
            .map(|settings| settings.save_wrap(on));
        if let Some(Err(error)) = result {
            self.editor_mut().set_message(format!(
                "Word wrap changed for this session; could not save preferences: {error}"
            ));
        }
    }
    pub(super) fn persist_sidebar(&mut self) {
        let preference = self.sidebar.preference;
        let result = self
            .persistence
            .as_mut()
            .and_then(|state| state.settings.as_mut())
            .map(|settings| settings.save_sidebar(preference));
        if let Some(Err(error)) = result {
            self.editor_mut().set_message(format!(
                "Sidebar changed for this session; could not save preferences: {error}"
            ));
        }
    }

    pub(super) fn clear_recovery(&mut self, number: usize) {
        if let Some(state) = &mut self.persistence
            && state.checkpoints.contains_key(&number)
            && let Err(error) = state.forget(number)
        {
            self.editor_mut()
                .inform(format!("Could not remove a kept copy: {error}"));
        }
    }

    pub fn tick(&mut self) -> bool {
        // An outline change that typing held back waits for a pause.
        let idle = self.sidebar.held && !self.typing();
        let idle = self.tick_picker() | idle;
        if self.last_tick.elapsed() < Duration::from_secs(1) {
            return idle;
        }
        self.last_tick = Instant::now();
        let mut changed = self.editor_mut().check_external_change() || idle;
        let Some(mut state) = self.persistence.take() else {
            return changed;
        };
        let mut errors = Vec::new();
        if state.store.is_some() {
            for tab in &self.tabs {
                if tab.editor.document.is_dirty()
                    && state.checkpoints.get(&tab.number) != Some(&Stamp::of(tab))
                    && let Err(error) = state.keep(tab)
                {
                    errors.push(format!("Could not keep a copy of your edits: {error}"));
                }
            }
            let remove: Vec<_> = state
                .checkpoints
                .keys()
                .copied()
                .filter(|number| {
                    !self
                        .tabs
                        .iter()
                        .any(|tab| tab.number == *number && tab.editor.document.is_dirty())
                })
                .collect();
            for number in remove {
                match state.forget(number) {
                    Ok(()) => {}
                    Err(error) => errors.push(format!("Could not remove a kept copy: {error}")),
                }
            }
        }
        let error = (!errors.is_empty()).then(|| errors.join(" · "));
        if error != state.last_error
            && let Some(error) = &error
        {
            self.editor_mut().inform(error);
            changed = true;
        }
        state.last_error = error;
        self.persistence = Some(state);
        // Also for a file opened by work in the background, with no event.
        changed | self.offer_kept()
    }

    pub fn finish_state(&mut self) -> io::Result<()> {
        if let Some(store) = self
            .persistence
            .as_mut()
            .and_then(|state| state.store.as_mut())
        {
            store.finish_clean()?;
        }
        Ok(())
    }

    /// The window closed with nobody left to ask. Unsaved edits to files are
    /// kept, because a dropped connection looks the same from here. Text that
    /// was never given a file goes, as it does on quitting.
    pub fn close_window(&mut self) -> io::Result<()> {
        let Some(mut state) = self.persistence.take() else {
            return Ok(());
        };
        let Some(store) = &mut state.store else {
            return Ok(());
        };
        // The terminal may end pica before a slow disk has answered.
        store.hurry();
        let mut result = Ok(());
        let mut kept = HashSet::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            if !tab.editor.document.is_dirty() || tab.editor.path().is_none() {
                continue;
            }
            kept.insert(tab.number);
            if state.checkpoints.get(&tab.number) != Some(&Stamp::of(tab))
                && let Err(error) = state.keep(tab)
            {
                result = Err(io::Error::new(
                    error.kind(),
                    format!(
                        "the last edits to {} were not kept: {error}",
                        self.name(index)
                    ),
                ));
            }
        }
        // What is left belongs to closed tabs and to text without a file.
        let gone: Vec<_> = state
            .checkpoints
            .keys()
            .copied()
            .filter(|number| !kept.contains(number))
            .collect();
        for number in gone {
            if let Err(error) = state.forget(number) {
                result = Err(error);
            }
        }
        if let Some(store) = &mut state.store {
            if kept.is_empty() {
                store.finish_clean()?;
            } else {
                store.settle()?;
            }
        }
        result
    }
}

fn snapshot(tab: &Tab) -> Snapshot {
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
    Snapshot {
        source: editor.document.text().to_owned(),
        baseline: match path {
            Some(_) => Baseline::of(editor.disk_text()),
            None => Baseline::Unknown,
        },
        original_path: path,
        selection: editor.document.selection(),
        live: editor.live,
        markdown: editor.is_markdown(),
        label: crate::projection::safe_text(&label)
            .chars()
            .take(1024)
            .collect(),
    }
}
