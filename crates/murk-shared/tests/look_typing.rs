//! The message box, slash commands and the actions of a jump list.

use murk_client::{App, Network};
use murk_core::{ConnState, Engine};
use murk_shared::commands::{self, Argument, Command};
use murk_shared::compose::{ASK_ABOVE, Style, ask_first, ignorable, preview, to_send, wrap};
use murk_shared::text::{Piece, Run};
use murk_shared::{actions, jump, themes};
use murk_store::Store;

/// `wrap` on text whose selection is written as `[...]`, with B for the bold code, R
/// for a reset and N for a new line.
fn bold(marked: &str) -> String {
    let codes = |s: &str| {
        s.replace('B', "\x02")
            .replace('R', "\x0f")
            .replace('N', "\n")
    };
    let units = |s: &str| s.encode_utf16().count();
    let start = marked.find('[').unwrap();
    let end = marked.find(']').unwrap() - 1;
    let text = codes(&marked.replace(['[', ']'], ""));
    let from = units(&text[..start]);
    let to = units(&text[..end]);
    let (out, a, b) = wrap(&text, from, to, Style::Bold);
    let out: Vec<u16> = out.encode_utf16().collect();
    let part = |r: &[u16]| String::from_utf16(r).unwrap();
    let all = format!(
        "{}[{}]{}",
        part(&out[..a]),
        part(&out[a..b]),
        part(&out[b..])
    );
    all.replace('\x02', "B")
        .replace('\x0f', "R")
        .replace('\n', "N")
}

#[test]
fn a_style_goes_around_the_selection_and_off_again() {
    for (before, after) in [
        ("a [b] c", "a B[b]B c"),
        (
            "\u{1f980} [\u{e9}\u{1f980}] c",
            "\u{1f980} B[\u{e9}\u{1f980}]B c",
        ),
        ("a []c", "a B[]Bc"),
    ] {
        assert_eq!(bold(before), after);
        assert_eq!(bold(after), before);
    }
    for (before, after) in [
        // The codes are in the selection.
        ("a [BbB] c", "a [b] c"),
        // Part of what is bold, partly bold, and next to it.
        ("Ba[b]cB", "BaB[b]BcB"),
        ("Ba[bB c]", "Ba[b c]B"),
        ("BaB[b]", "Ba[b]B"),
        ("[a BbB c]", "B[a b c]B"),
        // A reset and a new line end the style, which starts again after them.
        ("[aRb]", "B[aRBb]B"),
        ("[aNb]", "B[aNBb]B"),
        ("B[aNBb]B", "[aNb]"),
        // Not between a pair, though it looks like it.
        ("BaB[]BbB", "BaBB[]BBbB"),
    ] {
        assert_eq!(bold(before), after, "{before}");
    }
    let (text, a, b) = wrap("\u{1f980}x", 9, 1, Style::Italic);
    assert_eq!((text.as_str(), a, b), ("\x1d\u{1f980}x\x1d", 1, 4));
}

#[test]
fn many_lines_are_asked_about() {
    assert_eq!(ask_first("a\nb\nc\n\n \n", ASK_ABOVE), None);
    assert_eq!(ask_first("a\nb\n\nd", ASK_ABOVE), Some(4));
    assert_eq!(ask_first("/me a\nb\nc\nd", ASK_ABOVE), None);
    assert_eq!(ask_first("a\nb", 1), Some(2));
    assert_eq!(ask_first(" \n", 0), None);
    assert_eq!(to_send(" a \n\u{feff}"), " a");
}

#[test]
fn a_preview_is_what_will_be_seen() {
    assert_eq!(preview("plain\ntext || more"), None);
    assert_eq!(preview("/me *waves*"), None);
    let lines = preview("a *b\nc* ||d||\n\x02e\nf\n ").unwrap();
    let shown: Vec<String> = lines
        .iter()
        .map(|l| {
            let text = |r: &Run| r.pieces.iter().map(Piece::text).collect::<String>();
            l.iter().map(text).collect::<Vec<_>>().join("|")
        })
        .collect();
    // Formatting ends with its line, as it does when the lines are sent.
    assert_eq!(shown, ["a *b", "c* |d", "e", "f"]);
    assert!(lines[1][1].spoiler && lines[2][0].style.bold && !lines[3][0].style.bold);
}

/// The desktop uses this one too.
#[test]
fn spelling_leaves_irc_things_alone() {
    let nicks = vec!["Alice".to_string()];
    let t = "/join #rustlang see https://exmaple.com alice eBay x86 \u{1f980} typo";
    let ignored = |w: &str| {
        let start = t[..t.find(w).unwrap()].encode_utf16().count();
        ignorable(t, start, w.len(), &nicks)
    };
    for w in ["join", "rustlang", "exmaple", "alice", "eBay", "x"] {
        assert!(ignored(w), "{w}");
    }
    assert!(!ignored("typo") && !ignored("see"));
    assert!(ignorable(t, 9999, usize::MAX, &nicks));
}

fn command(name: &str, usage: &str) -> Command {
    Command {
        name: name.into(),
        usage: usage.into(),
    }
}

#[test]
fn commands_say_what_they_take() {
    use Argument::*;
    let all = commands::all(None, &[("update", "/update [check|install]")]);
    let of = |n: &str| all.iter().find(|c| c.name == n).unwrap();
    for (name, needs, takes) in [
        ("join", true, &[Channel, Text][..]),
        ("part", false, &[Channel, Text]),
        ("whois", true, &[Nick]),
        ("search", true, &[Text]),
        ("clear", false, &[]),
        ("update", false, &[Text]),
    ] {
        assert_eq!(of(name).needs_text(), needs, "{name}");
        assert_eq!(of(name).arguments(), takes, "{name}");
    }
    // What is known about a command agrees with its usage, so none was forgotten.
    for c in &all {
        let takes_any = c.usage.contains(['<', '[', '|']);
        assert_eq!(!c.arguments().is_empty(), takes_any, "{}", c.usage);
        assert!(!c.needs_text() || c.usage.contains('<'), "{}", c.usage);
    }
    // Commands of scripts have only their usage.
    let slap = command("slap", "/slap <nick> [#channel] [why]  (script)");
    assert!(slap.needs_text());
    assert_eq!(slap.arguments(), [Nick, Channel, Text]);
    assert!(!command("roll", "/roll [sides]").needs_text());

    let left = commands::without(all.clone(), &["update", "dcc", "quit", "search"]);
    // Search is in the list twice.
    assert_eq!(left.len(), all.len() - 5);
    assert!(commands::hints("/upd", left).is_empty());
}

#[test]
fn actions_are_those_of_the_desktop() {
    const QML: &str = include_str!("../../murk-gui/qml/CommandPalette.qml");
    let mut app = App::bare(Engine::new(), None, Default::default());
    let commands = [command("join", "/join <#channel>")];
    let all = actions::all(&app, &commands);

    let n = themes::themes().len();
    assert_eq!(all[0].title, "Theme: Murk");
    assert_eq!(all[n - 1].id, "theme:paper");
    // The desktop shows this list, so it has to know what each of them does.
    let places: Vec<&str> = all[n..all.len() - 1]
        .iter()
        .map(|a| a.id.as_str())
        .filter(|id| !id.contains(':'))
        .collect();
    for id in &places {
        assert!(QML.contains(&format!("case \"{id}\":")), "{id}");
    }
    assert_eq!(QML.matches("case \"").count(), places.len());
    let last = all.last().unwrap();
    assert_eq!((last.id.as_str(), last.weight), ("/join", jump::COMMAND));

    let applies = |app: &App, id: &str| {
        let all = actions::all(app, &[]);
        all.into_iter().find(|a| a.id == id).unwrap().applies
    };
    assert!(!applies(&app, "theme:murk") && applies(&app, "theme:paper"));
    assert!(!applies(&app, "layout:cozy") && applies(&app, "layout:compact"));
    assert!(!applies(&app, "search") && !applies(&app, "explore"));
    app.store = Some(Store::in_memory().unwrap());
    let net = Network {
        name: "Test".into(),
        state: ConnState::Connected,
        nick: "murk".into(),
        detail: None,
    };
    app.networks.insert(1, net);
    app.config.ui.show_joins_parts = false;
    assert!(applies(&app, "search") && applies(&app, "explore"));
    let shown = actions::all(&app, &[]);
    assert!(shown.iter().any(|a| a.title == "Show joins and parts"));
}

#[test]
fn actions_are_found_like_on_the_desktop() {
    let app = App::bare(Engine::new(), None, Default::default());
    let all = actions::all(&app, &commands::all(None, &[]));
    let entries: Vec<_> = all.iter().map(|a| a.entry()).collect();
    for q in ["", "th", "me", "sea", "compact"] {
        let found = actions::filter(q, &all);
        let want = jump::rank(q, &entries);
        assert_eq!(found[..want.len()], want, "{q}");
    }
    // Among conversations, as one list.
    use actions::Found::*;
    let talks = ["#compact", "#murk"].map(|label| jump::Entry {
        label: label.into(),
        weight: jump::UNREAD,
    });
    let at = |id: &str| Action(all.iter().position(|a| a.id == id).unwrap());
    let found = actions::find("compact", &talks, &all);
    assert_eq!(found, [Conversation(0), at("layout:compact")]);
    assert_eq!(actions::find(" upgrade", &talks, &all), [at("update")]);
    let first = actions::find("", &talks, &all);
    assert_eq!(first[..2], [Conversation(0), Conversation(1)]);
    assert_eq!(first.len(), jump::SHOWN);

    let ids = |q: &str| -> Vec<&str> {
        let found = actions::filter(q, &all).into_iter();
        found.map(|i| all[i].id.as_str()).collect()
    };
    assert_eq!(ids(" upgrade "), ["update"]);
    assert_eq!(ids("colours").len(), 7);
    assert!(ids("zzz").is_empty());
    assert_eq!(actions::typed_command(" /join #a "), Some("/join #a"));
    assert_eq!(actions::typed_command("join"), None);
}
