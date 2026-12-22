//! Small, versioned preferences. Loading is read-only. An explicit choice
//! changes its own line of the file and nothing else in it.
use crate::{file_io::FileState, icons::IconSet, theme::Theme};
use pica::editing::Indent;
use std::{
    collections::BTreeMap,
    env, fs, io,
    ops::Range,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::Duration,
};

const NAME: &str = "settings.conf";
const LIMIT: usize = 16 * 1024;

pub struct Settings {
    folder: PathBuf,
    values: BTreeMap<String, String>,
    /// The lines of the file that make no sense, and why.
    pub mistakes: Vec<String>,
    writer: Option<Writer>,
    failed: (Sender<io::Error>, Receiver<io::Error>),
}

/// Writes choices down one after the other, so that nobody has to wait for
/// the disk after switching something.
struct Writer {
    choices: Sender<(String, String)>,
    thread: JoinHandle<()>,
}

pub fn directories() -> io::Result<(PathBuf, PathBuf)> {
    fn base(variable: &str, fallback: &str) -> io::Result<PathBuf> {
        if let Some(value) = env::var_os(variable).filter(|value| !value.is_empty()) {
            let path = PathBuf::from(value);
            if path.is_absolute() {
                return Ok(path);
            }
            return Err(io::Error::other(format!(
                "{variable} must be an absolute path"
            )));
        }
        env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|path| path.join(fallback))
            .ok_or_else(|| {
                io::Error::other("No home directory; preferences and recovery are unavailable")
            })
    }
    directories_under(
        &base("XDG_CONFIG_HOME", ".config")?,
        &base("XDG_STATE_HOME", ".local/state")?,
    )
}

fn directories_under(config: &Path, state: &Path) -> io::Result<(PathBuf, PathBuf)> {
    Ok((app_directory(config)?, app_directory(state)?))
}

/// The `pica` root, existing or not; nothing is created, migrated, or
/// deleted. Directories of earlier product names are left alone. It may be a
/// link to a folder kept somewhere else. Anything but a folder is an error
/// rather than a silent split.
fn app_directory(base: &Path) -> io::Result<PathBuf> {
    let path = base.join("pica");
    match fs::metadata(&path) {
        Ok(metadata) if metadata.is_dir() => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound && !path.is_symlink() => Ok(path),
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Err(io::Error::other(format!(
            "Settings and unsaved text cannot be kept: {} is not a folder",
            path.display()
        ))),
    }
}

/// The key and the value of a line, or `None` if it is not a setting.
fn setting(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    let (key, value) = (key.trim(), value.trim());
    let plain = !key.chars().chain(value.chars()).any(char::is_control);
    (plain && !key.is_empty() && !key.starts_with('#')).then_some((key, value))
}

/// What `text` sets, the later line winning, and what is wrong with it.
fn parse(text: &str) -> io::Result<(BTreeMap<String, String>, Vec<String>)> {
    let (mut values, mut mistakes) = (BTreeMap::new(), vec![]);
    for (index, line) in text.lines().enumerate() {
        if let Some((key, value)) = setting(line) {
            values.insert(key.to_owned(), value.to_owned());
        } else if !line.trim().is_empty() && !line.trim().starts_with('#') {
            mistakes.push(format!("line {}: expected KEY = VALUE", index + 1));
        }
    }
    if values.get("version").is_some_and(|value| value != "1") {
        return Err(io::Error::other("It was written for a newer pica"));
    }
    Ok((values, mistakes))
}

/// Set `key` to `value` in `text`, and leave every other byte as it is.
fn set(text: &mut String, key: &str, value: &str) {
    let mut place: Option<Range<usize>> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        if let Some((_, old)) = setting(line).filter(|(name, _)| *name == key) {
            let equals = line.find('=').unwrap_or(0) + 1;
            let from = start + equals + line[equals..].find(old).unwrap_or(0);
            place = Some(from..from + old.len());
        }
        start += line.len();
    }
    if let Some(place) = place {
        return text.replace_range(place, value);
    }
    let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push_str(ending);
    }
    text.push_str(&format!("{key}={value}{ending}"));
}

/// Write `choices` into the file as it is now, whoever changed it since. It is
/// saved like any document: through links, with its permissions, and never
/// over a change made at the same moment.
fn write(folder: &Path, choices: &[(String, String)]) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(folder)?;
    let _lock = lock(folder)?;
    let (mut text, mut file) = FileState::open_bounded(folder.join(NAME), LIMIT)?;
    parse(&text)?;
    if text.is_empty() {
        text.push_str("version=1\n");
    }
    for (key, value) in choices {
        set(&mut text, key, value);
    }
    if text.len() > LIMIT {
        return Err(io::Error::other("settings.conf would be too large"));
    }
    file.save(&text)
}

impl Settings {
    pub fn load(folder: &Path) -> io::Result<Self> {
        let (text, _) = FileState::open_bounded(folder.join(NAME), LIMIT)?;
        let (values, mistakes) = parse(&text)?;
        Ok(Self {
            folder: folder.to_owned(),
            values,
            mistakes,
            writer: None,
            failed: mpsc::channel(),
        })
    }

    /// Why a choice could not be written down, once for each time.
    pub fn failure(&self) -> Option<io::Error> {
        self.failed.1.try_recv().ok()
    }

    /// Wait until every choice is written down.
    pub fn finish(&mut self) {
        if let Some(Writer { choices, thread }) = self.writer.take() {
            drop(choices);
            let _ = thread.join();
        }
    }

    fn save(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_owned(), value.to_owned());
        let choice = (key.to_owned(), value.to_owned());
        if self.writer.is_none() {
            self.writer = Writer::start(self.folder.clone(), self.failed.0.clone()).ok();
        }
        if let Some(writer) = &self.writer {
            let _ = writer.choices.send(choice);
        } else if let Err(error) = write(&self.folder, &[choice]) {
            let _ = self.failed.0.send(error);
        }
    }

    pub fn theme(&self) -> Option<Theme> {
        self.values
            .get("theme")
            .and_then(|value| Theme::from_name(value))
    }
    pub fn unknown_theme(&self) -> Option<&str> {
        self.values
            .get("theme")
            .filter(|_| self.theme().is_none())
            .map(String::as_str)
    }
    pub fn sidebar(&self) -> Option<bool> {
        match self.values.get("sidebar").map(String::as_str) {
            Some("show") => Some(true),
            Some("hide") => Some(false),
            _ => None,
        }
    }
    /// The remembered Markdown view: `Some(false)` opens Markdown as source.
    pub fn markdown_live(&self) -> Option<bool> {
        match self.values.get("markdown-view").map(String::as_str) {
            Some("live") => Some(true),
            Some("source") => Some(false),
            _ => None,
        }
    }
    pub fn save_markdown_live(&mut self, live: bool) {
        self.save("markdown-view", if live { "live" } else { "source" });
    }
    /// Indent guides in code and source views; off unless chosen.
    pub fn guides(&self) -> bool {
        self.values.get("guides").is_some_and(|value| value == "on")
    }
    pub fn save_guides(&mut self, on: bool) {
        self.save("guides", if on { "on" } else { "off" });
    }
    /// Word wrap in code, plain text and Markdown source; on unless
    /// switched off.
    pub fn wrap(&self) -> bool {
        self.values.get("wrap").is_none_or(|value| value != "off")
    }
    pub fn save_wrap(&mut self, on: bool) {
        self.save("wrap", if on { "on" } else { "off" });
    }
    /// The indentation chosen for every file; `None` follows each file.
    pub fn indent(&self) -> Option<Indent> {
        match self.values.get("indent").map(String::as_str)? {
            "tabs" => Some(Indent::Tabs),
            width => width
                .parse()
                .ok()
                .filter(|width| (1..=8).contains(width))
                .map(Indent::Spaces),
        }
    }
    pub fn save_indent(&mut self, indent: Option<Indent>) {
        let value = match indent {
            None => "auto".to_owned(),
            Some(Indent::Tabs) => "tabs".to_owned(),
            Some(Indent::Spaces(width)) => width.to_string(),
        };
        self.save("indent", &value);
    }
    /// The columns a tab character spans, from one to eight; four unless
    /// chosen.
    pub fn tab_width(&self) -> Option<usize> {
        self.values
            .get("tab-width")?
            .parse()
            .ok()
            .filter(|width| (1..=8).contains(width))
    }
    pub fn save_tab_width(&mut self, width: usize) {
        self.save("tab-width", &width.to_string());
    }
    /// Whether Find matches letter case; it ignores case unless chosen.
    pub fn find_match_case(&self) -> bool {
        self.values
            .get("find-case")
            .is_some_and(|value| value == "match")
    }
    pub fn save_find_match_case(&mut self, on: bool) {
        self.save("find-case", if on { "match" } else { "ignore" });
    }
    /// Whether `pica` on its own opens the picker; unless `start = blank`.
    pub fn starts_with_picker(&self) -> bool {
        self.values
            .get("start")
            .is_none_or(|value| value != "blank")
    }
    pub fn save_starts_with_picker(&mut self, on: bool) {
        self.save("start", if on { "picker" } else { "blank" });
    }
    pub fn icons(&self) -> Option<IconSet> {
        self.values
            .get("icons")
            .and_then(|value| IconSet::from_name(value))
    }
    pub fn save_icons(&mut self, icons: IconSet) {
        self.save("icons", icons.name());
    }
    pub fn save_theme(&mut self, theme: Theme) {
        self.save("theme", theme.id());
    }
    pub fn save_sidebar(&mut self, preference: Option<bool>) {
        self.save(
            "sidebar",
            match preference {
                Some(true) => "show",
                Some(false) => "hide",
                None => "auto",
            },
        );
    }
}

impl Writer {
    fn start(folder: PathBuf, failed: Sender<io::Error>) -> io::Result<Self> {
        let (choices, waiting) = mpsc::channel();
        let thread = thread::Builder::new().spawn(move || {
            while let Ok(choice) = waiting.recv() {
                let mut choices = vec![choice];
                choices.extend(waiting.try_iter());
                if let Err(error) = write(&folder, &choices) {
                    let _ = failed.send(error);
                }
            }
        })?;
        Ok(Self { choices, thread })
    }
}

/// Held until dropped. It is a file of its own, because saving replaces the
/// one with the settings.
fn lock(directory: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(directory.join("settings.lock"))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("settings.lock is not a regular file"));
    }
    for _ in 0..100 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    Err(io::Error::other("Another pica is saving its settings"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn earlier_product_directories_are_ignored_and_left_untouched() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        let state = directory.path().join("state");
        for name in ["eymi", "marklane"] {
            fs::create_dir_all(config.join(name)).unwrap();
            fs::create_dir_all(state.join(name).join("recovery")).unwrap();
            fs::write(
                config.join(name).join("settings.conf"),
                "version=1\ntheme=nord\n",
            )
            .unwrap();
        }
        let (chosen_config, chosen_state) = directories_under(&config, &state).unwrap();
        assert_eq!(
            (chosen_config.clone(), chosen_state),
            (config.join("pica"), state.join("pica"))
        );
        assert_eq!(Settings::load(&chosen_config).unwrap().theme(), None);
        for name in ["eymi", "marklane"] {
            assert_eq!(
                fs::read_to_string(config.join(name).join("settings.conf")).unwrap(),
                "version=1\ntheme=nord\n"
            );
        }
        assert!(!config.join("pica").exists());
    }

    #[test]
    fn a_root_is_a_folder_or_a_link_to_one_and_nothing_else() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path();
        fs::write(base.join("pica"), "keep file").unwrap();
        assert!(app_directory(base).is_err());
        assert_eq!(fs::read_to_string(base.join("pica")).unwrap(), "keep file");
        assert!(app_directory(&base.join("pica/child")).is_err());
        fs::remove_file(base.join("pica")).unwrap();
        #[cfg(unix)]
        {
            let target = base.join("target");
            std::os::unix::fs::symlink(&target, base.join("pica")).unwrap();
            assert!(app_directory(base).is_err(), "a link to nothing");
            assert!(!target.exists());
            fs::create_dir(&target).unwrap();
            assert_eq!(app_directory(base).unwrap(), base.join("pica"));
            assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        }
    }

    #[test]
    fn absent_roots_select_pica_without_creating_directories() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        let state = directory.path().join("state");
        assert_eq!(
            directories_under(&config, &state).unwrap(),
            (config.join("pica"), state.join("pica"))
        );
        assert!(!config.exists());
        assert!(!state.exists());
    }

    #[test]
    fn explicit_choices_persist_without_touching_unknown_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        fs::write(&path, "version=1\nfuture=keep\n").unwrap();
        let mut settings = Settings::load(dir.path()).unwrap();
        settings.save_theme(Theme::Light);
        settings.save_sidebar(Some(false));
        assert_eq!(settings.markdown_live(), None);
        settings.save_markdown_live(false);
        assert!(!settings.guides());
        settings.save_guides(true);
        assert!(settings.wrap(), "lines wrap unless switched off");
        settings.save_wrap(false);
        settings.save_icons(IconSet::Nerd);
        assert_eq!(settings.indent(), None);
        assert!(!settings.find_match_case());
        settings.save_find_match_case(true);
        assert_eq!(settings.tab_width(), None);
        settings.save_tab_width(8);
        settings.save_indent(Some(Indent::Spaces(2)));
        settings.finish();
        let loaded = Settings::load(dir.path()).unwrap();
        assert_eq!(loaded.indent(), Some(Indent::Spaces(2)));
        assert!(loaded.find_match_case());
        assert_eq!(loaded.tab_width(), Some(8));
        assert_eq!(loaded.theme(), Some(Theme::Light));
        assert_eq!(loaded.sidebar(), Some(false));
        assert_eq!(loaded.markdown_live(), Some(false));
        assert!(!loaded.wrap());
        assert!(loaded.guides());
        assert_eq!(loaded.icons(), Some(IconSet::Nerd));
        assert!(fs::read_to_string(path).unwrap().contains("future=keep"));
    }
    #[test]
    fn indentation_is_tabs_a_width_or_each_files_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        for (saved, expected) in [
            ("tabs", Some(Indent::Tabs)),
            ("1", Some(Indent::Spaces(1))),
            ("8", Some(Indent::Spaces(8))),
            ("auto", None),
            ("0", None),
            ("9", None),
            ("wide", None),
        ] {
            fs::write(&path, format!("version=1\nindent={saved}\n")).unwrap();
            assert_eq!(Settings::load(dir.path()).unwrap().indent(), expected);
        }
        for (saved, expected) in [
            ("2", Some(2)),
            ("8", Some(8)),
            ("0", None),
            ("9", None),
            ("x", None),
        ] {
            fs::write(&path, format!("version=1\ntab-width={saved}\n")).unwrap();
            assert_eq!(Settings::load(dir.path()).unwrap().tab_width(), expected);
        }
        let mut settings = Settings::load(dir.path()).unwrap();
        for (indent, saved) in [
            (Some(Indent::Tabs), "indent=tabs\n"),
            (Some(Indent::Spaces(4)), "indent=4\n"),
            (None, "indent=auto\n"),
        ] {
            settings.save_indent(indent);
            settings.finish();
            assert!(fs::read_to_string(&path).unwrap().contains(saved));
            assert_eq!(Settings::load(dir.path()).unwrap().indent(), indent);
        }
    }
    fn failure(settings: &mut Settings) -> Option<String> {
        settings.finish();
        settings
            .failure()
            .map(|error| crate::file_io::explain(&error))
    }

    #[test]
    fn a_choice_changes_its_own_line_and_no_other_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        for (before, after) in [
            ("", "version=1\nwrap=off\n"),
            (
                "# mine, theme = dark\n\n  start = blank  \nwrap =  on \n\n# wrap = on\nfuture=a=b",
                "# mine, theme = dark\n\n  start = blank  \nwrap =  off \n\n# wrap = on\nfuture=a=b",
            ),
            ("start=blank", "start=blank\nwrap=off\n"),
            ("a=1\r\nwrap=on\r\n", "a=1\r\nwrap=off\r\n"),
            ("a=1\r\nb=2", "a=1\r\nb=2\r\nwrap=off\r\n"),
            // The later line counts, for reading and for writing.
            ("wrap=off\nwrap=on\n", "wrap=off\nwrap=off\n"),
            ("wrap=\nx", "wrap=off\nx"),
            ("wrapwrap=wrap\n", "wrapwrap=wrap\nwrap=off\n"),
        ] {
            fs::write(&path, before).unwrap();
            let mut settings = Settings::load(dir.path()).unwrap();
            assert!(settings.wrap(), "{before:?}");
            settings.save_wrap(false);
            assert_eq!(failure(&mut settings), None);
            assert_eq!(fs::read_to_string(&path).unwrap(), after);
            assert!(!Settings::load(dir.path()).unwrap().wrap());
        }
    }

    #[test]
    fn copies_running_at_once_keep_each_others_choices() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("nested");
        let mut one = Settings::load(&folder).unwrap();
        let mut other = Settings::load(&folder).unwrap();
        assert!(!folder.exists(), "reading leaves no trace");
        one.save_theme(Theme::Dark);
        other.save_wrap(false);
        assert_eq!(failure(&mut one), None);
        assert_eq!(failure(&mut other), None);
        // An editor does not know about the lock.
        let path = folder.join(NAME);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("# by hand\n{text}")).unwrap();
        one.save_guides(true);
        assert_eq!(failure(&mut one), None);
        assert!(one.wrap(), "what is on screen stays as it is");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# by hand\nversion=1\n"), "{text}");
        let now = Settings::load(&folder).unwrap();
        assert_eq!(
            (now.theme(), now.wrap(), now.guides()),
            (Some(Theme::Dark), false, true)
        );
    }

    #[test]
    fn oversized_updates_and_concurrent_writers_leave_preferences_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        let large = format!("future={}\n", "x".repeat(LIMIT - 8));
        fs::write(&path, &large).unwrap();
        let mut settings = Settings::load(dir.path()).unwrap();
        settings.save_theme(Theme::Dark);
        assert!(failure(&mut settings).is_some());
        assert_eq!(fs::read_to_string(&path).unwrap(), large);
        fs::write(&path, "theme=dark\n").unwrap();
        let mut settings = Settings::load(dir.path()).unwrap();
        let _locked = lock(dir.path()).unwrap();
        settings.save_theme(Theme::Light);
        assert!(failure(&mut settings).unwrap().contains("Another pica"));
        assert_eq!(fs::read_to_string(path).unwrap(), "theme=dark\n");
    }

    #[cfg(unix)]
    #[test]
    fn explicitly_readonly_preferences_remain_readonly() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        fs::write(&path, "theme=dark\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        let mut settings = Settings::load(dir.path()).unwrap();
        settings.save_theme(Theme::Light);
        assert_eq!(
            failure(&mut settings).as_deref(),
            Some("The file is read-only")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "theme=dark\n");
        assert!(fs::metadata(path).unwrap().permissions().readonly());
    }

    #[test]
    fn files_that_are_not_for_this_pica_are_refused_and_retained() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        for bytes in [
            b"version=2\n".as_slice(),
            b"version=1\nversion=2\n",
            b"theme=\xff",
            b"theme=dark\0",
        ] {
            fs::write(&path, "").unwrap();
            let mut before = Settings::load(dir.path()).unwrap();
            fs::write(&path, bytes).unwrap();
            assert!(Settings::load(dir.path()).is_err());
            // Not even by a copy that started when it was fine.
            before.save_wrap(false);
            assert!(failure(&mut before).is_some());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn a_line_that_makes_no_sense_is_named_and_the_others_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        let text = "# fine\nwrap = off\nbad\n = 3\nguides = on\na\u{7}=1\n";
        fs::write(&path, text).unwrap();
        let mut settings = Settings::load(dir.path()).unwrap();
        assert_eq!(
            settings.mistakes,
            [3, 4, 6].map(|line| format!("line {line}: expected KEY = VALUE"))
        );
        assert!(!settings.wrap() && settings.guides());
        settings.save_wrap(true);
        assert_eq!(failure(&mut settings), None);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            text.replace("wrap = off", "wrap = on")
        );
    }

    /// As people have it who keep their settings in a repository.
    #[cfg(unix)]
    #[test]
    fn a_linked_settings_file_is_changed_where_it_is_and_stays_linked() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pica");
        fs::create_dir(&folder).unwrap();
        let target = dir.path().join("dotfiles.conf");
        std::os::unix::fs::symlink("../dotfiles.conf", folder.join(NAME)).unwrap();
        assert!(Settings::load(&folder).is_err(), "a link to nothing");
        assert!(!target.exists());
        fs::write(&target, "# mine\ntheme=light\n").unwrap();
        let mut settings = Settings::load(&folder).unwrap();
        assert_eq!(settings.theme(), Some(Theme::Light));
        settings.save_theme(Theme::Dark);
        assert_eq!(failure(&mut settings), None);
        assert!(folder.join(NAME).is_symlink());
        let expected = format!("# mine\ntheme={}\n", Theme::Dark.id());
        assert_eq!(fs::read_to_string(&target).unwrap(), expected);
    }
}
