//! Saves the disk takes its time over.
use super::*;
use std::fs;

fn press(app: &mut App, key: char, modifiers: KeyModifiers) {
    app.handle_event(Event::Key(KeyEvent::new(KeyCode::Char(key), modifiers)));
}

/// A document whose file is there, with Ctrl+S pressed on a disk that has
/// yet to answer. Sending what `FileState::save` made of it is the answer.
struct Slow {
    _folder: tempfile::TempDir,
    path: PathBuf,
    app: App,
    disk: mpsc::Sender<(FileState, io::Result<()>)>,
}

impl Slow {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.md");
        fs::write(&path, "text").unwrap();
        let mut app = App::open(Some(path.clone())).unwrap();
        press(&mut app, 'a', KeyModifiers::NONE);
        let disk = Self::begin(&mut app);
        Self {
            _folder: folder,
            path,
            app,
            disk,
        }
    }

    fn begin(app: &mut App) -> mpsc::Sender<(FileState, io::Result<()>)> {
        let (disk, result) = mpsc::channel();
        app.document.break_undo_group();
        app.saving = Some(Saving {
            text: app.document.text().to_owned(),
            result,
            since: Instant::now(),
            told: false,
            again: None,
        });
        disk
    }

    /// The disk gets there, or cannot.
    fn answer(&mut self) {
        let mut file = self.app.file.clone().unwrap();
        let text = self.app.saving.as_ref().unwrap().text.clone();
        let result = file.save(&text);
        self.disk.send((file, result)).unwrap();
    }

    fn on_disk(&self) -> String {
        fs::read_to_string(&self.path).unwrap()
    }
}

#[test]
fn typing_goes_on_during_a_save_and_what_it_adds_stays_unsaved() {
    let mut slow = Slow::new();
    press(&mut slow.app, 'b', KeyModifiers::NONE);
    assert!(!slow.app.take_saved(Duration::ZERO));
    assert_eq!(slow.app.document.text(), "abtext");
    assert!(slow.app.document.is_dirty() && slow.app.message().is_empty());
    slow.answer();
    assert_eq!(slow.on_disk(), "atext");
    // The file is not taken for one that someone else changed.
    assert!(!slow.app.check_external_change());
    assert!(slow.app.take_saved(Duration::ZERO));
    assert_eq!(slow.app.message(), "Saved");
    assert!(slow.app.document.is_dirty());
    assert!(!slow.app.check_external_change());
    // Undoing what was typed since leads back to what is on disk.
    press(&mut slow.app, 'z', KeyModifiers::CONTROL);
    assert_eq!(slow.app.document.text(), "atext");
    assert!(!slow.app.document.is_dirty());
    // And the next save goes on top of this one.
    press(&mut slow.app, 'c', KeyModifiers::NONE);
    press(&mut slow.app, 's', KeyModifiers::CONTROL);
    assert_eq!(slow.on_disk(), slow.app.document.text());
    assert!(!slow.app.document.is_dirty() && !slow.app.is_saving());
}

#[test]
fn saving_again_during_a_save_saves_what_was_there_when_it_was_asked_for() {
    let mut slow = Slow::new();
    for letter in ['b', 'c'] {
        press(&mut slow.app, letter, KeyModifiers::NONE);
        press(&mut slow.app, 's', KeyModifiers::CONTROL);
    }
    press(&mut slow.app, 'd', KeyModifiers::NONE);
    slow.answer();
    assert_eq!(slow.on_disk(), "atext");
    slow.app.finish_saving();
    assert_eq!(slow.on_disk(), "abctext");
    assert_eq!(slow.app.document.text(), "abcdtext");
    assert!(slow.app.document.is_dirty(), "nobody asked to save the d");
}

#[test]
fn a_slow_save_that_fails_leaves_everything_unsaved_and_says_why() {
    let mut slow = Slow::new();
    slow.app.saving.as_mut().unwrap().since = Instant::now() - SLOW;
    assert!(slow.app.take_saved(Duration::ZERO));
    assert_eq!(slow.app.message(), "Saving");
    assert!(!slow.app.take_saved(Duration::ZERO), "said once");
    press(&mut slow.app, 'b', KeyModifiers::NONE);
    fs::write(&slow.path, "theirs").unwrap();
    slow.answer();
    assert!(slow.app.take_saved(Duration::ZERO));
    assert_eq!(
        slow.app.message(),
        "Not saved · The file changed on disk · Ctrl+E to save as"
    );
    assert!(slow.app.document.is_dirty() && slow.app.message_is_a_problem());
    assert_eq!(slow.on_disk(), "theirs");
    // A save that ends without an answer did not happen either.
    slow.app.dismiss_message();
    slow.disk = Slow::begin(&mut slow.app);
    drop(slow.disk);
    slow.app.finish_saving();
    assert!(slow.app.message().starts_with("Not saved"));
    assert!(slow.app.document.is_dirty());
}

/// What depends on whether the document is saved waits until that is known.
#[test]
fn leaving_reloading_and_save_as_wait_for_a_save_under_way() {
    let acts: [fn(&mut App); 3] = [
        |app| app.request_reload(),
        |app| app.start_save_as(false),
        |app| app.save(true),
    ];
    for act in acts {
        let mut slow = Slow::new();
        slow.answer();
        act(&mut slow.app);
        assert!(!slow.app.is_saving() && !slow.app.document.is_dirty());
        assert_eq!(slow.on_disk(), "atext");
        assert_ne!(slow.app.overlay, Overlay::Reload, "nothing to lose");
    }
}
