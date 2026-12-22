use super::*;
use std::time::Duration;

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn walk(root: &Path, limit: usize, favorites: &[&str]) -> (Vec<File>, bool) {
    let favorites = favorites.iter().map(PathBuf::from).collect();
    let walk = Walk::bounded(root.to_owned(), favorites, limit);
    assert!(walk.wait(Duration::from_secs(20)));
    assert!(walk.finished());
    (walk.take().files, walk.cut())
}

fn listed(root: &Path) -> Vec<String> {
    let mut found: Vec<_> = walk(root, MAX_FILES, &[])
        .0
        .into_iter()
        .map(|file| file.path.to_string())
        .collect();
    found.sort();
    found
}

#[test]
fn every_text_file_at_any_depth_is_listed_and_git_and_binaries_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for path in [
        "README.md",
        "Makefile",
        "LICENSE",
        "src/a/b/c/d/deep.rs",
        ".github/workflows/ci.yml",
        ".env",
        "odd.weird",
        "empty.unknown",
    ] {
        put(
            root,
            path,
            if path.starts_with("empty") {
                ""
            } else {
                "text é\n"
            },
        );
    }
    put(root, ".git/config", "x");
    put(root, ".git/objects/aa/bb", "x");
    put(root, "node_modules/x/index.js", "x");
    put(root, "photo.PNG", "not really");
    fs::write(root.join("program"), b"\x7fELF\0\0\0").unwrap();
    fs::write(root.join("data.weird2"), b"ab\xff\xfecd").unwrap();
    assert_eq!(
        listed(root),
        [
            ".env",
            ".github/workflows/ci.yml",
            "LICENSE",
            "Makefile",
            "README.md",
            "empty.unknown",
            "odd.weird",
            "src/a/b/c/d/deep.rs",
        ]
    );
    let (files, cut) = walk(root, MAX_FILES, &[]);
    assert!(!cut);
    let deep = files.iter().find(|file| file.name() == "deep.rs").unwrap();
    assert_eq!(
        (&deep.path[..deep.name as usize], deep.depth, deep.hidden),
        ("src/a/b/c/d/", 5, false)
    );
    assert_eq!(deep.relative(), Path::new("src/a/b/c/d/deep.rs"));
    let on_disk = modified(&fs::metadata(root.join("README.md")).unwrap());
    let readme = files
        .iter()
        .find(|file| file.name() == "README.md")
        .unwrap();
    assert_eq!((readme.name, readme.depth), (0, 0));
    assert_eq!(readme.modified, on_disk);
    assert!(
        files
            .iter()
            .find(|file| file.name() == "ci.yml")
            .unwrap()
            .hidden
    );
}

#[test]
fn ignore_files_are_honored_as_git_honors_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join(".git")).unwrap();
    put(root, ".git/info/exclude", "excluded.txt\n");
    put(root, ".gitignore", "/target/\n*.log\n!keep.log\nlocal/\n");
    put(root, "sub/.gitignore", "only-here.txt\n!noisy.log\n");
    put(root, ".ignore", "hushed/\n");
    for path in [
        "a.txt",
        "target/debug/out.txt",
        "sub/target/kept.txt",
        "x.log",
        "keep.log",
        "sub/noisy.log",
        "sub/other/y.log",
        "sub/only-here.txt",
        "only-here.txt",
        "deep/local/z.txt",
        "excluded.txt",
        "deep/excluded.txt",
        "hushed/b.txt",
    ] {
        put(root, path, "x");
    }
    let kept = [
        ".gitignore",
        ".ignore",
        "a.txt",
        "keep.log",
        "only-here.txt",
        "sub/.gitignore",
        "sub/noisy.log",
        "sub/target/kept.txt",
    ];
    assert_eq!(listed(root), kept);
    // From a folder inside, the same rules hold.
    assert_eq!(
        listed(&root.join("sub")),
        [".gitignore", "noisy.log", "target/kept.txt"]
    );
    // An ignored folder that is asked for by name is listed.
    assert_eq!(listed(&root.join("target")), ["debug/out.txt"]);
}

#[test]
fn a_repository_inside_has_its_own_rules_and_outside_one_gitignore_means_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, ".gitignore", "*\n");
    put(root, "plain/a.txt", "x");
    fs::create_dir_all(root.join("repo/.git")).unwrap();
    put(root, "repo/.gitignore", "b.txt\n");
    put(root, "repo/a.txt", "x");
    put(root, "repo/b.txt", "x");
    put(
        root,
        "tagged/CACHEDIR.TAG",
        "Signature: 8a477f597d28d172789f06886806bc55",
    );
    put(root, "tagged/deep/c.txt", "x");
    assert_eq!(
        listed(root),
        [".gitignore", "plain/a.txt", "repo/.gitignore", "repo/a.txt"]
    );
}

#[test]
fn another_worktree_of_the_project_is_left_out_and_a_submodule_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    put(&root, ".git/HEAD", "ref: refs/heads/main\n");
    put(&root, "main.rs", "x");
    // A worktree, as Git lays one out.
    let own = root.join(".git/worktrees/agent");
    put(&own, "commondir", "../..\n");
    let agent = root.join(".claude/worktrees/agent");
    put(&agent, ".git", &format!("gitdir: {}\n", own.display()));
    put(&agent, "main.rs", "x");
    put(&root, ".git/modules/sub/HEAD", "x");
    put(&root, "sub/.git", "gitdir: ../.git/modules/sub\n");
    put(&root, "sub/main.rs", "x");
    put(&root, "nested/.git/HEAD", "x");
    put(&root, "nested/main.rs", "x");
    assert_eq!(listed(&root), ["main.rs", "nested/main.rs", "sub/main.rs"]);
    // Opened itself, or in a folder that is no repository, it is all there.
    assert_eq!(listed(&agent), ["main.rs"]);
    fs::rename(root.join(".claude/worktrees"), dir.path().join("trees")).unwrap();
    assert_eq!(
        listed(dir.path()),
        [
            "project/main.rs",
            "project/nested/main.rs",
            "project/sub/main.rs",
            "trees/agent/main.rs"
        ]
    );
}

#[test]
fn the_project_is_the_repository_around_a_folder_or_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir_all(root.join("repo/.git")).unwrap();
    fs::create_dir_all(root.join("repo/a/b")).unwrap();
    fs::create_dir_all(root.join("tree/a")).unwrap();
    fs::create_dir_all(root.join("alone/a")).unwrap();
    put(&root, "tree/.git", "gitdir: ../repo/.git/worktrees/tree\n");
    assert_eq!(project(&root.join("repo/a/b")), root.join("repo"));
    assert_eq!(project(&root.join("tree/a")), root.join("tree"));
    assert_eq!(project(&root.join("alone/a/../a")), root.join("alone/a"));
    // Neither kind of `.git` is something to open.
    assert_eq!(listed(&root.join("tree")), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn links_pipes_and_closed_folders_neither_loop_nor_block() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    put(root, "real/a.txt", "x");
    put(root, "shut/b.txt", "x");
    symlink("real/a.txt", root.join("link.txt")).unwrap();
    symlink("nowhere", root.join("broken.txt")).unwrap();
    symlink("..", root.join("real/loop")).unwrap();
    let pipe = std::ffi::CString::new(root.join("pipe").to_str().unwrap()).unwrap();
    // SAFETY: the path is a valid C string for the length of the call.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(0o0)).unwrap();
    let found = listed(root);
    fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(0o700)).unwrap();
    // Root reads closed folders anyway.
    let found: Vec<_> = found.iter().filter(|path| *path != "shut/b.txt").collect();
    assert_eq!(found, ["link.txt", "real/a.txt"]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_keeps_its_bytes() {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    let name = OsStr::from_bytes(b"caf\xe9.txt");
    fs::write(dir.path().join(name), "x").unwrap();
    let (files, _) = walk(dir.path(), 10, &[]);
    assert_eq!(files[0].path.as_ref(), "caf\u{fffd}.txt");
    assert_eq!(files[0].relative(), Path::new(name));
}

#[test]
fn a_huge_folder_is_cut_short_and_keeps_what_is_near_and_what_was_opened() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in 0..200 {
        put(root, &format!("d{folder}/sub/deep/{folder}.txt"), "x");
    }
    put(root, "top.txt", "x");
    put(root, "z/y/x/w/v/mine.txt", "x");
    let favorites = ["z", "z/y", "z/y/x", "z/y/x/w", "z/y/x/w/v"];
    let (files, cut) = walk(root, 50, &favorites);
    assert!(cut);
    assert_eq!(files.len(), 50);
    let has = |name: &str| files.iter().any(|file| file.name() == name);
    assert!(has("top.txt") && has("mine.txt"));
    let (files, cut) = walk(root, 202, &[]);
    assert_eq!((files.len(), cut), (202, false));
    // A full list is all there is once the walk says it is finished, also
    // when other threads were still busy as it filled up.
    for _ in 0..300 {
        assert_eq!(walk(root, 50, &[]).0.len(), 50);
    }
}

#[test]
fn dropping_a_walk_stops_its_threads() {
    let dir = tempfile::tempdir().unwrap();
    for folder in 0..200 {
        put(dir.path(), &format!("{folder}/a/b/c.txt"), "x");
    }
    let walk = Walk::start(dir.path().to_owned(), HashSet::new());
    let shared = Arc::downgrade(&walk.0);
    drop(walk);
    let start = Instant::now();
    while shared.strong_count() > 0 {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(1));
    }
    // A folder that is not there is an empty one.
    assert!(listed(&dir.path().join("missing")).is_empty());
}

#[test]
fn what_git_did_is_reported_for_each_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let entry = format!(
        "{} {} N <e> 1700000000 +0000\tcheckout: moving from a to b\n",
        "a".repeat(40),
        "b".repeat(40)
    );
    put(root, "one/.git/logs/HEAD", &entry);
    put(root, "one/sub/a.txt", "x");
    put(root, "two/.git/HEAD", "x");
    for (from, prefix) in [("", "one/"), ("one", ""), ("one/sub", "")] {
        let walk = Walk::start(root.join(from), HashSet::new());
        assert!(walk.wait(Duration::from_secs(20)));
        let moves = walk.take().moves;
        assert_eq!(moves.len(), 1, "{from}");
        assert_eq!(moves[0].0, prefix);
    }
}
