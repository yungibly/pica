use super::*;
use std::path::Path;

/// A real tree: this repository's, as it was when the picker was written.
const TREE: &str = ".github/workflows/ci.yml\n\
.github/workflows/homebrew.yml\n\
.github/workflows/release.yml\n\
.gitignore\n\
Cargo.lock\n\
Cargo.toml\n\
LICENSE\n\
README.md\n\
docs/coordination.md\n\
docs/direction.md\n\
docs/keys.md\n\
docs/lazyvim-research.md\n\
docs/naming-shortlist.md\n\
docs/product-plan.md\n\
docs/prototype-checks.md\n\
docs/releases.md\n\
docs/technical-plan.md\n\
docs/visual-testing-plan.md\n\
src/app.rs\n\
src/app_disk_tests.rs\n\
src/app_keys_tests.rs\n\
src/app_save_as.rs\n\
src/app_save_as_tests.rs\n\
src/app_window_tests.rs\n\
src/app_wrap_tests.rs\n\
src/browser.rs\n\
src/cli.rs\n\
src/clipboard.rs\n\
src/document.rs\n\
src/document_commands_tests.rs\n\
src/editing.rs\n\
src/editing/general.rs\n\
src/editing/indent.rs\n\
src/editing/lines.rs\n\
src/editing/lists.rs\n\
src/file_io.rs\n\
src/icons.rs\n\
src/lib.rs\n\
src/links.rs\n\
src/main.rs\n\
src/markdown.rs\n\
src/opener.rs\n\
src/paths.rs\n\
src/projection/layout.rs\n\
src/projection/mod.rs\n\
src/projection/parse.rs\n\
src/projection/tests.rs\n\
src/recovery.rs\n\
src/search.rs\n\
src/search_highlight.rs\n\
src/settings.rs\n\
src/simulation.rs\n\
src/syntax/languages.rs\n\
src/syntax/lexer.rs\n\
src/syntax/markup.rs\n\
src/syntax/mod.rs\n\
src/syntax/shell.rs\n\
src/syntax/special.rs\n\
src/syntax/tests.rs\n\
src/terminal.rs\n\
src/terminal_tests.rs\n\
src/theme.rs\n\
src/theme/chrome.rs\n\
src/theme_data.rs\n\
src/ui.rs\n\
src/workspace.rs\n\
src/workspace/answer_tests.rs\n\
src/workspace/bindings.rs\n\
src/workspace/keys_tests.rs\n\
src/workspace/link_tests.rs\n\
src/workspace/links.rs\n\
src/workspace/matching.rs\n\
src/workspace/navigation.rs\n\
src/workspace/palette.rs\n\
src/workspace/persistence.rs\n\
src/workspace/picker.rs\n\
src/workspace/sidebar.rs\n\
src/workspace/state_tests.rs\n\
src/workspace/tabs.rs\n\
tests/cli.rs\n\
tests/core/fixtures/interactions.md\n\
tests/terminal_protocol.rs\n\
tests/ui/demo.md\n\
tests/ui/visual/acceptance.md\n\
tests/ui/visual/chrome.md\n\
tests/ui/visual/rendering.md\n\
tests/ui/visual/run.py\n\
tests/ui/visual/screenshots.md\n\
tests/ui/visual/workflows.md\n\
tests/ui/visual/writing.md\n\
third_party/iterm2-themes/CREDITS.md\n\
third_party/iterm2-themes/LICENSE\n\
third_party/iterm2-themes/README.md\n\
third_party/iterm2-themes/additional-licenses.json\n\
third_party/iterm2-themes/licenses/altercation--solarized.txt\n\
third_party/iterm2-themes/licenses/atom--one-dark-syntax.txt\n\
third_party/iterm2-themes/licenses/catppuccin--catppuccin.txt\n\
third_party/iterm2-themes/licenses/dracula--dracula-theme.txt\n\
third_party/iterm2-themes/licenses/folke--tokyonight.nvim.txt\n\
third_party/iterm2-themes/licenses/hukl--Smyck-Color-Scheme.txt\n\
third_party/iterm2-themes/licenses/mhallendal--spacedust-theme.txt\n\
third_party/iterm2-themes/licenses/morhetz--gruvbox-README.md\n\
third_party/iterm2-themes/licenses/nordtheme--nord.txt\n\
third_party/iterm2-themes/licenses/sainnhe--gruvbox-material.txt\n\
third_party/iterm2-themes/licenses/vic--rebecca-theme.txt\n\
third_party/iterm2-themes/palettes.json\n\
tools/bench/typing.py\n\
tools/import-themes.py\n\
tools/release/homebrew.py\n\
tools/release/license-overrides.json\n\
tools/release/licenses/MIT.txt\n\
tools/release/licenses/objc2-UPSTREAM-LICENSE.md\n\
tools/release/notices.py\n\
tools/release/package.py\n\
tools/release/test_homebrew.py\n\
tools/release/test_notices.py\n\
tools/release/test_package.py\n\
tools/tui-test/README.md\n\
tools/tui-test/bootstrap.sh\n\
tools/tui-test/session.py";

fn files(paths: &str) -> Vec<File> {
    let mut files: Vec<File> = paths
        .lines()
        .map(|path| File::new(Path::new(path), 0))
        .collect();
    files.sort_by(crate::picker::order::plain);
    files
}

fn found_with(files: &[File], query: &str, signal: impl Fn(&str) -> Signal) -> Vec<String> {
    let position: Vec<u32> = (0..files.len() as u32).collect();
    let signal = |index: u32| signal(&files[index as usize].path);
    rank(files, &Query::new(query), signal, &position)
        .into_iter()
        .map(|index| files[index as usize].path.to_string())
        .collect()
}

fn found(files: &[File], query: &str) -> Vec<String> {
    found_with(files, query, |_| Signal::default())
}

/// What a person who knows the tree would type, and the file they mean.
const MEANT: &[(&str, &str)] = &[
    // The start of a name, or all of it.
    ("clip", "src/clipboard.rs"),
    ("app", "src/app.rs"),
    ("app.rs", "src/app.rs"),
    ("key", "docs/keys.md"),
    ("work", "src/workspace.rs"),
    ("pers", "src/workspace/persistence.rs"),
    ("theme", "src/theme.rs"),
    ("chrome", "src/theme/chrome.rs"),
    ("cargo", "Cargo.toml"),
    ("lock", "Cargo.lock"),
    ("readme", "README.md"),
    ("README", "README.md"),
    ("main", "src/main.rs"),
    ("cli", "src/cli.rs"),
    ("ui", "src/ui.rs"),
    ("term", "src/terminal.rs"),
    ("direc", "docs/direction.md"),
    ("lexer", "src/syntax/lexer.rs"),
    ("lang", "src/syntax/languages.rs"),
    ("picker.rs", "src/workspace/picker.rs"),
    ("ci", ".github/workflows/ci.yml"),
    (".git", ".gitignore"),
    ("gitig", ".gitignore"),
    ("notices", "tools/release/notices.py"),
    // Letters left out.
    ("clpbrd", "src/clipboard.rs"),
    ("cbd", "src/clipboard.rs"),
    ("wsp", "src/workspace.rs"),
    ("wspc", "src/workspace.rs"),
    ("prsst", "src/workspace/persistence.rs"),
    ("thm", "src/theme.rs"),
    ("dirct", "docs/direction.md"),
    ("recvry", "src/recovery.rs"),
    ("sttngs", "src/settings.rs"),
    ("keysmd", "docs/keys.md"),
    ("ciyml", ".github/workflows/ci.yml"),
    ("bndgs", "src/workspace/bindings.rs"),
    // The first letters of words.
    ("dct", "src/document_commands_tests.rs"),
    ("asa", "src/app_save_as.rs"),
    ("fio", "src/file_io.rs"),
    ("thda", "src/theme_data.rs"),
    ("saveas", "src/app_save_as.rs"),
    ("vtp", "docs/visual-testing-plan.md"),
    // Parts of a path.
    ("work/pers", "src/workspace/persistence.rs"),
    ("ws/pal", "src/workspace/palette.rs"),
    ("w/pal", "src/workspace/palette.rs"),
    ("syn/mod", "src/syntax/mod.rs"),
    ("src/app.rs", "src/app.rs"),
    ("tests/cli", "tests/cli.rs"),
    ("docs/k", "docs/keys.md"),
    ("workflows/rel", ".github/workflows/release.yml"),
    // Several words, in any order.
    ("theme chrome", "src/theme/chrome.rs"),
    ("chrome theme", "src/theme/chrome.rs"),
    ("proj mod", "src/projection/mod.rs"),
    ("mod syntax", "src/syntax/mod.rs"),
    ("cli test", "tests/cli.rs"),
    ("term test", "src/terminal_tests.rs"),
    ("save as", "src/app_save_as.rs"),
    ("save as tests", "src/app_save_as_tests.rs"),
    ("visual run", "tests/ui/visual/run.py"),
    ("tt boot", "tools/tui-test/bootstrap.sh"),
    (
        "one dark",
        "third_party/iterm2-themes/licenses/atom--one-dark-syntax.txt",
    ),
    // One slip.
    ("mian", "src/main.rs"),
    ("clibpoard", "src/clipboard.rs"),
    ("clipbaord", "src/clipboard.rs"),
    ("clippboard", "src/clipboard.rs"),
    ("persistance", "src/workspace/persistence.rs"),
    ("direciton", "docs/direction.md"),
    ("workspcae", "src/workspace.rs"),
    ("recvoery", "src/recovery.rs"),
    ("setings", "src/settings.rs"),
    ("settnigs", "src/settings.rs"),
    ("theme-data", "src/theme_data.rs"),
    ("wokr/pers", "src/workspace/persistence.rs"),
];

#[test]
fn the_file_a_person_means_comes_first() {
    let files = files(TREE);
    let mut wrong = String::new();
    for (query, meant) in MEANT {
        let found = found(&files, query);
        if found.first().map(String::as_str) != Some(meant) {
            let top = &found[..found.len().min(4)];
            wrong.push_str(&format!("{query:?} means {meant}, not {top:?}\n"));
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

#[test]
fn files_named_for_their_place_are_found_by_their_folder() {
    let files = files(
        "asyncio/queues.py\nasyncio/__init__.py\ncsv.py\nhttp/client.py\nhttp/server.py\n\
         json/__init__.py\njson/decoder.py\nlogging/__init__.py\nlogging/config.py\n\
         pathlib/__init__.py\npathlib/_local.py\nre/__init__.py\nreprlib.py\n\
         subprocess.py\nsupport/asynchat.py\nsupport/logging_helper.py\nunittest/case.py\n\
         unittest/result.py\nurllib/parse.py\nurllib/robotparser.py\n\
         ui/button/index.tsx\nui/button/button.test.tsx\nui/dialog/index.tsx\n\
         ui/README.md\napp/orders/page.tsx\napp/orders/orders.sql",
    );
    let mut wrong = String::new();
    for (query, meant) in [
        ("logging", "logging/__init__.py"),
        ("json", "json/__init__.py"),
        ("re", "re/__init__.py"),
        ("pathlib", "pathlib/__init__.py"),
        ("dialog", "ui/dialog/index.tsx"),
        ("btn index", "ui/button/index.tsx"),
        ("orders page", "app/orders/page.tsx"),
        ("ui read", "ui/README.md"),
        ("jsondec", "json/decoder.py"),
        ("asyq", "asyncio/queues.py"),
        ("httpcli", "http/client.py"),
        ("http/ser", "http/server.py"),
        ("unitcase", "unittest/case.py"),
        ("logcfg", "logging/config.py"),
        ("urllib parse", "urllib/parse.py"),
        ("subproc", "subprocess.py"),
        ("csv", "csv.py"),
    ] {
        let found = found(&files, query);
        if found.first().map(String::as_str) != Some(meant) {
            let top = &found[..found.len().min(4)];
            wrong.push_str(&format!("{query:?} means {meant}, not {top:?}\n"));
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

#[test]
fn a_bare_name_deep_in_the_project_does_not_hide_the_one_at_its_top() {
    let files = files(
        "README.md\nbench/runs/2018/README\nsrc/config.py\n\
         docs/config.rst\n.gitignore\nsrc/gitignore.rs",
    );
    for (query, meant) in [
        ("readme", "README.md"),
        ("README", "README.md"),
        ("runs readme", "bench/runs/2018/README"),
        ("config", "src/config.py"),
        (".gitignore", ".gitignore"),
        ("gitignore", "src/gitignore.rs"),
    ] {
        assert_eq!(found(&files, query)[0], meant, "{query}");
    }
}

#[test]
fn what_barely_matches_is_left_out_beside_what_matches_well() {
    let files = files(TREE);
    assert_eq!(found(&files, "clip"), ["src/clipboard.rs"]);
    assert!(found(&files, "work/pers").len() <= 3);
    assert_eq!(found(&files, "clpbrd"), ["src/clipboard.rs"]);
    for nothing in ["zzz", "xyzzy", "qqqqq", "clip zzz", "/zz/"] {
        assert!(found(&files, nothing).is_empty(), "{nothing}");
    }
    // Every file with the word in its name is there, whatever else is.
    let tests = found(&files, "tests");
    for file in &files {
        if file.name().contains("tests") {
            assert!(tests.contains(&file.path.to_string()), "{}", file.path);
        }
    }
}

#[test]
fn a_name_counts_for_more_than_its_folders() {
    let files = files("theme/other.rs\ntheme/a/b.rs\nsrc/deep/down/theme.rs\nsrc/my_theme.rs");
    assert_eq!(
        found(&files, "theme"),
        [
            "src/deep/down/theme.rs",
            "src/my_theme.rs",
            "theme/other.rs",
            "theme/a/b.rs",
        ]
    );
    // A folder that matches outright beats a name that hardly does.
    let files = super::tests::files("tests/cli.rs\nsrc/the_best_ideas.rs");
    assert_eq!(found(&files, "test")[0], "tests/cli.rs");
}

#[test]
fn accents_case_and_spelling_on_disk_do_not_matter() {
    // Composed, and decomposed as macOS may spell it.
    let files =
        files("notes/Résumé.md\nnotes/Re\u{301}sume\u{301}-old.md\n日本/計画.md\nStraße.txt");
    assert_eq!(found(&files, "resume").len(), 2);
    assert_eq!(found(&files, "RÉSUMÉ").len(), 2);
    assert_eq!(found(&files, "計画"), ["日本/計画.md"]);
    assert_eq!(found(&files, "日/計"), ["日本/計画.md"]);
    assert_eq!(found(&files, "straße"), ["Straße.txt"]);
    let old = files.iter().find(|file| file.path.contains("old")).unwrap();
    let marked = matched(old, &Query::new("sume"));
    let letters: Vec<_> = marked
        .iter()
        .map(|at| old.path[*at..].chars().next().unwrap())
        .collect();
    assert_eq!(letters, ['s', 'u', 'm', 'e']);
}

#[test]
fn a_change_or_a_habit_settles_near_ties_and_nothing_else() {
    let files = files(TREE);
    let minute = Signal {
        changed: Some(60_000),
        opened: 0.0,
    };
    let habit = Signal {
        changed: None,
        opened: 8.0,
    };
    // Three files are called mod.rs or start alike: the fresh one leads.
    let plain = found(&files, "mod");
    assert_eq!(plain[..2], ["src/projection/mod.rs", "src/syntax/mod.rs"]);
    for news in [minute, habit] {
        let on = |name: &'static str| {
            move |path: &str| {
                if path == name {
                    news
                } else {
                    Signal::default()
                }
            }
        };
        assert_eq!(
            found_with(&files, "mod", on("src/syntax/mod.rs"))[0],
            "src/syntax/mod.rs"
        );
        // It does not beat a file that matches better.
        for (query, better, news) in [
            ("app", "src/app.rs", "src/app_keys_tests.rs"),
            ("keys", "docs/keys.md", "src/workspace/keys_tests.rs"),
            ("theme", "src/theme.rs", "src/theme_data.rs"),
            ("work", "src/workspace.rs", "src/workspace/tabs.rs"),
        ] {
            assert_eq!(found_with(&files, query, on(news))[0], better, "{query}");
        }
    }
}

#[test]
fn the_letters_that_matched_are_the_ones_marked() {
    let marks = |path: &str, query: &str| -> String {
        let file = File::new(Path::new(path), 0);
        let marked = matched(&file, &Query::new(query));
        path.char_indices()
            .map(|(at, _)| if marked.contains(&at) { '^' } else { ' ' })
            .collect::<String>()
            .trim_end()
            .to_owned()
    };
    assert_eq!(marks("src/clipboard.rs", "clip"), "    ^^^^");
    assert_eq!(marks("src/clipboard.rs", "clpbrd"), "    ^^ ^^  ^^");
    // The start of a word, not the first letter that fits.
    assert_eq!(marks("src/app_save_as.rs", "sa"), "        ^^");
    assert_eq!(marks("src/app_save_as.rs", "asa"), "    ^   ^^");
    assert_eq!(
        marks("src/workspace/persistence.rs", "work/pers"),
        "    ^^^^     ^^^^^"
    );
    assert_eq!(
        marks("src/theme/chrome.rs", "chrome th"),
        "    ^^    ^^^^^^"
    );
    // With a slip, the letters that are there.
    assert_eq!(marks("src/main.rs", "mian"), "    ^^^^");
    assert_eq!(marks("src/main.rs", "zz"), "");
}

#[test]
fn hostile_and_endless_input_is_harmless() {
    let mut paths = String::from("a/b.rs\n");
    paths.push_str(&"long".repeat(2000));
    paths.push_str("\n\u{301}\u{301}\n...\n-\n");
    let files = files(&paths);
    for query in [
        "".to_owned(),
        "   ".to_owned(),
        "\u{301}".to_owned(),
        "l".repeat(100_000),
        "long".repeat(64),
        "/".repeat(300),
        "\0\u{1b}[2J".to_owned(),
        "a ".repeat(500),
    ] {
        let ready = Query::new(&query);
        for file in &files {
            for at in matched(file, &ready) {
                assert!(file.path.is_char_boundary(at));
            }
        }
        if !ready.is_empty() {
            found(&files, &query);
        }
    }
    assert!(Query::new("  ").is_empty());
}
