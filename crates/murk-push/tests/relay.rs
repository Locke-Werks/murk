mod rig;

use murk_push::config;
use rig::{Rig, TOPIC, URL, body, key, now, relay, serve, settings, token};
use serde_json::{Value, json};
use std::time::Duration;

#[tokio::test]
async fn a_message_goes_on_as_it_came() {
    let rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    let message: Vec<u8> = (0..2048u32).map(|n| (n * 7 % 251) as u8).collect();
    assert_eq!(rig.push(&address.path, &message).await, 201);
    rig.apple.reaches(1).await;
    let got = rig.apple.last();
    assert_eq!(got.token, token(1));
    assert_eq!(got.message(), message);
    assert_eq!(got.payload["aps"]["mutable-content"], 1);
    assert_eq!(got.payload["aps"]["alert"]["body"], "New message");
    assert_eq!(got.header("apns-topic"), TOPIC);
    assert_eq!(got.header("apns-push-type"), "alert");
    assert_eq!(got.header("apns-priority"), "10");
    let expires: u64 = got.header("apns-expiration").parse().unwrap();
    assert!(expires.abs_diff(now() + 604_800) < 10);
    rig.check_provider(&got, "PRODKEY");
    // The app finds its keys by this, from the address alone.
    let id = address.path.strip_prefix("/p/").unwrap();
    assert_eq!(got.payload["e"], murk_push::store::digest(id)[..16]);
    assert_eq!(rig.sandbox.count(), 0);
}

#[tokio::test]
async fn the_servers_test_is_quiet() {
    let rig = Rig::new().await;
    let address = rig.register_as(&token(1), "production").await;
    assert_eq!(rig.push(&address.path, &body(1)).await, 201);
    let got = rig.apple.last();
    assert_eq!(got.header("apns-push-type"), "background");
    assert_eq!(got.header("apns-priority"), "5");
    assert_eq!(got.payload["aps"], json!({ "content-available": 1 }));
    assert_eq!(rig.push(&address.path, &body(2)).await, 201);
    rig.apple.reaches(2).await;
    assert_eq!(rig.apple.last().header("apns-push-type"), "alert");
}

#[tokio::test]
async fn what_the_server_calls_unimportant_is_quiet() {
    let rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    let sent = rig
        .request(&address.path, &body(1))
        .header("urgency", "normal")
        .header("authorization", rig.signature());
    assert_eq!(sent.send().await.unwrap().status(), 201);
    rig.apple.reaches(1).await;
    assert_eq!(rig.apple.last().header("apns-push-type"), "background");
}

#[tokio::test]
async fn the_sandbox_is_another_apple() {
    let rig = Rig::new().await;
    let address = rig.register_as(&token(1), "sandbox").await;
    assert_eq!(rig.push(&address.path, &body(1)).await, 201);
    assert_eq!((rig.apple.count(), rig.sandbox.count()), (0, 1));
    rig.check_provider(&rig.sandbox.last(), "SANDKEY");
}

#[tokio::test]
async fn forged_pushes_are_refused() {
    let rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    let good = json!({ "aud": URL, "exp": now() + 3600 });
    let stranger = key().0;
    // A stranger's signature under the server's name.
    let borrowed = {
        let theirs = rig.signed(&stranger, good.clone());
        let (token, _) = theirs.split_once(", k=").unwrap();
        format!("{token}, k={}", rig.sender())
    };
    let unsigned = {
        let ours = rig.signature();
        let (start, rest) = ours.split_once('.').unwrap();
        let (_, end) = rest.split_once('.').unwrap();
        // The claims swapped under a signature that was good for others.
        format!("{start}.eyJhdWQiOiJ4In0.{end}")
    };
    let cases = [
        ("", 401),
        ("Bearer abc", 401),
        ("vapid t=abc", 401),
        (&rig.signed(&stranger, good), 403),
        (&borrowed, 403),
        (&unsigned, 403),
        (
            &rig.signed(
                &rig.server,
                json!({ "aud": "https://other.example.com", "exp": now() + 3600 }),
            ),
            403,
        ),
        (
            &rig.signed(&rig.server, json!({ "aud": URL, "exp": now() - 3600 })),
            403,
        ),
        (
            &rig.signed(&rig.server, json!({ "aud": URL, "exp": now() + 48 * 3600 })),
            403,
        ),
        (&rig.signed(&rig.server, json!({ "aud": URL })), 403),
    ];
    for (header, status) in cases {
        let sent = rig
            .request(&address.path, &body(1))
            .header("authorization", header);
        assert_eq!(sent.send().await.unwrap().status(), status, "{header}");
    }
    assert_eq!(
        rig.push("/p/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", &body(1))
            .await,
        404
    );
    rig.apple.reaches(0).await;
}

#[tokio::test]
async fn only_encrypted_pushes_that_fit_are_taken() {
    let rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    assert_eq!(rig.push(&address.path, &[1; 2901]).await, 413);
    assert_eq!(rig.push(&address.path, &[1; 102]).await, 400);
    let plain = |name: &'static str, value: &'static str| {
        rig.http
            .post(format!("{}{}", rig.url, address.path))
            .header("authorization", rig.signature())
            .header(name, value)
            .body(body(1))
            .send()
    };
    assert_eq!(plain("ttl", "60").await.unwrap().status(), 415);
    assert_eq!(
        plain("content-encoding", "aes128gcm")
            .await
            .unwrap()
            .status(),
        400
    );
    rig.apple.reaches(0).await;
    assert_eq!(rig.push(&address.path, &[1; 2900]).await, 201);
    rig.apple.reaches(1).await;
}

#[tokio::test]
async fn a_repeated_push_is_shown_once() {
    let rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    for _ in 0..3 {
        assert_eq!(rig.push(&address.path, &body(1)).await, 201);
    }
    rig.apple.reaches(1).await;
}

#[tokio::test]
async fn an_address_takes_only_so_much() {
    let mut settings = settings();
    (settings.burst, settings.per_minute) = (3, 0);
    let rig = Rig::with(settings).await;
    let address = rig.ready(&token(1)).await;
    let mut said = Vec::new();
    for n in 1..5 {
        said.push(rig.push(&address.path, &body(n)).await);
    }
    // The server's test was the first of the three.
    assert_eq!(said, [201, 201, 429, 429]);
    rig.apple.reaches(2).await;
    let other = rig.ready(&token(2)).await;
    assert_eq!(rig.push(&other.path, &body(9)).await, 201);
}

#[tokio::test]
async fn registering_is_limited() {
    let mut settings = settings();
    settings.per_source = 2;
    let rig = Rig::with(settings).await;
    let from = |source: &'static str| {
        rig.http
            .post(format!("{}/v1/registrations", rig.url))
            .header("x-forwarded-for", source)
            .body("{}")
            .send()
    };
    // What the caller puts in front of its address does not make it another one.
    for (source, status) in [
        ("192.0.2.1", 400),
        ("198.51.100.1, 192.0.2.1", 400),
        ("198.51.100.2, 192.0.2.1", 429),
        ("192.0.2.2", 400),
    ] {
        assert_eq!(from(source).await.unwrap().status(), status);
    }
}

#[tokio::test]
async fn only_sound_registrations_are_taken() {
    let mut settings = settings();
    settings.max_registrations = 1;
    let rig = Rig::with(settings).await;
    let good = json!({
        "token": token(1), "environment": "production", "sender": rig.sender(),
    });
    for (field, value) in [
        ("token", json!("abc")),
        ("token", json!("../".repeat(30))),
        ("token", json!("a".repeat(5000))),
        ("environment", json!("https://example.com")),
        ("sender", json!("abc")),
        ("sender", Value::Null),
    ] {
        let mut bad = good.clone();
        bad[field] = value;
        let status = rig.ask(bad).await.status().as_u16();
        assert!(status == 400 || status == 413, "{field}: {status}");
    }
    assert_eq!(rig.ask(good.clone()).await.status(), 201);
    let mut second = good;
    second["token"] = token(2).into();
    assert_eq!(rig.ask(second).await.status(), 503);
}

#[tokio::test]
async fn only_known_servers_may_push_when_they_are_named() {
    let mut settings = settings();
    settings.senders = Some(vec!["someone else".into()]);
    let rig = Rig::with(settings).await;
    let new = json!({
        "token": token(1), "environment": "production", "sender": rig.sender(),
    });
    assert_eq!(rig.ask(new).await.status(), 403);
}

#[tokio::test]
async fn a_device_keeps_its_newest_addresses() {
    let mut settings = settings();
    settings.per_device = 2;
    let rig = Rig::with(settings).await;
    let mut all = Vec::new();
    for _ in 0..3 {
        all.push(rig.register_as(&token(1), "production").await);
        // The age is kept in seconds.
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }
    assert_eq!(rig.push(&all[0].path, &body(1)).await, 404);
    assert_eq!(rig.push(&all[1].path, &body(1)).await, 201);
    assert_eq!(rig.push(&all[2].path, &body(1)).await, 201);
}

#[tokio::test]
async fn the_app_renews_and_removes() {
    let rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    let manage = |method: reqwest::Method, secret: &str| {
        rig.http
            .request(method, format!("{}/v1/registrations", rig.url))
            .header("authorization", format!("Bearer {secret}"))
            .body(json!({ "token": token(2), "environment": "production" }).to_string())
            .send()
    };
    // The address itself, which the IRC server knows, manages nothing.
    let id = address.path.strip_prefix("/p/").unwrap();
    for wrong in ["x", id] {
        let status = manage(reqwest::Method::DELETE, wrong)
            .await
            .unwrap()
            .status();
        assert_eq!(status, 404);
    }
    let renewed = manage(reqwest::Method::PUT, &address.secret).await.unwrap();
    assert_eq!(renewed.status(), 200);
    assert_eq!(rig.push(&address.path, &body(1)).await, 201);
    rig.apple.reaches(1).await;
    assert_eq!(rig.apple.last().token, token(2));
    let removed = manage(reqwest::Method::DELETE, &address.secret).await;
    assert_eq!(removed.unwrap().status(), 204);
    assert_eq!(rig.push(&address.path, &body(2)).await, 404);
    let again = manage(reqwest::Method::PUT, &address.secret).await;
    assert_eq!(again.unwrap().status(), 404);
}

#[tokio::test]
async fn an_address_nobody_renews_ends() {
    let mut settings = settings();
    settings.lifetime = Duration::from_secs(1);
    let rig = Rig::with(settings).await;
    let address = rig.register_as(&token(1), "production").await;
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert_eq!(rig.push(&address.path, &body(1)).await, 404);
    rig.relay.sweep().await;
    assert_eq!(rig.saved(), "{}");
}

#[tokio::test]
async fn a_token_that_never_worked_is_dropped() {
    let rig = Rig::new().await;
    let address = rig.register_as(&token(1), "production").await;
    rig.apple.next(400, json!({ "reason": "BadDeviceToken" }));
    // 404 makes the IRC server refuse the app's REGISTER.
    assert_eq!(rig.push(&address.path, &body(1)).await, 404);
    assert_eq!(rig.saved(), "{}");
}

#[tokio::test]
async fn a_token_that_worked_survives_a_fault_of_ours() {
    let rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    rig.apple
        .next(400, json!({ "reason": "DeviceTokenNotForTopic" }));
    rig.apple
        .next(403, json!({ "reason": "InvalidProviderToken" }));
    for n in 1..4 {
        assert_eq!(rig.push(&address.path, &body(n)).await, 201);
        rig.apple.reaches(n.into()).await;
    }
}

#[tokio::test]
async fn a_token_that_is_gone_takes_its_addresses_along() {
    let rig = Rig::new().await;
    let one = rig.ready(&token(1)).await;
    let two = rig.ready(&token(1)).await;
    let other = rig.ready(&token(2)).await;
    let gone = |at: u64| json!({ "reason": "Unregistered", "timestamp": at });
    // Known before the app renewed: the app is back since.
    rig.apple.next(410, gone((now() - 60) * 1000));
    assert_eq!(rig.push(&one.path, &body(1)).await, 201);
    rig.apple.reaches(1).await;
    rig.apple.next(410, gone((now() + 60) * 1000));
    assert_eq!(rig.push(&one.path, &body(2)).await, 201);
    rig.apple.reaches(2).await;
    assert_eq!(rig.push(&one.path, &body(3)).await, 404);
    assert_eq!(rig.push(&two.path, &body(3)).await, 404);
    assert_eq!(rig.push(&other.path, &body(3)).await, 201);
}

#[tokio::test]
async fn a_busy_apple_is_asked_again() {
    let rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    rig.apple
        .next(503, json!({ "reason": "ServiceUnavailable" }));
    rig.apple.next(429, json!({ "reason": "TooManyRequests" }));
    rig.apple.next(500, Value::Null);
    assert_eq!(rig.push(&address.path, &body(1)).await, 201);
    rig.apple.reaches(4).await;
    assert_eq!(rig.apple.last().message(), body(1));
}

#[tokio::test]
async fn a_push_without_time_to_live_is_tried_once() {
    let rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    rig.apple.next(503, Value::Null);
    let sent = rig
        .http
        .post(format!("{}{}", rig.url, address.path))
        .header("authorization", rig.signature())
        .header("content-encoding", "aes128gcm")
        .header("ttl", "0")
        .body(body(1));
    assert_eq!(sent.send().await.unwrap().status(), 201);
    rig.apple.reaches(1).await;
    assert_eq!(rig.apple.last().header("apns-expiration"), "0");
}

#[tokio::test]
async fn a_slow_apple_does_not_hold_the_server_up() {
    let mut settings = settings();
    settings.waiting = 2;
    let rig = Rig::with(settings).await;
    let address = rig.ready(&token(1)).await;
    for _ in 0..2 {
        rig.apple.slowly(Duration::from_secs(2), 200, Value::Null);
    }
    let started = std::time::Instant::now();
    assert_eq!(rig.push(&address.path, &body(1)).await, 201);
    assert_eq!(rig.push(&address.path, &body(2)).await, 201);
    assert!(started.elapsed() < Duration::from_secs(1));
    // The third finds no place, and may come again later.
    assert_eq!(rig.push(&address.path, &body(3)).await, 503);
    rig.relay.settle(Duration::from_secs(5)).await;
    assert_eq!(rig.push(&address.path, &body(3)).await, 201);
    rig.apple.reaches(3).await;
}

#[tokio::test]
async fn an_apple_that_is_down_fails_the_test_but_drops_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = Rig::new().await;
    let (_, pem) = key();
    // Nobody listens there.
    let relay = relay(dir.path(), settings(), &pem, "http://127.0.0.1:9", None);
    rig.url = serve(relay.router()).await;
    let address = rig.register_as(&token(1), "production").await;
    assert_eq!(rig.push(&address.path, &body(1)).await, 503);
    assert_eq!(rig.push(&address.path, &body(1)).await, 503);
    // Without a key for it, the sandbox is refused at once.
    let sandbox = json!({
        "token": token(1), "environment": "sandbox", "sender": rig.sender(),
    });
    assert_eq!(rig.ask(sandbox).await.status(), 400);
}

#[tokio::test]
async fn a_restart_keeps_addresses_and_the_file_gives_none_away() {
    let mut rig = Rig::new().await;
    let address = rig.ready(&token(1)).await;
    let (apple, url) = rig::apple().await;
    let relay = relay(rig.dir.path(), settings(), &key().1, &url, None);
    rig.url = serve(relay.router()).await;
    assert_eq!(rig.push(&address.path, &body(1)).await, 201);
    apple.reaches(1).await;
    // It still knows that the first push was made.
    assert_eq!(apple.last().header("apns-push-type"), "alert");
    let saved = rig.saved();
    assert!(!saved.contains(address.path.strip_prefix("/p/").unwrap()));
    assert!(!saved.contains(&address.secret));
}

#[test]
fn a_broken_file_is_not_taken_for_an_empty_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registrations.json");
    std::fs::write(&path, "{\"a\":").unwrap();
    assert!(murk_push::store::Store::open(path).is_err());
}

#[test]
fn settings_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("key.p8");
    std::fs::write(&file, key().1).unwrap();
    #[cfg(unix)]
    let narrow = |mode| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    #[cfg(unix)]
    narrow(0o640);
    let sender = rig::key().0;
    let sender = {
        use base64::Engine;
        use ring::signature::KeyPair;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sender.public_key())
    };
    let read = |change: &[(&str, &str)]| {
        config::read(|name| {
            if let Some((_, value)) = change.iter().find(|(key, _)| *key == name) {
                return Some((*value).into());
            }
            Some(match name {
                "PORT" => "17000".into(),
                "STATE_DIRECTORY" => dir.path().display().to_string(),
                "PUSH_PUBLIC_URL" => "https://push.example.com/".into(),
                "PUSH_SENDERS" => sender.clone(),
                "PUSH_TOPIC" => TOPIC.into(),
                "PUSH_TEAM_ID" => "TEAM".into(),
                "PUSH_KEY_FILE" => file.display().to_string(),
                "PUSH_KEY_ID" => "KEY".into(),
                _ => return None,
            })
        })
        .map(|c| (c.listen.to_string(), c.settings.public_url))
    };
    assert_eq!(
        read(&[]),
        Ok(("127.0.0.1:17000".into(), "https://push.example.com".into()))
    );
    assert!(read(&[("PUSH_SENDERS", "any")]).is_ok());
    for bad in [
        ("PUSH_LISTEN", "0.0.0.0:17000"),
        ("PUSH_PUBLIC_URL", "http://push.example.com"),
        ("PUSH_PUBLIC_URL", "https://push.example.com/x"),
        ("PUSH_SENDERS", ""),
        ("PUSH_SENDERS", "abc"),
        ("PUSH_TOPIC", ""),
        ("PUSH_KEY_ID", ""),
        ("PUSH_KEY_FILE", ""),
        ("PUSH_KEY_FILE", "/nowhere/key.p8"),
        ("PUSH_MAX_REGISTRATIONS", "many"),
    ] {
        assert!(read(&[bad]).is_err(), "{bad:?}");
    }
    #[cfg(unix)]
    {
        narrow(0o644);
        assert!(read(&[]).is_err());
    }
}
