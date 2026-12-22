use super::*;
use std::process::Command;

const NOW: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

/// Files last written this many milliseconds before now.
fn files(ages: &[(&str, i64)]) -> Vec<File> {
    ages.iter()
        .map(|(path, age)| File::new(Path::new(path), NOW - age))
        .collect()
}

fn names<'a>(files: &'a [File], moves: &[(String, Moves)]) -> Vec<&'a str> {
    changed(files, moves, NOW)
        .into_iter()
        .map(|index| files[index as usize].path.as_ref())
        .collect()
}

fn log(lines: &[(&str, &str, i64, &str)]) -> Vec<(String, Moves)> {
    let id = |c: &str| c.repeat(40);
    let text: String = lines
        .iter()
        .map(|(old, new, ago, what)| {
            let at = (NOW - ago) / 1000;
            let (old, new) = (id(old), id(new));
            format!("{old} {new} A Name <a@example.com> {at} -0500\t{what}\n")
        })
        .collect();
    vec![(String::new(), parse(&text))]
}

#[test]
fn edits_are_changes_newest_first_and_old_or_future_files_are_not() {
    let files = files(&[
        ("old.rs", 48 * 60 * MINUTE),
        ("b.rs", 6 * MINUTE),
        ("a.rs", 2 * MINUTE),
        ("yesterday.rs", 23 * 60 * MINUTE),
        ("future.rs", -60 * MINUTE),
        ("unknown.rs", NOW),
    ]);
    assert_eq!(names(&files, &[]), ["a.rs", "b.rs", "yesterday.rs"]);
}

#[test]
fn a_fresh_clone_has_no_changes_until_somebody_makes_one() {
    // The clone was logged ten minutes ago; writing its files took a while.
    let mut ages: Vec<(String, i64)> = (0..6)
        .map(|index| (format!("src/{index}.rs"), 10 * MINUTE - index * 400))
        .collect();
    let clone = log(&[("0", "a", 10 * MINUTE, "clone: from https://example.com/x")]);
    let build = |ages: &[(String, i64)]| {
        let ages: Vec<_> = ages
            .iter()
            .map(|(path, age)| (path.as_str(), *age))
            .collect();
        super::tests::files(&ages)
    };
    assert!(names(&build(&ages), &clone).is_empty());
    ages[2].1 = 3 * MINUTE;
    assert_eq!(names(&build(&ages), &clone), ["src/2.rs"]);
    // A new worktree logs its birth without a word.
    let worktree = log(&[("0", "a", 10 * MINUTE, "")]);
    assert_eq!(names(&build(&ages), &worktree), ["src/2.rs"]);
    // The first commit of a new repository writes no files.
    let first = log(&[("0", "a", 10 * MINUTE, "commit (initial): Begin")]);
    let few = super::tests::files(&[("a.rs", 10 * MINUTE), ("b.rs", 30 * MINUTE)]);
    assert_eq!(names(&few, &first), ["a.rs", "b.rs"]);
}

#[test]
fn switching_branches_changes_nothing_but_edits_before_and_after_count() {
    let files = files(&[
        ("before.rs", 9 * MINUTE),
        ("switched/a.rs", 5 * MINUTE + 700),
        ("switched/b.rs", 5 * MINUTE + 300),
        ("switched/c.rs", 5 * MINUTE),
        ("after.rs", MINUTE),
        ("other.rs", 99 * 60 * MINUTE),
    ]);
    let switch = log(&[("a", "b", 5 * MINUTE, "checkout: moving from main to other")]);
    assert_eq!(names(&files, &switch), ["after.rs", "before.rs"]);
    // To a new branch at the same commit, no file was written by Git.
    let named = log(&[("a", "a", 5 * MINUTE, "checkout: moving from main to new")]);
    assert_eq!(names(&files, &named).len(), 5);
    // A few files that came with a pull are changes somebody made, and a
    // commit writes none.
    for what in [
        "pull: Fast-forward",
        "merge x: Fast-forward",
        "commit: Work",
    ] {
        let pulled = log(&[("a", "b", 5 * MINUTE, what)]);
        assert_eq!(names(&files, &pulled).len(), 5, "{what}");
    }
}

#[test]
fn a_move_in_one_repository_says_nothing_about_its_neighbors() {
    let files = files(&[
        ("one/a.rs", 5 * MINUTE),
        ("two/a.rs", 5 * MINUTE + 1),
        ("one-more/a.rs", 5 * MINUTE + 2),
    ]);
    let mut moves = log(&[("a", "b", 5 * MINUTE, "checkout: moving from x to y")]);
    moves[0].0 = "one/".into();
    assert_eq!(names(&files, &moves), ["two/a.rs", "one-more/a.rs"]);
}

#[test]
fn dot_files_count_only_in_a_repository() {
    let files = files(&[
        (".history", MINUTE),
        ("notes.md", 2 * MINUTE),
        ("work/.github/ci.yml", 3 * MINUTE),
    ]);
    assert_eq!(names(&files, &[]), ["notes.md"]);
    let work = vec![("work/".to_owned(), Moves(vec![]))];
    assert_eq!(names(&files, &work), ["notes.md", "work/.github/ci.yml"]);
}

#[test]
fn many_files_written_at_once_are_a_programs_doing() {
    // No repository at all: an archive unpacked an hour ago, then one edit.
    let mut ages: Vec<(String, i64)> = (0..200)
        .map(|index| (format!("{index}.txt"), 60 * MINUTE - index))
        .collect();
    ages.push(("edited.txt".into(), 2 * MINUTE));
    let ages: Vec<_> = ages
        .iter()
        .map(|(path, age)| (path.as_str(), *age))
        .collect();
    assert_eq!(names(&files(&ages), &[]), ["edited.txt"]);
    // A handful is still a handful, and most of a small folder is a copy.
    let burst: Vec<(String, i64)> = (0..5).map(|i| (format!("{i}.rs"), MINUTE + i)).collect();
    let burst: Vec<_> = burst
        .iter()
        .map(|(path, age)| (path.as_str(), *age))
        .collect();
    assert!(names(&files(&burst), &[]).is_empty());
    let mut among = burst.clone();
    let others: Vec<String> = (0..20).map(|index| format!("old{index}")).collect();
    among.extend(others.iter().map(|name| (name.as_str(), NOW)));
    assert_eq!(names(&files(&among), &[]).len(), 5);
}

#[test]
fn several_agents_writing_all_the_time_are_not_a_program() {
    // Thirty files in fifteen seconds, never a whole second apart.
    let mut ages: Vec<(String, i64)> = (0..30)
        .map(|index| (format!("work{index}.rs"), index * 500))
        .collect();
    ages.extend((0..40).map(|index| (format!("old{index}.rs"), NOW)));
    let shown = |ages: &[(String, i64)]| {
        let ages: Vec<_> = ages
            .iter()
            .map(|(path, age)| (path.as_str(), *age))
            .collect();
        let files = files(&ages);
        let names = names(&files, &[]).into_iter().map(str::to_owned);
        names.collect::<Vec<_>>()
    };
    let changed = shown(&ages);
    assert_eq!(changed.len(), 30);
    assert_eq!(changed[..2], ["work0.rs", "work1.rs"]);
    // A formatter in the middle of it hides what it wrote, and little else.
    ages.extend((0..50).map(|index| (format!("format{index}.rs"), 7_250 + index)));
    let changed = shown(&ages);
    assert!(!changed.iter().any(|name| name.starts_with("format")));
    assert!((15..30).contains(&changed.len()), "{changed:?}");
    assert_eq!(changed[0], "work0.rs");
}

#[test]
fn git_accounts_only_for_the_files_it_wrote_among_others() {
    // Forty files in two seconds are Git's. Around them, agents write one
    // every 600 ms, for twenty seconds.
    let build = |git: Range<i64>, agents: Range<i64>| {
        let git = git.step_by(50).map(|age| (format!("git{age}.rs"), age));
        let agents = agents.step_by(600);
        let agents = agents.map(|age| (format!("agent{age}.rs"), age));
        let old = (0..80).map(|index| (format!("old{index}.rs"), NOW));
        let ages: Vec<(String, i64)> = git.chain(agents).chain(old).collect();
        let ages: Vec<_> = ages
            .iter()
            .map(|(path, age)| (path.as_str(), *age))
            .collect();
        super::tests::files(&ages)
    };
    let of = |names: &[&str], who: &str| names.iter().filter(|name| name.starts_with(who)).count();
    // They start as soon as a clone is there.
    let clone = log(&[("0", "a", MINUTE, "clone: from https://example.com/x")]);
    let after = build(MINUTE - 2000..MINUTE, MINUTE - 22_600..MINUTE - 2000);
    let changed = names(&after, &clone);
    assert_eq!(of(&changed, "git"), 0);
    assert!(of(&changed, "agent") >= 28, "{changed:?}");
    // They were at it until somebody switched branches.
    let switch = log(&[("a", "b", MINUTE, "checkout: moving from main to other")]);
    let before = build(MINUTE..MINUTE + 2000, MINUTE + 2400..MINUTE + 23_000);
    let changed = names(&before, &switch);
    assert_eq!(of(&changed, "git"), 0);
    assert!(of(&changed, "agent") >= 28, "{changed:?}");
}

#[test]
fn a_damaged_log_is_read_as_far_as_it_makes_sense() {
    let good = format!(
        "{} {} N <e> 1700000000 +0000\tcheckout: moving from a to b",
        "a".repeat(40),
        "b".repeat(40)
    );
    let text = format!("9f <e> 17 +0000\tclone: x\n\n\0\0\n{good}\nabc\n");
    assert_eq!(
        parse(&text).0,
        [Move {
            at: 1_700_000_000_000,
            files_follow: false
        }]
    );
    // A time past what a clock can say is no time.
    assert!(
        parse(&good.replace("1700000000", &i64::MAX.to_string()))
            .0
            .is_empty()
    );
    assert!(parse("").0.is_empty());
}

#[test]
fn ages_are_short() {
    for (age, text) in [
        (-5, "now"),
        (59_000, "now"),
        (MINUTE, "1m"),
        (59 * MINUTE, "59m"),
        (60 * MINUTE, "1h"),
        (23 * 60 * MINUTE, "23h"),
    ] {
        assert_eq!(ago(age), text);
    }
}

/// Git itself, where it is installed: a clone, a branch switch, a worktree
/// and an edit, told apart by what is on disk.
#[test]
fn real_clones_and_branch_switches_are_told_from_edits() {
    let dir = tempfile::tempdir().unwrap();
    let git = |folder: &Path, args: &[&str]| {
        let output = Command::new("git")
            .current_dir(folder)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()?;
        assert!(output.status.success(), "{args:?}: {output:?}");
        Ok::<_, std::io::Error>(())
    };
    let origin = dir.path().join("origin");
    fs::create_dir(&origin).unwrap();
    if git(&origin, &["init", "-q"]).is_err() {
        return;
    }
    for index in 0..9 {
        fs::write(origin.join(format!("{index}.md")), "one\n").unwrap();
    }
    git(&origin, &["add", "."]).unwrap();
    git(&origin, &["commit", "-qm", "one"]).unwrap();
    git(&origin, &["checkout", "-qb", "side"]).unwrap();
    for index in 0..3 {
        fs::write(origin.join(format!("{index}.md")), "two\n").unwrap();
    }
    git(&origin, &["commit", "-qam", "two"]).unwrap();
    git(&origin, &["checkout", "-q", "main"]).unwrap();
    let clone = dir.path().join("clone");
    git(dir.path(), &["clone", "-q", "origin", "clone"]).unwrap();
    let changed_in = |folder: &Path| -> Vec<String> {
        let files: Vec<File> = fs::read_dir(folder)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| entry.file_type().unwrap().is_file())
            .filter(|entry| entry.file_name() != ".git")
            .map(|entry| {
                let modified = crate::picker::index::modified(&entry.metadata().unwrap());
                File::new(Path::new(&entry.file_name()), modified)
            })
            .collect();
        let moves = vec![(String::new(), read_moves(folder).unwrap())];
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        changed(&files, &moves, now)
            .into_iter()
            .map(|index| files[index as usize].path.to_string())
            .collect()
    };
    assert_eq!(changed_in(&clone), [""; 0]);
    // Past the second Git noted, and past the run of files it wrote.
    let pause = || std::thread::sleep(std::time::Duration::from_millis(2100));
    pause();
    fs::write(clone.join("5.md"), "edited\n").unwrap();
    assert_eq!(changed_in(&clone), ["5.md"]);
    pause();
    git(&clone, &["checkout", "-q", "side"]).unwrap();
    assert_eq!(changed_in(&clone), ["5.md"]);
    git(&clone, &["worktree", "add", "-q", "../tree", "origin/main"]).unwrap();
    let tree = dir.path().join("tree");
    assert_eq!(changed_in(&tree), [""; 0]);
    assert_eq!(
        fs::canonicalize(common_directory(&tree).unwrap()).unwrap(),
        fs::canonicalize(clone.join(".git")).unwrap()
    );
}
