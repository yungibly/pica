//! One folder on disk, for a query that is a path: `/etc/ho`, `~/notes/` or
//! `../other/`. This is how a file outside the project is reached.
use super::{
    index::{self, File},
    rank::{self, Query, Signal},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

const MAX_ENTRIES: usize = 10_000;

/// The folder a path names so far, and what is typed of the name in it.
/// `None` for a query that is not a path.
pub fn split(text: &str) -> Option<(&str, &str)> {
    if text == "~" || text == ".." {
        return Some((text, ""));
    }
    ["/", "~/", "./", "../"]
        .iter()
        .any(|start| text.starts_with(start))
        .then(|| text.split_at(text.rfind('/').map_or(0, |slash| slash + 1)))
}

pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub folder: bool,
}

/// The folder without `..` and links in its path, and what is in it.
type Read = io::Result<(PathBuf, Vec<Entry>)>;

pub struct Folder {
    pub path: PathBuf,
    /// The same as it is best shown.
    pub place: PathBuf,
    /// Folders first, then files; dot files after the others in each.
    pub entries: Vec<Entry>,
    /// The same as files to match, by name alone.
    names: Vec<File>,
    reading: Option<mpsc::Receiver<Read>>,
    /// Why it cannot be read.
    pub problem: Option<String>,
}

impl Folder {
    /// Read `path` in the background.
    pub fn open(path: PathBuf) -> Self {
        let (sender, reading) = mpsc::channel();
        let folder = path.clone();
        let started = thread::Builder::new()
            .name("pica-folder".into())
            .spawn(move || {
                let _ = sender.send(read(&folder));
            });
        Self {
            place: path.components().collect(),
            path,
            entries: vec![],
            names: vec![],
            reading: started.is_ok().then_some(reading),
            problem: None,
        }
    }

    pub fn complete(&self) -> bool {
        self.reading.is_none()
    }

    pub fn tick(&mut self) -> bool {
        let Some(reading) = &self.reading else {
            return false;
        };
        match reading.try_recv() {
            Ok(Ok((place, entries))) => {
                self.place = place;
                self.names = entries
                    .iter()
                    .map(|entry| File::new(Path::new(&entry.name), 0))
                    .collect();
                self.entries = entries;
            }
            Ok(Err(error)) => self.problem = Some(crate::file_io::explain(&error)),
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
        self.reading = None;
        true
    }

    /// Places in `entries` that `query` finds, best first. An entry named
    /// just as `typed` is the one that was meant.
    pub fn search(&self, query: &Query, typed: &str) -> Vec<u32> {
        if query.is_empty() {
            return (0..self.entries.len() as u32).collect();
        }
        let position: Vec<u32> = (0..self.names.len() as u32).collect();
        let mut found = rank::rank(&self.names, query, |_| Signal::default(), &position);
        let exact = |at: &u32| self.entries[*at as usize].name == typed;
        if let Some(at) = found.iter().position(exact) {
            found[..=at].rotate_right(1);
        }
        found
    }

    /// The letters of an entry's name that `query` matched.
    pub fn matched(&self, entry: u32, query: &Query) -> Vec<usize> {
        rank::matched(&self.names[entry as usize], query)
    }
}

fn read(folder: &Path) -> Read {
    let mut entries: Vec<Entry> = fs::read_dir(folder)?
        .take(MAX_ENTRIES)
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let kind = entry.file_type().ok()?;
            let (folder, file) = if kind.is_symlink() {
                let metadata = fs::metadata(&path).ok()?;
                (metadata.is_dir(), metadata.is_file())
            } else {
                (kind.is_dir(), kind.is_file())
            };
            (folder || file && index::looks_like_text(&path)).then(|| Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                path,
                folder,
            })
        })
        .collect();
    entries.sort_by_cached_key(|entry| {
        (
            !entry.folder,
            entry.name.starts_with('.'),
            entry.name.to_lowercase(),
        )
    });
    Ok((fs::canonicalize(folder)?, entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_path_is_told_from_a_query_by_how_it_begins() {
        for (text, parts) in [
            ("/", Some(("/", ""))),
            ("/etc/ho", Some(("/etc/", "ho"))),
            ("~", Some(("~", ""))),
            ("~/a b/c", Some(("~/a b/", "c"))),
            ("./x", Some(("./", "x"))),
            ("..", Some(("..", ""))),
            ("../x/", Some(("../x/", ""))),
            ("src/app", None),
            (".git", None),
            ("~x", None),
            ("...", None),
            ("", None),
        ] {
            assert_eq!(split(text), parts, "{text}");
        }
    }

    fn read_whole(path: &Path) -> Folder {
        let mut folder = Folder::open(path.to_owned());
        let start = Instant::now();
        while !folder.complete() {
            folder.tick();
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(1));
        }
        folder
    }

    #[test]
    fn a_folder_lists_folders_first_and_matches_by_name() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["zoo", ".config"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        for file in ["b.md", "A.md", ".env", "picture.png", "hosts.c", "hosts"] {
            fs::write(dir.path().join(file), "x").unwrap();
        }
        let folder = read_whole(dir.path());
        let names = |found: Vec<u32>| -> Vec<&str> {
            let name = |at: u32| folder.entries[at as usize].name.as_str();
            found.into_iter().map(name).collect()
        };
        assert_eq!(
            names(folder.search(&Query::new(""), "")),
            ["zoo", ".config", "A.md", "b.md", "hosts", "hosts.c", ".env"]
        );
        let search = |text: &str| names(folder.search(&Query::new(text), text));
        assert_eq!(search("cfg"), [".config"]);
        assert_eq!(search("a"), ["A.md"]);
        // A name typed whole comes before others like it.
        assert_eq!(search("hosts"), ["hosts", "hosts.c"]);
        assert!(folder.problem.is_none());
        let missing = read_whole(&dir.path().join("missing"));
        assert!(missing.problem.is_some() && missing.entries.is_empty());
    }
}
