//! When a message leaves, and what may take its place.
use super::*;
use std::time::Duration;

fn press(app: &mut App, code: KeyCode) {
    app.handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

#[test]
fn a_word_leaves_with_the_next_key_or_after_a_few_seconds() {
    let mut app = App::new("one two".into(), None, true);
    app.inform("Copied");
    press(&mut app, KeyCode::Right);
    assert!(app.message.is_empty());
    app.inform("Copied");
    // The time runs from when it could first be read.
    assert!(!app.expire_message());
    app.age_message(Duration::from_secs(3));
    assert!(!app.expire_message());
    assert_eq!(app.message, "Copied");
    app.age_message(Duration::from_secs(2));
    assert!(app.expire_message() && app.message.is_empty());
    assert!(!app.expire_message());
    // Said again, it has its whole time again.
    app.inform("Copied");
    app.message_drawn();
    assert!(!app.expire_message());
}

#[test]
fn a_problem_waits_until_it_was_seen_and_a_key_was_pressed() {
    let mut app = App::new("one two".into(), None, true);
    app.problem("Not saved");
    press(&mut app, KeyCode::Char('x'));
    app.message_drawn();
    press(&mut app, KeyCode::Char('y'));
    assert_eq!(app.message, "Not saved");
    app.inform("Copied");
    app.news("Changed on disk");
    assert_eq!(app.message, "Not saved");
    app.age_message(Duration::from_secs(600));
    assert!(!app.expire_message() && app.message_is_error);
    press(&mut app, KeyCode::Char('z'));
    assert!(app.message.is_empty() && !app.message_is_error);
    // Esc is a wish to be rid of it, however new it is.
    app.problem("Not saved");
    press(&mut app, KeyCode::Esc);
    assert!(app.message.is_empty() && !app.message_is_error);
}

#[test]
fn news_nobody_asked_for_can_be_read_while_typing_and_leaves_by_itself() {
    let mut app = App::new("one two".into(), None, true);
    app.news("Changed on disk");
    app.message_drawn();
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(app.message, "Changed on disk");
    app.age_message(Duration::from_secs(2));
    press(&mut app, KeyCode::Char('x'));
    assert!(app.message.is_empty());
    app.news("Changed on disk");
    app.age_message(Duration::from_secs(5));
    assert!(app.expire_message() && app.message.is_empty());
    // What the user does next has the line at once.
    app.news("Changed on disk");
    app.inform("Copied");
    assert_eq!(app.message, "Copied");
}

#[test]
fn a_message_names_the_users_own_key_for_the_commands_or_none() {
    let mut app = App::new(String::new(), None, true);
    assert_eq!(app.next_step("save as"), " · Ctrl+E to save as");
    app.custom_keys = Some(("Alt+P".into(), String::new(), String::new()));
    assert_eq!(app.next_step("save as"), " · Alt+P to save as");
    app.custom_keys = Some((String::new(), "F1".into(), String::new()));
    assert_eq!(app.next_step("save as"), "");
}
