//! Which file host an upload goes to, and what the user hears when there is none.

#[path = "../../murk-client/tests/rig/mod.rs"]
mod rig;

use murk_config::{SaslConfig, Secret};
use murk_proto::filehost::{Auth, MAX_BYTES};
use murk_shared::upload::{self, Refused, Source, Target};
use rig::Rig;

const OWN: &str = "https://irc.example/upload";
const SET: &str = "http://files.example/up";

fn keyring(key: &str) -> Secret {
    Secret::Keyring {
        keyring: key.into(),
    }
}

fn login(r: &mut Rig, password: Secret) {
    r.app.config.networks[0].sasl = Some(SaslConfig::Plain {
        username: "me".into(),
        password,
    });
}

/// Connected to a server that announces `token`. The login is set only afterwards, as
/// the scripted server does not speak SASL.
async fn on(token: &str) -> (Rig, rig::Server) {
    let mut r = Rig::new();
    let (_, mut s) = r.connect().await;
    s.say(&format!(
        ":srv 005 murk {token} :are supported by this server"
    ))
    .await;
    r.sync(&mut s).await;
    (r, s)
}

/// What both questions say, as text.
fn refusal(r: &Rig) -> (bool, String) {
    let why = upload::target(&r.app, 0).unwrap_err();
    (upload::ready(&r.app, 0), why.to_string())
}

#[tokio::test]
async fn the_networks_own_host_comes_first() {
    for key in ["draft/FILEHOST", "soju.im/FILEHOST"] {
        let (mut r, _s) = on(&format!("{key}={OWN}")).await;
        r.app.config.upload.url = Some(SET.into());
        // Its host takes only a login, so without one the settings are used.
        assert_eq!(upload::target(&r.app, 0).unwrap().source, Source::Settings);
        login(&mut r, Secret::Inline("pw".into()));
        assert!(upload::ready(&r.app, 0));
        assert_eq!(
            upload::target(&r.app, 0),
            Ok(Target {
                endpoint: OWN.into(),
                auth: Auth::Basic {
                    user: "me".into(),
                    pass: "pw".into(),
                },
                max: MAX_BYTES,
                source: Source::Server,
            })
        );
        // A password that cannot be read is told, not worked around.
        login(&mut r, keyring("Test/sasl"));
        assert_eq!(
            refusal(&r),
            (
                true,
                "Could not read the Test password: keyring: No matching entry found in secure storage"
                    .into()
            )
        );
    }
}

#[tokio::test]
async fn a_host_that_needs_a_login_says_so() {
    let (r, _s) = on(&format!("draft/FILEHOST={OWN}")).await;
    let network = "Test".to_string();
    assert_eq!(
        upload::target(&r.app, 0),
        Err(Refused::LoginNeeded { network })
    );
    let (ready, why) = refusal(&r);
    assert!(!ready);
    assert_eq!(
        why,
        "Test has a file host, but uploading to it needs this network's SASL PLAIN login. \
         Set the account and password in the network editor."
    );
}

#[tokio::test]
async fn a_password_is_not_sent_to_a_host_without_https() {
    let (mut r, _s) = on("draft/FILEHOST=http://irc.example/upload").await;
    login(&mut r, Secret::Inline("pw".into()));
    assert_eq!(upload::target(&r.app, 0), Err(Refused::NoHost));
}

#[tokio::test]
async fn the_settings_are_for_every_other_network() {
    let (mut r, _s) = on("NETWORK=Test").await;
    let none = "This network has no file host. Set [upload] in the config to share files here.";
    assert_eq!(refusal(&r), (false, none.into()));
    r.app.config.upload.url = Some(" ".into());
    assert_eq!(refusal(&r), (false, none.into()));

    r.app.config.upload.url = Some(SET.into());
    let mut want = Target {
        endpoint: SET.into(),
        auth: Auth::None,
        max: MAX_BYTES,
        source: Source::Settings,
    };
    assert!(upload::ready(&r.app, 0));
    assert_eq!(upload::target(&r.app, 0).as_ref(), Ok(&want));
    r.app.config.upload.token = Some(Secret::Inline("tok".into()));
    want.auth = Auth::Bearer("tok".into());
    assert_eq!(upload::target(&r.app, 0).as_ref(), Ok(&want));
    r.app.config.upload.token = Some(keyring("files"));
    assert_eq!(
        refusal(&r),
        (
            true,
            "Could not read the upload token: keyring: No matching entry found in secure storage"
                .into()
        )
    );
}

#[test]
fn the_url_goes_after_what_is_written() {
    assert_eq!(upload::message("https://h/1", ""), "https://h/1");
    assert_eq!(upload::message("https://h/1", "look:"), "look: https://h/1");
    assert_eq!(upload::message("https://h/1", "look "), "look https://h/1");
}

#[test]
fn sizes() {
    assert_eq!(upload::check(0, 10), Err("the file is empty".into()));
    assert_eq!(upload::check(10, 10), Ok(()));
    assert_eq!(
        upload::check(501 << 20, MAX_BYTES),
        Err("the file is 525 MB; the limit is 524 MB".into())
    );
}
