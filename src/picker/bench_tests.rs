//! Not run by default: how long a real tree takes, and what it answers.
//! `PICA_TREE=/some/folder PICA_ASK="clip,work/pers" cargo test --release
//! picker::bench -- --ignored --nocapture`
use super::{index::Walk, order, rank};
use std::{
    collections::HashSet,
    path::Path,
    time::{Duration, Instant},
};

#[test]
#[ignore = "measures a tree named by PICA_TREE"]
fn a_tree() {
    let root = std::env::var("PICA_TREE").unwrap_or_else(|_| ".".into());
    let root = std::fs::canonicalize(root).unwrap();
    let start = Instant::now();
    let walk = Walk::start(root, HashSet::new());
    while !walk.wait(Duration::from_millis(1)) {}
    let walked = start.elapsed();
    let mut files = walk.take().files;
    let start = Instant::now();
    files.sort_by(order::plain);
    println!(
        "{} files walked in {walked:?}, sorted in {:?}",
        files.len(),
        start.elapsed()
    );
    let position: Vec<u32> = (0..files.len() as u32).collect();
    for ask in std::env::var("PICA_ASK").unwrap_or_default().split(',') {
        let query = rank::Query::new(ask);
        if query.is_empty() {
            continue;
        }
        let mut found = vec![];
        let mut times: Vec<Duration> = (0..9)
            .map(|_| {
                let start = Instant::now();
                found = rank::rank(&files, &query, |_| rank::Signal::default(), &position);
                start.elapsed()
            })
            .collect();
        times.sort_unstable();
        let (best, middle) = (times[0], times[4]);
        println!("{ask:?}: {} in {best:?}, usually {middle:?}", found.len());
        for index in found.iter().take(6) {
            println!(
                "    {}",
                Path::new(files[*index as usize].path.as_ref()).display()
            );
        }
    }
}
