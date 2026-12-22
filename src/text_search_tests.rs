use super::*;
use pica::Document;
use std::{fs, path::PathBuf};

struct Folder(tempfile::TempDir, FileList);

impl Folder {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap(), FileList::new())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// Write a file and list it.
    fn file(&self, name: &str, content: impl AsRef<[u8]>) -> &Self {
        fs::write(self.path(name), content).unwrap();
        self.list(name)
    }

    fn list(&self, name: &str) -> &Self {
        self.1.extend([Arc::from(self.path(name))]);
        self
    }

    fn finish(&self) -> &FileList {
        self.1.finish();
        &self.1
    }
}

fn settle(search: &mut TextSearch) {
    let start = Instant::now();
    while search.busy() {
        search.tick();
        assert!(start.elapsed() < Duration::from_secs(60), "never ended");
        thread::sleep(Duration::from_millis(1));
    }
}

fn search(query: &str, files: &FileList) -> TextSearch {
    let mut search = TextSearch::new();
    search.start(query, files);
    settle(&mut search);
    search
}

/// One line per file and hit: `name count`, then `number|text` with every
/// match in brackets.
fn shown(search: &TextSearch) -> Vec<String> {
    let mut shown = Vec::new();
    for file in &search.results().files {
        let name = file.path.file_name().unwrap().to_string_lossy();
        shown.push(format!("{name} {}", file.matches));
        shown.extend(file.lines.iter().map(marked));
    }
    shown
}

fn marked(hit: &Hit) -> String {
    let mut text = hit.snippet.clone();
    for mark in hit.marks.iter().rev() {
        text.insert(mark.end, ']');
        text.insert(mark.start, '[');
    }
    let cut = if hit.cut { "…" } else { "" };
    format!("{}|{cut}{text}", hit.line)
}

fn pieces(hit: &Hit, width: usize) -> String {
    hit.fitted(width)
        .into_iter()
        .map(|(text, marked)| if marked { format!("[{text}]") } else { text })
        .collect()
}

#[test]
fn results_are_grouped_by_file_in_the_order_listed() {
    let folder = Folder::new();
    folder
        .file("b.rs", "use osc;\n\n\tlet a = OSC + osc; \n")
        .file("none.txt", "nothing here\n")
        .file("a.txt", "Osc\r\nx\r\nosc")
        .finish();
    let found = search("osc", &folder.1);
    assert_eq!(
        shown(&found),
        [
            "b.rs 3",
            "1|use [osc];",
            "3|let a = [OSC] + [osc];",
            "a.txt 2",
            "1|[Osc]",
            "3|[osc]",
        ]
    );
    assert_eq!(found.results().matches, 5);
    assert!(!found.results().more && !found.stale());
    // A capital makes the letter case count.
    assert_eq!(
        shown(&search("OSC", &folder.1)),
        ["b.rs 1", "3|let a = [OSC] + osc;"]
    );
    assert!(shown(&search("", &folder.1)).is_empty());
    assert!(shown(&search("absent", &folder.1)).is_empty());
}

#[test]
fn a_query_copied_with_a_byte_order_mark_finds_the_start_of_the_file() {
    let folder = Folder::new();
    folder
        .file("a.cs", "\u{feff}using System;\nusing More;\n")
        .file("b.cs", "\u{feff}")
        .finish();
    assert_eq!(
        shown(&search("\u{feff}using", &folder.1)),
        ["a.cs 1", "1|[using] System;"]
    );
    assert_eq!(
        shown(&search("\u{feff}", &folder.1)),
        ["a.cs 1", "1|[]using System;", "b.cs 1", "1|[]"]
    );
}

#[test]
fn lines_are_numbered_and_matched_as_in_the_editor() {
    let mut state = 11u64;
    let mut below = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit as u64) as usize
    };
    const PARTS: &[&str] = &[
        "ab", "AB", "a", " ", "\t", "\n", "\r\n", "\r", "é", "É", "界", "x", "\u{301}", "\n\n",
    ];
    let folder = Folder::new();
    let texts: Vec<String> = (0..300)
        .map(|index| {
            let bom = if index % 7 == 0 { "\u{feff}" } else { "" };
            let parts = (0..below(60)).map(|_| PARTS[below(PARTS.len())]);
            std::iter::once(bom).chain(parts).collect()
        })
        .collect();
    for (index, text) in texts.iter().enumerate() {
        folder.file(&index.to_string(), text);
    }
    folder.finish();
    for query in ["ab", "a", "é", "b", " a", "AB"] {
        let capital = query == "AB";
        let mut expected = Vec::new();
        for (index, text) in texts.iter().enumerate() {
            let document = Document::new(text.as_str());
            let matches = document.find_matches_with(query, capital);
            if matches.is_empty() {
                continue;
            }
            expected.push(format!("{index} {}", matches.len()));
            let mut lines: Vec<(usize, Vec<&str>)> = Vec::new();
            for found in matches {
                let line = document.line_index(found.start) + 1;
                let text = &text[found];
                match lines.last_mut() {
                    Some((same, texts)) if *same == line => texts.push(text),
                    _ => lines.push((line, vec![text])),
                }
            }
            expected.extend(
                lines
                    .iter()
                    .map(|(line, texts)| format!("{line} {texts:?}")),
            );
        }
        let found = search(query, &folder.1);
        let mut actual = Vec::new();
        for file in &found.results().files {
            let name = file.path.file_name().unwrap().to_string_lossy();
            actual.push(format!("{name} {}", file.matches));
            for hit in &file.lines {
                let texts: Vec<&str> = hit.marks.iter().map(|m| &hit.snippet[m.clone()]).collect();
                actual.push(format!("{} {texts:?}", hit.line));
            }
        }
        assert_eq!(actual, expected, "{query:?}");
    }
}

#[test]
fn snippets_keep_the_first_match_in_sight() {
    let folder = Folder::new();
    let long = format!(
        "    {}needle{}",
        "word ".repeat(1_000),
        " tail".repeat(1_000)
    );
    folder
        .file("long", &long)
        .file("odd", "a\u{1b}[31m\tneedle\u{202e}\u{7}")
        .file("wide", format!("{}needle", "界".repeat(400)))
        .finish();
    let found = search("needle", &folder.1);
    let files = &found.results().files;
    let hit = &files[0].lines[0];
    assert!(hit.cut && hit.snippet.len() <= BEFORE + AFTER);
    assert_eq!(pieces(hit, 30), "…word word [needle] tail tail ta");
    assert_eq!(pieces(hit, 8), "… [needle]");
    assert_eq!(pieces(hit, 5), "…[need]");
    assert_eq!(pieces(hit, 1), "…");
    assert_eq!(pieces(hit, 0), "");
    assert_eq!(marked(&files[1].lines[0]), "1|a␛[31m [needle]�␇");
    // Half of a wide character never shows.
    let hit = &files[2].lines[0];
    for width in 0..40 {
        let cells: usize = hit.fitted(width).iter().map(|(text, _)| text.width()).sum();
        assert!(cells <= width, "{cells} cells in {width}");
    }
    assert_eq!(pieces(hit, 14), "…界界界[needle]");
    // What fits is left alone.
    folder.file("short", "  let needle = 1;");
    let found = search("needle", &folder.1);
    let hit = &found.results().files[3].lines[0];
    assert_eq!(pieces(hit, 40), "let [needle] = 1;");
    assert_eq!(pieces(hit, 10), "let [needle]");
    assert_eq!(pieces(hit, 9), "…t [needle]");
    // A match near the end leaves its row to the text before it, which
    // begins with a whole word.
    folder.file("tail", "a long line of plain words before the needle.");
    let found = search("needle", &folder.1);
    let hit = &found.results().files[4].lines[0];
    assert_eq!(pieces(hit, 31), "…plain words before the [needle].");
    assert_eq!(pieces(hit, 30), "…words before the [needle].");
    assert_eq!(
        pieces(hit, 45),
        "a long line of plain words before the [needle]."
    );
}

#[test]
fn a_growing_list_is_searched_as_it_grows() {
    let folder = Folder::new();
    folder.file("a", "one");
    let mut search = TextSearch::new();
    search.start("one", &folder.1);
    let until = |search: &mut TextSearch, files: usize| {
        let start = Instant::now();
        while search.results().files.len() < files {
            search.tick();
            assert!(start.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(1));
        }
    };
    until(&mut search, 1);
    folder.file("b", "one");
    until(&mut search, 2);
    assert!(search.busy());
    folder.finish();
    settle(&mut search);
    assert_eq!(shown(&search), ["a 1", "1|[one]", "b 1", "1|[one]"]);
}

#[test]
fn results_only_grow_at_the_end_and_come_out_the_same_every_time() {
    let folder = Folder::new();
    for index in 0..400 {
        // A few large files among small ones finish late.
        let padding = if index % 50 == 0 { 300_000 } else { 10 };
        let text = format!("{}\nhit {index}\n", "pad ".repeat(padding));
        folder.file(&format!("{index:03}"), text);
    }
    folder.finish();
    let mut whole = Vec::new();
    for _ in 0..3 {
        let mut search = TextSearch::new();
        search.start("hit", &folder.1);
        let mut before: Vec<String> = Vec::new();
        while search.busy() {
            search.tick();
            let now = shown(&search);
            assert!(now.starts_with(&before));
            before = now;
        }
        assert_eq!(before.len(), 800);
        assert!(whole.is_empty() || whole == before);
        whole = before;
    }
}

#[test]
fn a_new_query_replaces_the_old_one_without_a_blink() {
    let folder = Folder::new();
    folder.file("a", "one two").finish();
    let mut found = search("one", &folder.1);
    found.start("two", &folder.1);
    // Until something is found, the old results stay and say they are old.
    assert!(found.stale());
    assert_eq!(shown(&found), ["a 1", "1|[one] two"]);
    settle(&mut found);
    assert!(!found.stale());
    assert_eq!(shown(&found), ["a 1", "1|one [two]"]);
    // A search with nothing to show clears them when it takes a while.
    let growing = FileList::new();
    found.start("two", &growing);
    found.started = Instant::now().checked_sub(HOLD).unwrap();
    assert!(found.tick() && !found.stale() && found.busy());
    assert!(found.results().files.is_empty());
    found.start("", &growing);
    assert!(!found.busy());
    found.start("one", &folder.1);
    found.stop();
    assert!(!found.busy() && !found.tick());
}

#[test]
fn abandoned_searches_end_at_once() {
    let folder = Folder::new();
    folder.file("large", "ab".repeat(peek::MAX_BYTES / 2));
    for _ in 0..200 {
        folder.list("large");
    }
    let mut search = TextSearch::new();
    // Neither a long list nor one that never ends keeps a thread.
    for query in ["a", "ab", "zz", "b"] {
        search.start(query, &folder.1);
        thread::sleep(Duration::from_millis(5));
    }
    search.start("a", &FileList::new());
    search.stop();
    let start = Instant::now();
    while Arc::strong_count(&search.threads) > 1 {
        assert!(start.elapsed() < Duration::from_secs(20), "still running");
        thread::sleep(Duration::from_millis(1));
    }
    let threads = search.threads.clone();
    search.start("a", &FileList::new());
    drop(search);
    while Arc::strong_count(&threads) > 1 {
        assert!(start.elapsed() < Duration::from_secs(40), "left behind");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_burst_of_queries_ends_with_the_results_of_the_last() {
    let folder = Folder::new();
    for index in 0..200 {
        folder.file(&index.to_string(), "OSC 52");
    }
    folder.finish();
    for _ in 0..20 {
        let mut found = TextSearch::new();
        for query in [
            "O", "OS", "OSC", "OSC ", "OSC 5", "x", "52", "5", "SC", "C 52",
        ] {
            found.start(query, &folder.1);
            assert!(Arc::strong_count(&found.threads) <= MAX_THREADS + 1);
        }
        settle(&mut found);
        assert_eq!(found.results().files.len(), 200);
        assert_eq!(marked(&found.results().files[199].lines[0]), "1|OS[C 52]");
        assert!(!found.results().more);
    }
}

#[test]
fn a_search_without_a_thread_waits_for_one_and_never_ends_with_nothing() {
    let folder = Folder::new();
    for index in 0..200 {
        folder.file(&index.to_string(), "OSC 52");
    }
    folder.finish();
    let mut found = TextSearch::new();
    // As many threads as there may be hang in reads for earlier queries.
    let mut stuck: Vec<_> = (0..MAX_THREADS).map(|_| found.threads.clone()).collect();
    found.start("5", &folder.1);
    assert!(!found.tick() && found.busy() && !found.slow());
    found.started = Instant::now().checked_sub(PATIENCE).unwrap();
    assert!(
        found.tick() && found.slow(),
        "it says that it is still going"
    );
    assert!(!found.tick() && found.busy());
    // One comes back, which is enough to go on.
    stuck.pop();
    settle(&mut found);
    assert!(!found.slow() && !found.results().more);
    assert_eq!(found.results().files.len(), 200);
    // The rest are put to work too as soon as there is room.
    found.start("52", &FileList::new());
    assert_eq!(Arc::strong_count(&found.threads), MAX_THREADS + 1);
    drop(stuck);
    found.tick();
    assert_eq!(found.owed, 0);
}

#[test]
fn a_search_that_finds_too_much_ends_early_and_says_so() {
    let folder = Folder::new();
    let text = "e e\n".repeat(1_000);
    fs::write(folder.path("many"), &text).unwrap();
    for _ in 0..2_000 {
        folder.list("many");
    }
    let found = search("e", folder.finish());
    let results = found.results();
    assert!(results.more);
    let lines: usize = results.files.iter().map(|file| file.lines.len()).sum();
    let most = MAX_LINES + THREADS * BATCH * MAX_FILE_LINES;
    assert!((MAX_LINES..=most).contains(&lines), "{lines}");
    // Lines left out of one file still count.
    assert_eq!(results.files[0].lines.len(), MAX_FILE_LINES);
    assert_eq!(results.files[0].matches, 2_000);
    assert_eq!(results.matches, 2_000 * results.files.len());
    // Reading everything is not ending early, however much one file holds.
    let few = Folder::new();
    few.file("many", &text).finish();
    assert!(!search("e", &few.1).results().more);
}

#[test]
fn files_that_would_not_open_are_passed_over() {
    let folder = Folder::new();
    fs::File::create(folder.path("huge"))
        .unwrap()
        .set_len(peek::MAX_BYTES as u64 + 1)
        .unwrap();
    let mut late = b"needle ".repeat(3_000);
    late.push(0);
    fs::create_dir(folder.path("folder")).unwrap();
    folder
        .file("binary", b"needle\0")
        .file("late", late)
        .file("latin", b"needle caf\xe9")
        .file("empty", "")
        .list("huge")
        .list("gone")
        .list("folder");
    #[cfg(unix)]
    {
        let pipe = std::ffi::CString::new(folder.path("pipe").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        folder.list("pipe");
        folder.1.extend([Arc::from(Path::new("/dev/zero"))]);
    }
    folder.file("text", "needle").finish();
    assert_eq!(
        shown(&search("needle", &folder.1)),
        ["text 1", "1|[needle]"]
    );
}

#[test]
fn endless_lines_cost_no_more_than_short_ones() {
    let folder = Folder::new();
    let half = "var a=1;".repeat(200_000);
    folder
        .file("app.min.js", format!("{half}NEEDLE{half}"))
        .finish();
    let start = Instant::now();
    let found = search("NEEDLE", &folder.1);
    let hit = &found.results().files[0].lines[0];
    assert_eq!((hit.line, hit.cut), (1, true));
    assert!(hit.snippet.len() <= BEFORE + AFTER);
    // 400,000 matches on one line are one short row.
    let found = search("var", &folder.1);
    assert_eq!(found.results().matches, 400_000);
    let lines = &found.results().files[0].lines;
    assert_eq!(lines.len(), 1);
    assert!(lines[0].marks.len() <= AFTER / 8 + 1);
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_disk_that_does_not_answer_holds_back_only_its_own_results() {
    let folder = Folder::new();
    folder.file("a", "one").finish();
    let mut found = search("one", &folder.1);
    let mark = 0..3;
    let hits = |name: &str| {
        vec![FileHits {
            path: Arc::from(Path::new(name)),
            matches: 1,
            lines: vec![Hit {
                line: 1,
                snippet: "one".into(),
                marks: vec![mark.clone()],
                cut: false,
            }],
        }]
    };
    // The thread that took the first batch never comes back.
    let job = Arc::new(Job {
        needle: Needle::new("one").unwrap(),
        files: FileList::new(),
        stopped: AtomicBool::new(false),
        claimed: Mutex::new((0, 0)),
        lines: AtomicUsize::new(0),
        found: Mutex::new(Found {
            running: 1,
            ..Found::default()
        }),
    });
    found.stop();
    found.job = Some(job.clone());
    found.next = 0;
    found.awaited = Instant::now();
    locked(&job.found).batches.insert(1, hits("second"));
    assert!(!found.tick());
    found.awaited = Instant::now().checked_sub(PATIENCE).unwrap();
    assert!(found.tick());
    // When it does after all, its results go to the end.
    locked(&job.found).batches.insert(0, hits("first"));
    assert!(found.tick());
    assert_eq!(shown(&found), ["second 1", "1|[one]", "first 1", "1|[one]"]);
}
