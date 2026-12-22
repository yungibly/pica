//! The order files are listed in before anything is typed: those that just
//! changed, those the user keeps coming back to, then all the others, by when
//! somebody last changed them where that is known.
use super::{index::File, rank::Signal};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

/// The most changed files that go before the ones the user lives in.
const CHANGED: usize = 5;
/// The most of those that go before the rest of the changed ones.
const OFTEN: usize = 8;

/// Files nearest the root first, dot files after the others, then by name.
pub fn plain(a: &File, b: &File) -> Ordering {
    a.depth
        .cmp(&b.depth)
        .then_with(|| a.hidden.cmp(&b.hidden))
        .then_with(|| compare(&a.path, &b.path))
}

fn compare(a: &str, b: &str) -> Ordering {
    let same = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a.as_bytes()[same..], &b.as_bytes()[same..]);
    let fold = |byte: &u8| byte.to_ascii_lowercase();
    a.iter().map(fold).cmp(b.iter().map(fold)).then(a.cmp(b))
}

/// All of `plain`, with the files that stand out moved to the front.
/// `changed` lists what somebody just changed, newest first, and `earlier` what
/// somebody changed at any time. The file in front of the user, `current`,
/// never leads.
pub fn before_typing(
    plain: &[u32],
    changed: &[u32],
    earlier: &[u32],
    signals: &HashMap<u32, Signal>,
    current: Option<u32>,
) -> Vec<u32> {
    let others = |file: &u32| Some(*file) != current;
    let changed: Vec<u32> = changed.iter().copied().filter(others).collect();
    let (newest, older) = changed.split_at(changed.len().min(CHANGED));
    let mut often: Vec<(u32, f64)> = signals
        .iter()
        .filter(|(file, signal)| signal.opened > 0.0 && others(file) && !newest.contains(file))
        .map(|(file, signal)| (*file, signal.opened))
        .collect();
    often.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let often: Vec<u32> = often.into_iter().map(|(file, _)| file).collect();
    let (most, less) = often.split_at(often.len().min(OFTEN));
    let mut order = Vec::with_capacity(plain.len());
    let mut listed = HashSet::new();
    let earlier: Vec<u32> = earlier.iter().copied().filter(others).collect();
    let leading = [newest, most, older, less, &earlier].concat();
    order.extend(leading.into_iter().filter(|file| listed.insert(*file)));
    order.extend(plain.iter().copied().filter(|file| !listed.contains(file)));
    yield_first(&mut order, current);
    order
}

/// Whoever opens the picker wants another file than the one they are in.
pub fn yield_first(order: &mut [u32], current: Option<u32>) {
    if order.len() > 1 && Some(order[0]) == current {
        order.swap(0, 1);
    }
}

#[cfg(test)]
#[path = "order_tests.rs"]
mod tests;
