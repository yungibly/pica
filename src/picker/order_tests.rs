use super::*;
use std::path::Path;

fn files(names: &[&str]) -> Vec<File> {
    names
        .iter()
        .map(|name| File::new(Path::new(name), 0))
        .collect()
}

fn opened(weight: f64) -> Signal {
    Signal {
        changed: None,
        opened: weight,
    }
}

#[test]
fn the_plain_order_is_shallow_first_and_dot_files_after_the_others() {
    let mut files = files(&[
        "src/b.rs",
        ".github/ci.yml",
        "src/A.rs",
        ".gitignore",
        "README.md",
        "src/deep/a.rs",
        "Cargo.toml",
    ]);
    files.sort_by(plain);
    let names: Vec<_> = files.iter().map(|file| file.path.as_ref()).collect();
    assert_eq!(
        names,
        [
            "Cargo.toml",
            "README.md",
            ".gitignore",
            "src/A.rs",
            "src/b.rs",
            ".github/ci.yml",
            "src/deep/a.rs",
        ]
    );
}

#[test]
fn changes_come_first_then_habits_then_the_rest() {
    let plain: Vec<u32> = (0..10).collect();
    let signals = HashMap::from([(7, opened(0.5)), (2, opened(3.0)), (9, opened(1.0))]);
    assert_eq!(
        before_typing(&plain, &[4, 9], &[], &signals, None),
        [4, 9, 2, 7, 0, 1, 3, 5, 6, 8]
    );
    // The rest by when somebody changed them, as far as that is known.
    assert_eq!(
        before_typing(&plain, &[4, 9], &[4, 8, 9, 2, 5], &signals, None),
        [4, 9, 2, 7, 8, 5, 0, 1, 3, 6]
    );
    assert_eq!(
        before_typing(&plain, &[], &[8, 5], &HashMap::new(), Some(8))[..3],
        [5, 0, 1]
    );
    // Nothing stands out: the plain order.
    assert_eq!(
        before_typing(&plain, &[], &[], &HashMap::new(), None),
        plain
    );
}

#[test]
fn many_changes_leave_the_files_the_user_lives_in_near_the_top() {
    let plain: Vec<u32> = (0..100).collect();
    let changed: Vec<u32> = (50..90).collect();
    let signals = HashMap::from([(3, opened(9.0)), (51, opened(9.5))]);
    let order = before_typing(&plain, &changed, &[], &signals, None);
    assert_eq!(order[..7], [50, 51, 52, 53, 54, 3, 55]);
    // The other changes come next, newest first, and then the rest.
    assert_eq!(order[39..43], [88, 89, 0, 1]);
    assert_eq!(order.len(), 100);
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, plain);
}

#[test]
fn the_file_in_front_of_the_user_is_never_first() {
    let plain: Vec<u32> = (0..4).collect();
    let signals = HashMap::from([(2, opened(9.0)), (3, opened(1.0))]);
    // Just saved and opened most, it still waits with the rest.
    assert_eq!(
        before_typing(&plain, &[2], &[], &signals, Some(2)),
        [3, 0, 1, 2]
    );
    // First of the rest, it gives way.
    assert_eq!(
        before_typing(&plain, &[], &[], &HashMap::new(), Some(0)),
        [1, 0, 2, 3]
    );
    // The only file there is.
    assert_eq!(
        before_typing(&[0], &[0], &[], &HashMap::new(), Some(0)),
        [0]
    );
    let mut found = [5, 6];
    yield_first(&mut found, Some(5));
    assert_eq!(found, [6, 5]);
    yield_first(&mut found, Some(5));
    assert_eq!(found, [6, 5]);
}
