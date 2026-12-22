//! Finding text in the project's files: the results as rows, grouped by file.
use super::listing::Listing;
use crate::text_search::{FileHits, FileList, Hit, Results, TextSearch};
use std::{path::Path, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// The name of a file, over its hits.
    File(usize),
    /// A matching line: which file it is in, and which of its hits it is.
    Hit(usize, usize),
    /// Nothing, between two files.
    Gap,
}

pub struct Text {
    search: TextSearch,
    files: FileList,
    /// How many of the listing's files the search has been given.
    given: usize,
    finished: bool,
    pub rows: Vec<Row>,
}

impl Text {
    pub fn new() -> Self {
        Self {
            search: TextSearch::new(),
            files: FileList::new(),
            given: 0,
            finished: false,
            rows: vec![],
        }
    }

    pub fn start(&mut self, query: &str, listing: &Listing) {
        self.feed(listing);
        self.search.start(query, &self.files);
        self.lay_out();
    }

    pub fn stop(&mut self) {
        self.search.stop();
        self.rows.clear();
    }

    /// Hand the search the files found since the last time.
    pub fn feed(&mut self, listing: &Listing) {
        if self.finished {
            return;
        }
        let path = |file: u32| -> Arc<Path> {
            let file = &listing.files[file as usize];
            listing.root.join(file.relative()).into()
        };
        if self.given == 0 && listing.complete() {
            // In the order the files are listed in, so what matters most
            // comes first.
            self.files.extend(listing.order().into_iter().map(path));
        } else {
            let new = self.given as u32..listing.files.len() as u32;
            self.files.extend(new.map(path));
        }
        self.given = listing.files.len();
        if listing.complete() {
            self.files.finish();
            self.finished = true;
        }
    }

    /// The files are other ones from now on, for the next search.
    pub fn forget_files(&mut self) {
        self.files = FileList::new();
        self.given = 0;
        self.finished = false;
    }

    /// Take in what was found; whether there is anything new, and whether it
    /// replaced the results of the search before.
    pub fn tick(&mut self) -> (bool, bool) {
        let stale = self.search.stale();
        let news = self.search.tick();
        if news {
            self.lay_out();
        }
        (news, stale && !self.search.stale())
    }

    fn lay_out(&mut self) {
        self.rows.clear();
        for (index, file) in self.search.results().files.iter().enumerate() {
            if index > 0 {
                self.rows.push(Row::Gap);
            }
            self.rows.push(Row::File(index));
            let hits = 0..file.lines.len();
            self.rows.extend(hits.map(|hit| Row::Hit(index, hit)));
        }
    }

    pub fn busy(&self) -> bool {
        self.search.busy()
    }

    /// Whether nothing has been found for so long that it is worth saying.
    pub fn slow(&self) -> bool {
        self.search.slow()
    }

    /// Whether the rows are still those of the query before.
    pub fn stale(&self) -> bool {
        self.search.stale()
    }

    pub fn results(&self) -> &Results {
        self.search.results()
    }

    /// The hit on a row.
    pub fn hit(&self, row: usize) -> Option<(&FileHits, &Hit)> {
        let Some(Row::Hit(file, hit)) = self.rows.get(row) else {
            return None;
        };
        let file = &self.results().files[*file];
        Some((file, &file.lines[*hit]))
    }

    /// The row of the hit in a file that is nearest to a line.
    pub fn find(&self, path: &Path, line: usize) -> Option<usize> {
        let far = |row: &usize| self.hit(*row).map(|(_, hit)| hit.line.abs_diff(line));
        let here = |row: &usize| self.hit(*row).is_some_and(|(file, _)| *file.path == *path);
        (0..self.rows.len()).filter(here).min_by_key(far)
    }

    /// The hit row nearest to `row`, looking down first, or up first.
    pub fn nearest(&self, row: usize, down: bool) -> usize {
        let last = self.rows.len().saturating_sub(1);
        let row = row.min(last);
        let is_hit = |row: &usize| matches!(self.rows.get(*row), Some(Row::Hit(..)));
        let below = (row..self.rows.len()).find(is_hit);
        let above = (0..=row).rev().find(is_hit);
        let found = if down {
            below.or(above)
        } else {
            above.or(below)
        };
        found.unwrap_or(0)
    }
}
