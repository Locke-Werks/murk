//! Changing settings by name, ignoring people, and aliases.

use murk_client::app::mask_matches;
use murk_config::{Config, Previews};
use murk_shared::settings::*;

#[test]
fn values_come_as_json_or_plain_text() {
    let mut c = Config::default();
    for (key, value) in [
        ("theme", "\"mocha\""),
        ("themeLight", "paper"),
        ("layout", "\"compact\""),
        ("fontSize", "99"),
        ("showJoinsParts", "false"),
        ("nicklist", "false"),
        ("notifyDesktop", "false"),
        ("notifySound", "false"),
        ("updateCheck", "false"),
        ("hideTyping", "true"),
        ("logMaxDays", "30"),
        ("logMaxMb", "500"),
        (
            "highlights",
            r#"[" rust ", "", "a\"b\\", "\u00e9\ud83d\ude00"]"#,
        ),
        ("hiddenWords", "spoiler, ,two words"),
    ] {
        set(&mut c, key, value).unwrap();
    }
    let s = settings(&c);
    assert_eq!((s.theme.as_str(), s.layout.as_str()), ("mocha", "compact"));
    assert_eq!(s.theme_light.as_deref(), Some("paper"));
    assert_eq!(s.font_size, 24);
    let off = [
        s.show_joins_parts,
        s.nicklist,
        s.notify_desktop,
        s.notify_sound,
        s.update_check,
    ];
    assert_eq!(off, [false; 5]);
    assert!(s.hide_typing);
    assert_eq!((s.log_max_days, s.log_max_mb), (Some(30), Some(500)));
    assert_eq!(s.highlights, ["rust", "a\"b\\", "é😀"]);
    assert_eq!(s.hidden_words, ["spoiler", "two words"]);

    for (key, value) in [
        ("themeLight", "null"),
        ("hideTyping", "false"),
        ("logMaxDays", "0"),
        ("logMaxMb", ""),
        ("hiddenWords", "[]"),
        ("fontSize", "1"),
    ] {
        set(&mut c, key, value).unwrap();
    }
    assert_eq!(c.ui.font_size, 8);
    assert_eq!((c.ui.theme_light.as_ref(), c.ui.hide_typing), (None, false));
    assert_eq!(c.log, Default::default());
    assert!(c.ui.hidden_words.is_empty());
}

#[test]
fn a_bad_value_changes_nothing() {
    let mut c = Config::default();
    for (key, value) in [
        ("fontSize", "big"),
        ("nicklist", "yes"),
        ("theme", "\"open"),
        ("highlights", "[\"a\" \"b\"]"),
        ("highlights", "[1]"),
        ("highlights", "[\"a\""),
        ("previews", "sometimes"),
        ("logMaxDays", "-3"),
        ("nothing", "1"),
    ] {
        assert!(set(&mut c, key, value).is_err(), "{key} {value}");
    }
    assert_eq!(c, Config::default());
}

#[test]
fn previews_and_inline_media_stay_in_step() {
    let mut c = Config::default();
    // Who only knows the switch does not get the new key.
    set(&mut c, "inlineMedia", "false").unwrap();
    assert_eq!((c.ui.previews, previews(&c)), (None, Previews::Never));
    for (value, want, media) in [
        ("unmetered", Previews::Unmetered, true),
        ("never", Previews::Never, false),
        ("always", Previews::Always, true),
    ] {
        set(&mut c, "previews", value).unwrap();
        assert_eq!((previews(&c), c.ui.inline_media), (want, media));
    }
    set(&mut c, "inlineMedia", "false").unwrap();
    assert_eq!(c.ui.previews, Some(Previews::Never));
    set(&mut c, "inlineMedia", "true").unwrap();
    assert_eq!(c.ui.previews, Some(Previews::Always));
    // An older version has switched it off since.
    c.ui.inline_media = false;
    assert_eq!(settings(&c).previews, Previews::Never);
}

#[test]
fn what_is_ignored_is_matched() {
    let mut c = Config::default();
    assert!(add_ignore(&mut c, " Eve "));
    assert!(!add_ignore(&mut c, "eve"));
    assert!(add_ignore(&mut c, "*@spam.example"));
    assert!(add_ignore(&mut c, "bob!*@home.example"));
    assert!(!add_ignore(&mut c, " ") && !add_ignore(&mut c, "a b"));
    let ignored = |c: &Config, who: &str| c.ignore.iter().any(|m| mask_matches(m, who));
    // The host is not always known.
    assert!(ignored(&c, "eve!e@h") && ignored(&c, "eve!"));
    assert!(ignored(&c, "zed!z@spam.example"));
    assert!(ignored(&c, "bob!b@home.example") && !ignored(&c, "bob!b@work.example"));
    assert!(!ignored(&c, "evelyn!e@h"));

    assert!(remove_ignore(&mut c, "*@SPAM.example"));
    assert!(!ignored(&c, "zed!z@spam.example"));
    assert!(!remove_ignore(&mut c, "nobody"));
    // Written by hand, in a form that matches nobody.
    c.ignore = vec!["x@y".into()];
    assert!(remove_ignore(&mut c, "x@y"));
}

#[test]
fn aliases_are_found_the_way_commands_are_looked_up() {
    let mut c = Config::default();
    c.aliases.insert("Hi".into(), "old".into());
    set_alias(&mut c, "/HI", Some(" /say hello $1 ")).unwrap();
    assert_eq!(c.aliases.len(), 1);
    assert_eq!(c.aliases["hi"], "/say hello $1");
    for (name, body) in [("", "x"), ("a b", "x"), ("a", " "), ("a", "x\n/quit")] {
        assert!(set_alias(&mut c, name, Some(body)).is_err());
    }
    assert_eq!(c.aliases.len(), 1);
    set_alias(&mut c, "hi", None).unwrap();
    assert!(c.aliases.is_empty());
}
