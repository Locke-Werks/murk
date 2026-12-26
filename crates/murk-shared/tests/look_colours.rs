//! Themes, nick colours and initials.

use murk_shared::text::{NICK_CONTRAST, initials, nick_color, nick_tone, readable};
use murk_shared::themes::{Color, Theme, contrast, theme, themes};
use std::collections::{BTreeSet, HashSet};

const QML: &str = include_str!("../../murk-gui/qml/Theme.qml");

/// `key: value` pairs of one palette, as they are written, sorted.
fn written(id: &str) -> Vec<(String, String)> {
    let start = QML.find(&format!("\"{id}\": {{")).unwrap();
    let block = &QML[start..];
    let block = &block[block.find('{').unwrap() + 1..block.find('}').unwrap()];
    // The one list has commas of its own.
    let (head, tail) = block.split_once("fog: [").unwrap();
    let (fog, tail) = tail.split_once(']').unwrap();
    let mut out = vec![("fog".to_string(), fog.replace('"', ""))];
    for pair in head.split(',').chain(tail.split(',')) {
        if let Some((k, v)) = pair.split_once(':') {
            out.push((k.trim().into(), v.trim().trim_matches('"').into()));
        }
    }
    out.sort();
    out
}

fn ours(t: &Theme) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = [
        ("label", t.name.to_string()),
        ("dark", t.dark.to_string()),
        ("bg", t.bg.to_string()),
        ("panel", t.panel.to_string()),
        ("raised", t.raised.to_string()),
        ("hover", t.hover.to_string()),
        ("line", t.line.to_string()),
        ("text", t.text.to_string()),
        ("sub", t.sub.to_string()),
        ("faint", t.faint.to_string()),
        ("accent", t.accent.to_string()),
        ("accent2", t.accent2.to_string()),
        ("hl", t.hl.to_string()),
        ("ok", t.ok.to_string()),
        ("warn", t.warn.to_string()),
        ("bad", t.bad.to_string()),
        ("fog", t.fog.map(|c| c.to_string()).join(", ")),
        ("mono", t.mono.to_string()),
    ]
    .map(|(k, v)| (k.to_string(), v))
    .into();
    out.sort();
    out
}

#[test]
fn themes_are_those_of_the_desktop() {
    let order = QML.split_once("property var order: [").unwrap().1;
    let order: Vec<&str> = order
        .split_once(']')
        .unwrap()
        .0
        .split(',')
        .map(|s| s.trim().trim_matches('"'))
        .collect();
    let ids: Vec<&str> = themes().iter().map(|t| t.id).collect();
    assert_eq!(ids, order);
    assert_eq!(QML.matches("label: \"").count(), ids.len());
    for t in themes() {
        assert_eq!(ours(t), written(t.id), "{}", t.id);
    }
    assert_eq!(theme("paper").name, "Paper");
    assert_eq!(theme("gone").id, "murk");
}

#[test]
fn contrast_is_that_of_wcag() {
    let c = |s| Color::parse(s).unwrap();
    assert!((contrast(c("#000000"), c("#ffffff")) - 21.0).abs() < 1e-9);
    assert_eq!(contrast(c("#123456"), c("#123456")), 1.0);
    // The usual example of a grey that just passes on white.
    let grey = contrast(c("#ffffff"), c("#767676"));
    assert!((4.54..4.55).contains(&grey), "{grey}");
    assert_eq!(Color::parse("#12345"), None);
    assert_eq!(Color::parse("+123456"), None);
}

#[test]
fn nicks_get_three_tones_readable_on_every_theme() {
    let nicks: Vec<String> = (0..400).map(|n| format!("nick{n}")).collect();
    for t in themes() {
        let tones: HashSet<Color> = nicks.iter().map(|n| nick_tone(n, t)).collect();
        for c in &tones {
            assert!(contrast(*c, t.bg) >= NICK_CONTRAST, "{c} on {}", t.id);
        }
        assert!(tones.len() >= 30, "{}: {}", t.id, tones.len());
    }
    let murk = theme("murk");
    assert_eq!(nick_tone("Tony", murk), nick_tone("tony", murk));
    let same = nicks
        .iter()
        .filter(|n| nick_tone(n, murk).to_string() == nick_color(n))
        .count();
    // One tone in three is the colour as it is.
    assert!((90..180).contains(&same), "{same}");
}

#[test]
fn the_tones_have_the_numbers_they_should() {
    // Black asks for no more lightness here, so the tones are seen as they are.
    let mut t = theme("murk").clone();
    t.bg = Color(0);
    let base = Color(0x89dceb);
    let got: BTreeSet<String> = (0..2000)
        .map(|i| format!("x{i}"))
        .filter(|x| nick_color(x) == base.to_string())
        .map(|x| nick_tone(&x, &t).to_string())
        .collect();
    // hsl(189.2, 71.0%, 72.9%), then (189.2, 49.7%, 60.9%) and (203.2, 44.0%, 52.9%).
    let want = ["#5293bc", "#6abecd", "#89dceb"];
    assert_eq!(got, want.map(String::from).into());
}

#[test]
fn a_colour_moves_away_from_the_background() {
    let pink = Color(0xf5c2e7);
    assert_eq!(readable(pink, Color(0x0b0d14), 5.0), pink);
    let paper = theme("paper").bg;
    let dark = readable(pink, paper, 5.0);
    assert!((5.0..5.5).contains(&contrast(dark, paper)));
    // More than there is ends at black instead of never.
    assert_eq!(readable(Color(0x333333), Color(0x777777), 9.0), Color(0));
}

#[test]
fn initials_are_the_first_and_last_letter() {
    for (nick, want) in [
        ("Tony", "Ty"),
        ("Tow", "Tw"),
        ("Ton", "Tn"),
        ("_[bob]_", "Bb"),
        ("aRCHON99", "An"),
        ("x", "X"),
        ("x86", "X"),
        ("1337", "17"),
        ("7", "7"),
        ("\u{e9}lan", "\u{c9}n"),
        ("\u{df}a", "\u{df}a"),
        ("__", "?"),
        ("", "?"),
    ] {
        assert_eq!(initials(nick), want, "{nick}");
    }
}
