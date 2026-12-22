use super::*;

const DAY: i64 = 24 * 60 * 60;
const NOW: i64 = 1_800_000_000;

fn weights(history: &History, now: i64) -> Vec<(String, f64)> {
    let mut found: Vec<_> = history
        .below(Path::new("/p"), now)
        .into_iter()
        .map(|(path, weight)| (path.display().to_string(), weight))
        .collect();
    found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    found
}

fn order(history: &History, now: i64) -> Vec<String> {
    weights(history, now)
        .into_iter()
        .map(|(path, _)| path)
        .collect()
}

#[test]
fn often_and_lately_outweigh_once_and_long_ago() {
    let mut history = History::default();
    for day in 0..5 {
        history.record(Path::new("/p/daily.rs"), NOW - day * DAY);
    }
    history.record(Path::new("/p/once.rs"), NOW - 60);
    history.record(Path::new("/p/month.rs"), NOW - 30 * DAY);
    history.record(Path::new("/elsewhere/x.rs"), NOW);
    assert_eq!(order(&history, NOW), ["daily.rs", "once.rs", "month.rs"]);
    // What was left alone long enough is forgotten.
    assert_eq!(order(&history, NOW + 90 * DAY), [""; 0]);
}

#[test]
fn opening_a_file_over_and_over_in_a_minute_is_one_visit() {
    let mut history = History::default();
    for second in 0..50 {
        history.record(Path::new("/p/a.rs"), NOW + second);
    }
    let weight = weights(&history, NOW + 50)[0].1;
    assert!((0.99..1.01).contains(&weight), "{weight}");
}

#[test]
fn it_lasts_from_one_run_to_the_next_and_only_the_owner_can_read_it() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("deep/pica");
    let mut history = History::open(state.clone());
    history.record(Path::new("/p/a b\tc\\d\n.rs"), NOW);
    history.record(Path::new("/p/é.rs"), NOW - DAY);
    let again = History::open(state.clone());
    assert_eq!(order(&again, NOW), ["a b\tc\\d\n.rs", "é.rs"]);
    #[cfg(unix)]
    {
        use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&state), 0o700);
        assert_eq!(mode(&state.join(NAME)), 0o600);
        assert_eq!(mode(&state.join(LOCK)), 0o600);
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/p/\xff\xfe.rs"));
        history.record(odd, NOW);
        let again = History::open(state);
        assert!(again.files.contains_key(odd));
    }
}

#[test]
fn without_a_folder_nothing_is_written() {
    let mut history = History::default();
    history.record(Path::new("/p/a.rs"), NOW);
    assert_eq!(order(&history, NOW), ["a.rs"]);
    assert!(history.unsaved.is_empty());
}

#[test]
fn files_git_hands_over_and_relative_paths_are_not_remembered() {
    let mut history = History::default();
    history.record(Path::new("/p/.git/COMMIT_EDITMSG"), NOW);
    history.record(Path::new("a.rs"), NOW);
    assert!(history.files.is_empty());
}

#[test]
fn two_copies_keep_each_others_news() {
    let dir = tempfile::tempdir().unwrap();
    let mut one = History::open(dir.path().to_owned());
    let mut two = History::open(dir.path().to_owned());
    one.record(Path::new("/p/one.rs"), NOW);
    two.record(Path::new("/p/two.rs"), NOW - DAY);
    one.record(Path::new("/p/three.rs"), NOW - 2 * DAY);
    let after = History::open(dir.path().to_owned());
    assert_eq!(order(&after, NOW), ["one.rs", "two.rs", "three.rs"]);
    // Many at once: every opening arrives, sooner or later.
    let threads: Vec<_> = (0..4)
        .map(|copy| {
            let directory = dir.path().to_owned();
            thread::spawn(move || {
                let mut history = History::open(directory);
                for index in 0..25 {
                    let path = format!("/p/{copy}-{index}.rs");
                    history.record(Path::new(&path), NOW);
                }
                // The lock may have been busy for the last ones.
                for _ in 0..200 {
                    if history.unsaved.is_empty() {
                        break;
                    }
                    history.record(Path::new("/p/one.rs"), NOW);
                }
                assert!(history.unsaved.is_empty());
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let after = History::open(dir.path().to_owned());
    assert_eq!(after.files.len(), 103);
}

#[test]
fn it_never_grows_past_its_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let mut files = String::from(HEADER);
    for index in 0..MAX_ENTRIES + 50 {
        files.push_str(&format!("\n{}\t1\t/p/{index}.rs", NOW - DAY));
    }
    fs::write(dir.path().join(NAME), files).unwrap();
    let mut history = History::open(dir.path().to_owned());
    assert_eq!(history.files.len(), MAX_ENTRIES);
    history.record(Path::new("/p/new.rs"), NOW);
    assert_eq!(history.files.len(), MAX_ENTRIES);
    assert_eq!(order(&history, NOW)[0], "new.rs");
    let huge = PathBuf::from(format!("/p/{}", "x".repeat(MAX_PATH)));
    history.record(&huge, NOW);
    assert!(
        !History::open(dir.path().to_owned())
            .files
            .contains_key(&huge)
    );
}

#[test]
fn damage_is_skipped_and_what_is_not_a_history_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    fs::write(
        &path,
        format!("{HEADER}\nx\ty\tz\n5\n{NOW}\tNaN\t/p/n\n{NOW}\t1\trelative\n{NOW}\t1\t/p/\\xzz\n{NOW}\t2\t/p/ok.rs\n"),
    )
    .unwrap();
    let mut history = History::open(dir.path().to_owned());
    assert_eq!(order(&history, NOW), ["ok.rs"]);
    history.record(Path::new("/p/more.rs"), NOW);
    assert_eq!(History::open(dir.path().to_owned()).files.len(), 2);
    for other in ["pica opened files 2\n5\t5\t/p/a\n", "hello"] {
        fs::write(&path, other).unwrap();
        let mut history = History::open(dir.path().to_owned());
        assert!(history.files.is_empty());
        history.record(Path::new("/p/a.rs"), NOW);
        assert_eq!(order(&history, NOW), ["a.rs"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), other);
    }
    // Cut short by a full disk, it starts over.
    fs::write(&path, "").unwrap();
    History::open(dir.path().to_owned()).record(Path::new("/p/a.rs"), NOW);
    assert_eq!(History::open(dir.path().to_owned()).files.len(), 1);
    #[cfg(unix)]
    {
        let target = dir.path().join("target");
        fs::write(&target, "mine").unwrap();
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        History::open(dir.path().to_owned()).record(Path::new("/p/a.rs"), NOW);
        assert_eq!(fs::read_to_string(&target).unwrap(), "mine");
    }
}
