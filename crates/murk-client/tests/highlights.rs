//! Highlight words used to match inside other words, and never notified.

mod rig;
use rig::*;

#[tokio::test]
async fn a_highlight_word_is_a_whole_word() {
    let mut r = Rig::new();
    r.app.config.ui.highlights = vec!["art".into(), "Ärger".into()];
    let (id, mut s) = r.in_channel().await;
    for text in ["a party started", "modern \x02Art\x02!", "nur ärger"] {
        s.say(&format!(":bob!b@h PRIVMSG #a :{text}")).await;
    }
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    let marked: Vec<bool> = r.app.buffers[a]
        .lines
        .iter()
        .filter(|l| l.sender.as_deref() == Some("bob"))
        .map(|l| l.highlight)
        .collect();
    assert_eq!(marked, [false, true, true]);
}

#[tokio::test]
async fn a_highlight_word_raises_an_alert() {
    let mut r = Rig::new();
    r.app.config.ui.highlights = vec!["coffee".into()];
    let (_, mut s) = r.in_channel().await;
    s.say(":bob!b@h PRIVMSG #a :coffee, anyone?").await;
    r.sync(&mut s).await;
    assert_eq!(r.app.alerts.len(), 1);
    assert_eq!(r.app.alerts[0].text, "coffee, anyone?");
}
