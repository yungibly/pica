//! The order files are listed in before anything is typed: those that just
//! changed, those the user keeps coming back to, then all the others.
use super::{index::File, rank::Signal};
use std::{cmp::Ordering, collections::HashMap};

/// The most changed files that go before the ones the user lives in.
const CHANGED: usize = 5;

/// Files nearest the root first, dot files after the others, then by name.
pub fn plain(a: &File, b: &File) -> Ordering {
    a.depth
        .cmp(&b.depth)
        .then_with(|| a.hidden.cmp(&b.hidden))
        .then_with(|| compare(&a.path, &b.path))
}

fn compare(a: &str, b: &str) -> Ordering {
    a.bytes()
        .map(|byte| byte.to_ascii_lowercase())
        .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()))
        .then_with(|| a.cmp(b))
}

/// All of `plain`, with the files that stand out moved to the front.
/// `changed` lists what somebody changed, newest first. The file in front of
/// the user, `current`, never leads.
pub fn before_typing(
    plain: &[u32],
    changed: &[u32],
    signals: &HashMap<u32, Signal>,
    current: Option<u32>,
) -> Vec<u32> {
    let others = |file: &u32| Some(*file) != current;
    let mut order: Vec<u32> = changed
        .iter()
        .copied()
        .filter(others)
        .take(CHANGED)
        .collect();
    let mut often: Vec<(u32, f64)> = signals
        .iter()
        .filter(|(file, signal)| signal.opened > 0.0 && others(file) && !order.contains(file))
        .map(|(file, signal)| (*file, signal.opened))
        .collect();
    often.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    order.extend(often.into_iter().map(|(file, _)| file));
    let leading: std::collections::HashSet<u32> = order.iter().copied().collect();
    order.extend(plain.iter().copied().filter(|file| !leading.contains(file)));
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
