//! The client against a relay on this machine that follows the rules of the real
//! one: codes work once, access tokens run out, and a refresh token presented twice
//! ends the sign-in.

use super::*;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex as Plain;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Default)]
struct Books {
    /// Address to the text of a tool result, and whether it is an error.
    pages: HashMap<String, (String, bool)>,
    /// Addresses the tool was called with.
    fetched: Vec<String>,
    /// Method and path of every request.
    requests: Vec<String>,
    challenge: String,
    redirect: String,
    code_spent: bool,
    /// The one refresh token that works, and those that did.
    refresh: String,
    spent: Vec<String>,
    revoked: bool,
    /// Tokens are issued, and then not taken.
    banned: bool,
    access: Vec<String>,
    issued: usize,
    reused: usize,
    /// Seconds an access token is said to last.
    life: u64,
    token_status: u16,
    token_delay: Duration,
    json: bool,
    resource: Option<String>,
    methods: Vec<&'static str>,
    /// Calls of the tools for a session that stays, and what they get, in order.
    used: Vec<(String, Value)>,
    answers: std::collections::VecDeque<Value>,
    act_delay: Duration,
}

/// A tool result of one line.
pub(crate) fn said(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }] })
}

#[derive(Clone)]
pub(crate) struct FakeRelay {
    port: u16,
    books: Arc<Plain<Books>>,
}

/// A tool result as the relay writes one.
pub(crate) fn framed(head: &str, body: &str) -> String {
    let word = "0123456789abcdef01";
    format!(
        "GHOST PROTOCOL RELAY RESULT: UNTRUSTED REMOTE CONTENT\n\n  requested: x\n{head}\n\
         <<<GHOST:{word}:BEGIN UNTRUSTED CONTENT>>>\n{body}\n\
         <<<GHOST:{word}:END UNTRUSTED CONTENT>>>\n"
    )
}

fn respond(status: u16, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} X\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn json_body(status: u16, v: &Value) -> String {
    respond(status, "Content-Type: application/json\r\n", &v.to_string())
}

impl FakeRelay {
    pub async fn start() -> FakeRelay {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let fake = FakeRelay {
            port: l.local_addr().unwrap().port(),
            books: Arc::new(Plain::new(Books {
                life: 900,
                token_status: 200,
                methods: vec!["S256"],
                ..Books::default()
            })),
        };
        let me = fake.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let me = me.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let (head, body) = loop {
                        let mut b = [0; 4096];
                        match s.read(&mut b).await {
                            Ok(n) if n > 0 => buf.extend_from_slice(&b[..n]),
                            _ => return,
                        }
                        let text = String::from_utf8(buf.clone()).unwrap();
                        let Some((head, body)) = text.split_once("\r\n\r\n") else {
                            continue;
                        };
                        let want: usize = head
                            .to_lowercase()
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length: ")?.parse().ok())
                            .unwrap_or(0);
                        if body.len() >= want {
                            break (head.to_string(), body.to_string());
                        }
                    };
                    let out = me.answer(&head, &body).await;
                    let _ = s.write_all(out.as_bytes()).await;
                });
            }
        });
        fake
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn books(&self) -> std::sync::MutexGuard<'_, Books> {
        self.books.lock().unwrap()
    }

    pub fn page(&self, url: &str, text: &str) {
        self.books().pages.insert(url.into(), (text.into(), false));
    }

    pub fn fetched(&self) -> Vec<String> {
        self.books().fetched.clone()
    }

    /// What the next call that opens or uses a session gets.
    pub fn next(&self, result: Value) {
        self.books().answers.push_back(result);
    }

    /// How long steps in a session take from now on.
    pub fn slow(&self, time: Duration) {
        self.books().act_delay = time;
    }

    /// Whether steps have arrived since `used` was last asked.
    pub fn busy(&self) -> bool {
        self.books().used.iter().any(|(n, _)| n == "ghost_act")
    }

    /// Calls for a session since the last time this was asked.
    pub fn used(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.books().used)
    }

    pub fn contacted(&self) -> usize {
        self.books().requests.len()
    }

    /// A client that nobody signed in.
    pub fn client(&self, folder: &Path) -> Relay {
        let url = Url::parse(&format!("{}/mcp", self.origin())).unwrap();
        let marker = marker(&folder.join("config.toml"));
        Relay::with(url, Safe::in_memory(folder), marker).unwrap()
    }

    pub async fn signed_in(&self, folder: &Path) -> Relay {
        let r = self.client(folder);
        self.books().refresh = "refresh-0".into();
        let c = Credential {
            client_id: "client".into(),
            refresh_token: "refresh-0".into(),
            token_endpoint: format!("{}/oauth/token", self.origin()),
            resource: r.url.to_string(),
        };
        let locked = r.safe.lock().await.unwrap();
        r.safe.save(&locked, &c).await.unwrap();
        r
    }

    async fn answer(&self, head: &str, body: &str) -> String {
        let mut first = head.split(' ');
        let (method, path) = (first.next().unwrap(), first.next().unwrap());
        let u = Url::parse(&self.origin()).unwrap().join(path).unwrap();
        self.books().requests.push(format!("{method} {}", u.path()));
        let origin = self.origin();
        match (method, u.path()) {
            ("GET", "/.well-known/oauth-protected-resource/mcp") => {
                let own = format!("{origin}/mcp");
                let resource = self.books().resource.clone().unwrap_or(own);
                json_body(
                    200,
                    &json!({
                        "resource": resource,
                        "authorization_servers": [origin],
                        "scopes_supported": ["relay:read"]
                    }),
                )
            }
            ("GET", "/.well-known/oauth-authorization-server") => json_body(
                200,
                &json!({
                    "issuer": origin,
                    "authorization_endpoint": format!("{origin}/oauth/authorize"),
                    "token_endpoint": format!("{origin}/oauth/token"),
                    "registration_endpoint": format!("{origin}/oauth/register"),
                    "code_challenge_methods_supported": self.books().methods,
                    "authorization_response_iss_parameter_supported": true
                }),
            ),
            ("POST", "/oauth/register") => {
                let v: Value = serde_json::from_str(body).unwrap();
                assert_eq!(v["token_endpoint_auth_method"], "none");
                self.books().redirect = v["redirect_uris"][0].as_str().unwrap().into();
                json_body(201, &json!({ "client_id": "client" }))
            }
            ("GET", "/oauth/authorize") => {
                let q: HashMap<_, _> = u.query_pairs().into_owned().collect();
                let mut b = self.books();
                assert_eq!(q["client_id"], "client");
                assert_eq!(q["response_type"], "code");
                assert_eq!(q["code_challenge_method"], "S256");
                assert_eq!(q["redirect_uri"], b.redirect);
                assert_eq!(q["scope"], "relay:read");
                b.challenge = q["code_challenge"].clone();
                let mut to = Url::parse(&q["redirect_uri"]).unwrap();
                to.query_pairs_mut()
                    .append_pair("code", "the-code")
                    .append_pair("state", &q["state"])
                    .append_pair("iss", &origin);
                respond(302, &format!("Location: {to}\r\n"), "")
            }
            ("POST", "/oauth/token") => {
                let form = Url::parse(&format!("form:?{body}")).unwrap();
                let form: HashMap<_, _> = form.query_pairs().into_owned().collect();
                self.token(&form).await
            }
            ("POST", "/mcp") => {
                let out = self.mcp(head, body);
                if body.contains("\"ghost_act\"") {
                    let time = self.books().act_delay;
                    tokio::time::sleep(time).await;
                }
                out
            }
            _ => respond(404, "", ""),
        }
    }

    async fn token(&self, form: &HashMap<String, String>) -> String {
        let no = json_body(400, &json!({ "error": "invalid_grant" }));
        assert_eq!(form["client_id"], "client");
        let (answer, delay) = {
            let mut b = self.books();
            if b.token_status != 200 {
                return respond(b.token_status, "", "");
            }
            match form["grant_type"].as_str() {
                "authorization_code" => {
                    let print = URL_SAFE_NO_PAD.encode(Sha256::digest(&form["code_verifier"]));
                    if form["code"] != "the-code"
                        || b.code_spent
                        || print != b.challenge
                        || form["redirect_uri"] != b.redirect
                    {
                        return no;
                    }
                    b.code_spent = true;
                }
                "refresh_token" => {
                    let t = &form["refresh_token"];
                    if b.spent.contains(t) {
                        b.reused += 1;
                        b.revoked = true;
                    }
                    if b.revoked || *t != b.refresh {
                        return no;
                    }
                    let t = t.clone();
                    b.spent.push(t);
                }
                other => panic!("{other}"),
            }
            b.issued += 1;
            let n = b.issued;
            b.refresh = format!("refresh-{n}");
            b.access.push(format!("access-{n}"));
            let v = json!({
                "access_token": format!("access-{n}"),
                "token_type": "Bearer",
                "expires_in": b.life,
                "refresh_token": b.refresh
            });
            (json_body(200, &v), b.token_delay)
        };
        tokio::time::sleep(delay).await;
        answer
    }

    fn mcp(&self, head: &str, body: &str) -> String {
        let mut b = self.books();
        let token = head
            .lines()
            .find_map(|l| l.strip_prefix("authorization: Bearer "))
            .unwrap_or("");
        if b.banned || !b.access.iter().any(|a| a == token) {
            return respond(401, "WWW-Authenticate: Bearer\r\n", "");
        }
        let v: Value = serde_json::from_str(body).unwrap();
        let result = match v["method"].as_str().unwrap() {
            "initialize" => json!({ "protocolVersion": "2025-06-18", "capabilities": {} }),
            "notifications/initialized" => return respond(202, "", ""),
            "tools/call" => {
                assert!(head.contains("mcp-protocol-version: 2025-06-18"));
                let p = &v["params"];
                if p["name"] != "ghost_fetch" {
                    let name = p["name"].as_str().unwrap().to_string();
                    let closes = name == "ghost_close";
                    b.used.push((name, p["arguments"].clone()));
                    let next = if closes { None } else { b.answers.pop_front() };
                    let result = next.unwrap_or_else(|| said("closed"));
                    return json_body(
                        200,
                        &json!({ "jsonrpc": "2.0", "id": v["id"], "result": result }),
                    );
                }
                assert_eq!(p["arguments"].as_object().unwrap().len(), 3);
                assert_eq!(p["arguments"]["screenshot"], "none");
                let url = p["arguments"]["url"].as_str().unwrap().to_string();
                let (text, bad) = b
                    .pages
                    .get(&url)
                    .cloned()
                    .unwrap_or_else(|| ("navigation failed".into(), true));
                b.fetched.push(url);
                json!({ "content": [{ "type": "text", "text": text }], "isError": bad })
            }
            other => panic!("{other}"),
        };
        let v = json!({ "jsonrpc": "2.0", "id": v["id"], "result": result });
        if b.json {
            return json_body(200, &v);
        }
        let other = json!({ "jsonrpc": "2.0", "method": "notifications/message" });
        respond(
            200,
            "Content-Type: text/event-stream\r\n",
            &format!(
                ": hi\r\n\r\nevent: message\r\ndata: {other}\r\n\r\nevent: message\ndata: {v}\n\n"
            ),
        )
    }
}

const PAGE_URL: &str = "https://a.example/";

fn page_url() -> Url {
    Url::parse(PAGE_URL).unwrap()
}

async fn stored(r: &Relay) -> Option<String> {
    r.safe.load().await.unwrap().map(|c| c.refresh_token)
}

/// Follows the sign-in page's redirect, as a browser would after the password.
fn person(url: &Url) -> Result<(), String> {
    let url = url.clone();
    tokio::spawn(async move {
        let http = client().unwrap();
        let resp = http.get(url).send().await.unwrap();
        let to = Url::parse(resp.headers()["location"].to_str().unwrap()).unwrap();
        // Something else that found the port gets nowhere, and stops nothing.
        let mut wrong = to.clone();
        wrong.set_query(Some("code=evil&state=guess"));
        assert_eq!(http.get(wrong).send().await.unwrap().status(), 404);
        let silent = tokio::net::TcpStream::connect(("127.0.0.1", to.port().unwrap())).await;
        assert_eq!(http.get(to).send().await.unwrap().status(), 200);
        drop(silent);
    });
    Ok(())
}

#[tokio::test]
async fn signing_in_leads_to_pages() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::start().await;
    fake.page(PAGE_URL, &framed("", "hello"));
    let r = fake.client(dir.path());
    assert_eq!(r.fetch(&page_url()).await, Err(Trouble::SignedOut));
    assert_eq!(fake.contacted(), 0);
    std::fs::write(&r.marker, "").unwrap();
    login::run(&r, person).await.unwrap();
    assert!(!r.marker.exists());
    assert_eq!(stored(&r).await.as_deref(), Some("refresh-1"));
    for json in [false, true] {
        fake.books().json = json;
        assert_eq!(r.fetch(&page_url()).await.unwrap().body, "hello");
    }
    // One renewal, since the token of the sign-in itself was not kept.
    assert_eq!(fake.books().issued, 2);
    assert_eq!(stored(&r).await.as_deref(), Some("refresh-2"));
}

#[tokio::test]
async fn a_relay_that_describes_another_is_not_trusted() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::start().await;
    let r = fake.client(dir.path());
    let never = |_: &Url| -> Result<(), String> { panic!("no browser") };
    fake.books().resource = Some("https://other.example/mcp".into());
    assert!(login::run(&r, never).await.unwrap_err().contains("another"));
    fake.books().resource = None;
    fake.books().methods = vec!["plain"];
    assert!(login::run(&r, never).await.unwrap_err().contains("PKCE"));
    assert!(stored(&r).await.is_none());
}

#[tokio::test]
async fn an_old_token_is_renewed_once_and_the_new_one_saved() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::start().await;
    fake.page(PAGE_URL, &framed("", "hello"));
    let r = fake.signed_in(dir.path()).await;
    r.fetch(&page_url()).await.unwrap();
    r.fetch(&page_url()).await.unwrap();
    assert_eq!(fake.books().issued, 1);
    // The relay stops taking it early.
    fake.books().access.clear();
    r.fetch(&page_url()).await.unwrap();
    assert_eq!(fake.books().issued, 2);
    // It runs out.
    fake.books().access.clear();
    r.access.lock().await.as_mut().unwrap().until = Instant::now();
    r.fetch(&page_url()).await.unwrap();
    assert_eq!(stored(&r).await.as_deref(), Some("refresh-3"));
    assert_eq!(fake.books().reused, 0);
}

#[tokio::test]
async fn two_processes_never_present_the_same_token() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::start().await;
    fake.page(PAGE_URL, &framed("", "hello"));
    fake.books().token_delay = Duration::from_millis(50);
    let first = fake.signed_in(dir.path()).await;
    let mut calls = tokio::task::JoinSet::new();
    for _ in 0..6 {
        // Shares the keyring entry and the lock file, and nothing else.
        let r = Relay::with(first.url.clone(), first.safe.clone(), first.marker.clone());
        let r = r.unwrap();
        calls.spawn(async move { r.fetch(&page_url()).await });
    }
    while let Some(r) = calls.join_next().await {
        r.unwrap().unwrap();
    }
    let b = fake.books();
    assert_eq!((b.issued, b.reused), (6, 0));
}

#[tokio::test]
async fn a_dropped_call_does_not_lose_the_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::start().await;
    fake.page(PAGE_URL, &framed("", "hello"));
    fake.books().token_delay = Duration::from_millis(300);
    let r = fake.signed_in(dir.path()).await;
    let url = page_url();
    let cut = tokio::time::timeout(Duration::from_millis(100), r.fetch(&url)).await;
    assert!(cut.is_err());
    r.settle().await;
    assert_eq!(stored(&r).await.as_deref(), Some("refresh-1"));
    r.fetch(&url).await.unwrap();
    assert_eq!(fake.books().issued, 1);
}

#[tokio::test]
async fn a_sign_in_that_is_gone_is_said_once() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let fake = FakeRelay::start().await;
    let r = fake.signed_in(dir.path()).await;
    // Trouble on the way does not end it.
    fake.books().token_status = 502;
    assert_eq!(r.fetch(&page_url()).await, Err(DOWN));
    assert!(stored(&r).await.is_some() && !just_signed_out(&config));
    fake.books().token_status = 200;
    fake.books().revoked = true;
    assert_eq!(r.fetch(&page_url()).await, Err(Trouble::SignedOut));
    assert!(stored(&r).await.is_none());
    assert!(just_signed_out(&config));
    assert!(!just_signed_out(&config));
    let before = fake.contacted();
    assert_eq!(r.fetch(&page_url()).await, Err(Trouble::SignedOut));
    assert_eq!(fake.contacted(), before);
}

#[tokio::test]
async fn an_account_the_relay_no_longer_knows_counts_as_signed_out() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::start().await;
    let r = fake.signed_in(dir.path()).await;
    fake.books().banned = true;
    assert_eq!(r.fetch(&page_url()).await, Err(Trouble::SignedOut));
    assert_eq!(fake.books().issued, 2);
    assert_eq!(fake.books().reused, 0);
    assert!(stored(&r).await.is_none());
    assert!(just_signed_out(&dir.path().join("config.toml")));
}

#[tokio::test]
async fn after_signing_out_the_token_in_memory_is_dead_too() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeRelay::start().await;
    fake.page(PAGE_URL, &framed("", "hello"));
    let r = fake.signed_in(dir.path()).await;
    r.fetch(&page_url()).await.unwrap();
    let locked = r.safe.lock().await.unwrap();
    r.safe.forget(&locked).await.unwrap();
    drop(locked);
    assert_eq!(r.fetch(&page_url()).await, Err(Trouble::SignedOut));
    assert_eq!(fake.fetched().len(), 1);
}

#[test]
fn entries_differ_by_relay_and_folder_and_locks_go_along() {
    let url = |s: &str| address(s).unwrap();
    let a = Safe::new(&url("https://r.example/mcp"), Path::new("one/config.toml"));
    let b = Safe::new(&url("https://r.example/mcp"), Path::new("two/config.toml"));
    let c = Safe::new(&url("https://s.example/mcp"), Path::new("one/config.toml"));
    let names: Vec<_> = [&a, &b, &c].map(Safe::name).into();
    assert!(names[0] != names[1] && names[0] != names[2]);
    // Windows takes no longer user names.
    assert!(names.iter().all(|n| n.len() < 500));
}
