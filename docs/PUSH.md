# Push for the iPhone app

`murk-push` turns the web push of an IRC server into Apple's push. The app registers its device with the relay and gets an address. It hands that address to its IRC server, and what the server posts there goes on to Apple, still encrypted for the app.

```
IRC server --web push--> murk-push --APNs--> iPhone: the app's extension opens it
```

The relay takes pushes only from the servers it is set up for, see below. Such a server needs always-on accounts and `draft/webpush` or `soju.im/webpush`: Ergo since 2.15, or soju. The settings of the relay are listed at the top of `crates/murk-push/src/main.rs`.

## Which servers get push

The relay behind the published iPhone app serves one IRC server, the one Locke Werks runs. `PUSH_SENDERS` holds that server's key and nothing else. This is on purpose.

On every other server Murk works as usual, but there is no push. Where the server keeps history, a background refresh may still tell of a message, late or not at all. When the app is opened it fetches what the server has kept; a server without history has nothing to fetch. The app says so on that network's page and does not offer push there.

Running a relay of your own does not change that for the published app: Apple takes a push only with a key of the app's developer. If you build Murk under your own Apple team and bundle ID, you can run a relay with your own key. `PUSH_SENDERS=any` is there for such setups. Ours does not use it.

## The relay's interface

Bodies are JSON. An error has the form `{"error": "words for a log"}`. Every request counts against a limit of 60 an hour for each source; past it the answer is 429 with `Retry-After`.

### Register: `POST /v1/registrations`

```json
{"token": "<device token, hex>", "environment": "production", "sender": "<VAPID key>"}
```

- `environment`: `sandbox` for a build run from Xcode, `production` for TestFlight and the App Store. It is the value of the `aps-environment` entitlement, `development` being `sandbox`.
- `sender`: the value of `VAPID=` in the server's ISUPPORT. Only pushes signed with that key are taken.

`201`:

```json
{"endpoint": "https://push.example.com/p/...", "secret": "...", "expires": 1800000000}
```

`endpoint` goes to the IRC server. `secret` stays in the app. One registration belongs to one network. A device may have 16; one more drops the oldest.

| Status | Meaning | What the app does |
|---|---|---|
| 400 | The token, key or environment is not usable here | Nothing to retry. Log it |
| 403 | The relay does not serve that IRC server | Not a fault. Remember it for this network and its `VAPID` value, offer no push there, and say that there is no push on this network |
| 429, 5xx | Busy, full or broken | Try again at the next launch |

### Renew: `PUT /v1/registrations`

`Authorization: Bearer <secret>` with `{"token": ..., "environment": ...}`. Answers `200` with a new `expires`. The endpoint stays the same when the token changes. A registration that is not renewed ends after 30 days.

`404` means that the registration is gone: register again, give the new endpoint to the IRC server and take the old one back there.

### Remove: `DELETE /v1/registrations`

`Authorization: Bearer <secret>`. Answers `204`.

### Push: `POST /p/<address>`

For the IRC server. RFC 8030 with `aes128gcm` (RFC 8188, 8291), VAPID (RFC 8292) and a TTL.

| Status | Meaning |
|---|---|
| 201 | Taken. Apart from the first push, it is sent on after the answer |
| 400, 413, 415 | Not an encrypted push, longer than 2900 bytes, or not `aes128gcm` |
| 401, 403 | No signature, or not that of the registered server |
| 404 | The registration or the device is gone. Ergo and soju drop the subscription on this status only |
| 429, 502, 503 | Too many, refused by Apple, or Apple cannot be reached |

The limit of 2900 bytes is below the 4096 that RFC 8030 asks for, because Apple takes no more than that with the base64 included. Ergo and soju always send 2048.

The relay goes on trying for up to an hour while Apple is busy. What is waiting is in memory only: a restart loses it.

## In the app

### Subscribing, for each network

1. Ask for permission to notify, then `registerForRemoteNotifications()`. Take the token anew at every launch.
2. Connect and sign in. Request `draft/webpush` or `soju.im/webpush`, and read `VAPID` from ISUPPORT. Without them the network has no push.
3. Make sure the account is always-on. On Ergo: `PRIVMSG NickServ :SET always-on true`. Without it the subscription ends with the connection, and Ergo warns with `WARN WEBPUSH PERSISTENCE_REQUIRED`.
4. Make a P-256 key pair and 16 random bytes for this registration. Keep them with the secret and the endpoint in a Keychain access group that the extension shares, readable after the first unlock. The extension also runs while the phone is locked.
5. Register with the relay.
6. `WEBPUSH REGISTER <endpoint> p256dh=<public key>;auth=<16 bytes>`, both in unpadded base64url, the public key uncompressed.

The IRC server sends a test push before it confirms, and the relay passes that one on as a background push, which shows nothing. `FAIL WEBPUSH INVALID_PARAMS` therefore means that Apple did not take the token or could not be reached. Remove the registration and try at the next launch.

At every launch: renew with the relay, then send the same `WEBPUSH REGISTER` again. Ergo forgets a subscription after 14 days without it, so an app that is not opened for two weeks goes quiet.

New keys need a new registration, or the server's test push shows as a message. So does a changed `VAPID` value.

When the person signs out or removes the network: `WEBPUSH UNREGISTER <endpoint>`, then `DELETE`.

### The notification service extension

The payload:

```json
{
  "aps": {"alert": {"title": "Murk", "body": "New message"}, "sound": "default", "mutable-content": 1},
  "e": "0123456789abcdef",
  "m": "<the push, unpadded base64url>"
}
```

1. `e` names the registration: the first 16 hex digits of the SHA-256 of the last part of the endpoint's path. Find its keys.
2. Open `m`: RFC 8291, with CryptoKit's `P256.KeyAgreement`, `HKDF` and `AES.GCM`. Appendix A of the RFC has a worked example for a test. The record is padded: strip the zeros at the end, then the byte 2.
3. The text is one IRC line without a line end, such as `@time=...;msgid=...;account=... :nick!user@host PRIVMSG #channel :text`. Tags come in any order. A long message is cut, and of one with several lines only the first is there.
4. Drop a `msgid` that was notified already, for instance by a connection that was still open.
5. Fill in the title and the text, and write the line to the log in the App Group.

If anything fails, hand the content back unchanged: "New message" is what the person sees.

Some lines are not messages. `MARKREAD <target> timestamp=...` means that it was read elsewhere, and is the moment to take that conversation's notifications away. `PING` is Ergo checking a subscription that has been quiet for a week. An extension can only show nothing with the entitlement `com.apple.developer.usernotifications.filtering`, which Apple grants on request. Without it, show such a line without sound and with the interruption level `passive`.

Apple keeps one notification for each app while a phone is off or out of reach. A push is a sign that there is something, not the message store: after every start the app still catches up with `CHATHISTORY`.

### When the relay is down

Nothing else depends on it. Messages stay on the IRC server, and the app fetches them when it is opened. Keep the registrations, take no subscription back, and try again at the next launch. Only a 404 from the relay means that a registration is gone.

## Who sees what

| | Sees | Does not see |
|---|---|---|
| The relay | Device tokens, the key of the IRC server that belongs to each, when a push comes and how urgent the server calls it, the address the app registers from | Text, sender, channel, account, password. Every push has the same length |
| The relay's file | Device tokens, environments, server keys, the time of the last renewal, and digests of addresses and secrets | The addresses and secrets themselves, and anything about a push |
| Apple | That this phone gets a push for this app, when, and which registration it belongs to | The same as the relay |
| The IRC server | The endpoint, as well as everything it sees anyway | The device token |

The relay logs only what went wrong, without tokens or addresses. A proxy in front of it may log request paths, which contain the addresses. An address alone is not enough to push, because the signature is checked, but it is best left out of such logs.

## Testing against a real Ergo

`cargo test -p murk-push` uses an Apple of its own. The test in `crates/murk-push/tests/ergo.rs` also runs a real Ergo when `MURK_PUSH_ERGO` is set; its first lines say what that folder must hold.
