use crate::style::{pad_right, strip_ansi, wrap_lines, Role, Style, Symbol};

#[test]
fn no_color_disables_color_only_not_unicode_symbols() {
    let s = Style::from_flags(true, true, false, true);
    assert!(!s.color);
    assert!(s.unicode);
    let badge = s.badge(Symbol::Unpushed, "2 ahead");
    assert_eq!(badge, "↑ 2 ahead");
    assert!(!badge.contains('\x1b'));
}

#[test]
fn non_tty_and_dumb_term_fall_back_to_plain_ascii() {
    for s in [
        Style::from_flags(false, false, false, true),
        Style::from_flags(true, false, true, true),
    ] {
        assert!(!s.color);
        assert!(!s.unicode);
        assert_eq!(s.badge(Symbol::Conflict, "conflict"), "[!] conflict");
        assert_eq!(s.badge(Symbol::FailingCi, "fail"), "[CI] fail");
        assert_eq!(s.badge(Symbol::Unpushed, "ahead"), "^ ahead");
        assert_eq!(s.badge(Symbol::Uncommitted, "dirty"), "* dirty");
        assert_eq!(s.badge(Symbol::Behind, "behind"), "v behind");
        assert_eq!(s.badge(Symbol::Clean, "clean"), "ok clean");
        assert_eq!(s.badge(Symbol::Error, "error"), "ERR error");
    }
    let non_utf8_tty = Style::from_flags(true, false, false, false);
    assert!(non_utf8_tty.color);
    assert!(!non_utf8_tty.unicode);
}

#[test]
fn color_and_unicode_are_enabled_on_utf8_tty() {
    let s = Style::from_flags(true, false, false, true);
    assert!(s.color);
    assert!(s.unicode);
    let badge = s.badge(Symbol::Clean, "clean");
    assert!(badge.starts_with("\x1b[32m✓ clean\x1b[0m"));
    assert_eq!(s.paint("note", Role::Dim), "\x1b[2mnote\x1b[0m");
    assert!(!Style::plain().color && !Style::plain().unicode);
}

#[test]
fn paint_untrusted_sanitizes_before_adding_color() {
    let s = Style::from_flags(true, false, false, true);
    let hostile = "repo\x1b[31m\u{202e}name";
    let painted = s.paint_untrusted(hostile, Role::Yellow);
    assert_eq!(painted, "\x1b[33mrepo?[31m?name\x1b[0m");
    assert_eq!(strip_ansi(&painted), "repo?[31m?name");
    assert!(!painted.contains('\u{202e}'));
}

#[test]
fn badge_padded_aligns_on_plain_width_ignoring_ansi_bytes() {
    let color = Style::from_flags(true, false, false, true);
    let plain = Style::from_flags(false, true, false, true);
    let a = color.badge_padded(Symbol::Unpushed, "ahead", 12);
    let b = plain.badge_padded(Symbol::Unpushed, "ahead", 12);
    assert_eq!(strip_ansi(&a).chars().count(), 12);
    assert_eq!(b.chars().count(), 12);
    assert_eq!(pad_right("ab", 5), "ab   ");
}

#[test]
fn wrap_lines_fits_width_and_breaks_long_words() {
    let lines = wrap_lines("one two three four five six", 10);
    assert!(lines.iter().all(|l| l.chars().count() <= 10), "{lines:?}");
    assert_eq!(lines, vec!["one two", "three four", "five six"]);

    let long = wrap_lines("abcdefghijklmno", 6);
    assert_eq!(long, vec!["abcdef", "ghijkl", "mno"]);
}

#[test]
fn utf8_locale_detection_checks_utf8_substrings() {
    assert!(crate::style::is_utf8_locale("en_US.UTF-8"));
    assert!(crate::style::is_utf8_locale("C.utf8"));
    assert!(!crate::style::is_utf8_locale("C"));
    assert!(!crate::style::is_utf8_locale("POSIX"));
    let _ = crate::style::env_is_utf8();
}
