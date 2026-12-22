use super::*;
use pica::Selection;
use std::fs;

fn root(directory: &tempfile::TempDir) -> PathBuf {
    directory.path().join("state/recovery")
}

fn draft(file: Option<&str>, text: &str) -> Draft {
    Draft {
        snapshot: Snapshot {
            source: text.into(),
            original_path: file.map(PathBuf::from),
            selection: Selection::caret(0),
            live: true,
            markdown: true,
            label: "notes.md".into(),
            baseline: Baseline::Unknown,
        },
        disk: file.map(|_| None),
    }
}

/// What a later session would find. Everything that is running keeps its own.
fn left(root: &Path) -> Vec<String> {
    if !Store::has_sessions(root).unwrap() {
        return vec![];
    }
    let mut store = Store::open(root).unwrap();
    let mut texts: Vec<_> = store
        .find(|_| true)
        .into_iter()
        .map(|kept| kept.snapshot.source)
        .collect();
    texts.sort();
    store.finish_clean().unwrap();
    texts
}

fn take(keeper: &Keeper) -> Candidate {
    keeper.find(|_| true).recv().unwrap().remove(0)
}

/// Wait for the thread to get somewhere.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn nothing_the_editor_asks_for_waits_for_the_disk() {
    let directory = tempfile::tempdir().unwrap();
    let root = root(&directory);
    let mut crashed = Keeper::new(root.clone(), false);
    crashed.keep(1, draft(None, "from a crash"));
    crashed.keep(2, draft(None, "from the same crash"));
    drop(crashed);
    crashed = Keeper::new(root.clone(), true);
    let mut found = crashed.find(|_| true).recv().unwrap();
    let (kept, other) = (found.remove(0), found.remove(0));

    let keeper = crashed;
    // The disk hangs in the middle of something.
    let stuck = Arc::clone(&keeper.shared);
    let (release, released) = mpsc::channel::<()>();
    let (hung, hanging) = mpsc::channel();
    let disk = thread::spawn(move || {
        let _shelf = lock(&stuck.shelf);
        hung.send(()).unwrap();
        let _ = released.recv();
    });
    hanging.recv().unwrap();
    let (report, reports) = mpsc::channel();
    thread::spawn(move || {
        for letter in ["a", "ab", "abc"] {
            keeper.keep(1, draft(Some("/n"), letter));
        }
        assert!(keeper.is_behind());
        keeper.forget(2);
        keeper.discard(kept);
        keeper.seen(other);
        keeper.announced();
        let (news, found) = (keeper.tidy(), keeper.find(|_| true));
        assert!(news.try_recv().is_err() && found.try_recv().is_err());
        assert_eq!(keeper.outcomes().count(), 0);
        report.send(keeper).unwrap();
    });
    let keeper = reports
        .recv_timeout(Duration::from_secs(20))
        .expect("the editor was held up");
    release.send(()).unwrap();
    disk.join().unwrap();
    until("caught up", || !keeper.is_behind());
    assert_eq!(keeper.find(|_| true).recv().unwrap().len(), 1);
    drop(keeper);
    assert_eq!(left(&root).len(), 2);
}

#[test]
fn a_folder_is_there_only_while_something_is_kept() {
    let directory = tempfile::tempdir().unwrap();
    let root = root(&directory);
    let keeper = Keeper::new(root.clone(), true);
    assert!(!keeper.tidy().recv().unwrap().unwrap());
    assert!(keeper.find(|_| true).recv().unwrap().is_empty());
    assert!(!root.exists(), "opening and reading leave no trace");
    keeper.keep(1, draft(None, "text"));
    until("kept", || keeper.outcomes().count() == 1);
    assert!(Store::has_sessions(&root).unwrap());
    keeper.forget(1);
    until("tidied up", || !Store::has_sessions(&root).unwrap());
    // And again, with someone else's session beside it.
    let other = Keeper::new(root.clone(), false);
    other.keep(1, draft(None, "theirs"));
    keeper.keep(1, draft(None, "text"));
    keeper.quit().unwrap();
    drop(other);
    assert_eq!(left(&root), ["theirs"]);
}

#[test]
fn leaving_keeps_the_very_last_edits_or_nothing_wherever_the_thread_is() {
    for round in 0..60 {
        let directory = tempfile::tempdir().unwrap();
        let root = root(&directory);
        let before = Keeper::new(root.clone(), false);
        before.keep(1, draft(Some("/n"), "restored"));
        drop(before);
        let keeper = Keeper::new(root.clone(), true);
        let kept = take(&keeper);
        keeper.adopt(1, draft(Some("/n"), "restored"), kept);
        keeper.keep(2, draft(None, "scrap"));
        for text in ["typed", "typed more"] {
            keeper.keep(1, draft(Some("/n"), text));
        }
        thread::sleep(Duration::from_micros(round * 40));
        let ending = round % 4;
        match ending {
            0 => keeper.quit().unwrap(),
            1 => {
                let last = draft(Some("/n"), "the last word");
                keeper.close(vec![(1, "n".into(), last)]).unwrap();
            }
            2 => keeper.close(vec![]).unwrap(),
            _ => drop(keeper),
        }
        let expected: &[&str] = match ending {
            1 => &["the last word"],
            0 | 2 => &[],
            _ => &["scrap", "typed more"],
        };
        let mut found = left(&root);
        // After a crash the copy it was restored from may still be there.
        found.retain(|text| ending != 3 || text != "restored");
        assert_eq!(found, expected, "round {round}");
        assert!(ending == 3 || !root.exists() || ending == 1 || left(&root).is_empty());
    }
}

#[test]
fn a_folder_cleared_by_someone_else_is_made_again() {
    let directory = tempfile::tempdir().unwrap();
    let root = root(&directory);
    let keeper = Keeper::new(root.clone(), true);
    keeper.keep(1, draft(None, "one"));
    until("kept", || keeper.outcomes().count() == 1);
    fs::remove_dir_all(directory.path().join("state")).unwrap();
    keeper.keep(2, draft(None, "two"));
    let mut outcomes = vec![];
    until("kept again", || {
        outcomes.extend(keeper.outcomes());
        outcomes.len() == 2
    });
    assert!(matches!(outcomes[..], [Outcome::Lost, Outcome::Kept(2)]));
    // Cleared once more, with nothing to do but leave.
    fs::remove_dir_all(directory.path().join("state")).unwrap();
    keeper.forget(2);
    keeper.quit().unwrap();
}

#[test]
fn a_folder_that_cannot_be_used_is_a_problem_to_report_and_no_more() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("recovery");
    fs::write(&root, "not a folder").unwrap();
    let keeper = Keeper::new(root.clone(), true);
    assert!(keeper.tidy().recv().unwrap().is_err());
    assert!(keeper.find(|_| true).recv().unwrap().is_empty());
    keeper.keep(1, draft(None, "one"));
    let mut outcomes = vec![];
    until("refused", || {
        outcomes.extend(keeper.outcomes());
        outcomes.len() == 1
    });
    assert!(matches!(outcomes[..], [Outcome::NotKept(1, _)]));
    keeper.forget(1);
    keeper.quit().unwrap();
    assert_eq!(fs::read_to_string(root).unwrap(), "not a folder");
}
