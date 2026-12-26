//! An ignore mask with a `!` used to match nobody.

mod rig;
use rig::*;

#[tokio::test]
async fn an_ignore_mask_can_name_user_and_host() {
    let mut r = Rig::new();
    r.app.config.ignore = vec!["*!*@spam.example".into(), "eve!*@*".into()];
    let (id, mut s) = r.in_channel().await;
    s.say(":bob!b@spam.example PRIVMSG #a :one").await;
    s.say(":eve!e@h PRIVMSG #a :two").await;
    s.say(":bob!b@spam.example PRIVMSG murk :\x01DCC SEND a.txt 16909060 5000 10\x01")
        .await;
    s.say(":bob!b@home.example PRIVMSG #a :three").await;
    r.sync(&mut s).await;
    let a = r.app.find(id, Some("#a")).unwrap();
    assert_eq!(r.texts(a).last(), Some(&"three"));
    assert!(!r.texts(a).iter().any(|t| ["one", "two"].contains(t)));
    assert_eq!(r.app.find(id, Some("bob")), None);
}
