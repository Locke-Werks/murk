//! Signing in once, in the browser: find out where (RFC 9728, RFC 8414), register
//! (RFC 7591), then an authorization code with PKCE, received on a loopback address
//! (RFC 8252).

use super::{Credential, Relay, post_form, small, tokens};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::Url;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// For the person to type a password.
const PATIENCE: Duration = Duration::from_secs(300);
const REQUEST: usize = 16 * 1024;

struct Server {
    issuer: String,
    authorize: Url,
    token: Url,
    register: Url,
    names_itself: bool,
    resource: String,
    scope: String,
}

pub(super) async fn run(
    relay: &Relay,
    open: impl FnOnce(&Url) -> Result<(), String>,
) -> Result<(), String> {
    let server = discover(relay).await?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| format!("no port to receive the answer on: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let back = format!("http://127.0.0.1:{port}/callback");
    let client_id = register(relay, &server, &back).await?;
    let (verifier, state) = (random(), random());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
    let mut ask = server.authorize.clone();
    ask.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", &client_id),
        ("redirect_uri", &back),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
        ("resource", &server.resource),
    ]);
    if !server.scope.is_empty() {
        ask.query_pairs_mut().append_pair("scope", &server.scope);
    }
    eprintln!("Sign in to the relay in the browser. If none opens, use this address:\n\n{ask}\n");
    if let Err(e) = open(&ask) {
        eprintln!("murk-mcp: no browser opened: {e}");
    }
    let code = tokio::time::timeout(PATIENCE, receive(&listener, &state, &server))
        .await
        .map_err(|_| "nobody signed in within five minutes")??;
    let resp = post_form(
        &relay.http,
        server.token.as_str(),
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &back),
            ("client_id", &client_id),
            ("code_verifier", &verifier),
            ("resource", &server.resource),
        ],
    )
    .send()
    .await
    .map_err(plain)?;
    let status = resp.status();
    let body = small(resp).await.unwrap_or_default();
    if !status.is_success() {
        return Err(refused("the sign-in", status, &body));
    }
    let refresh_token = tokens(&body)
        .and_then(|(_, r)| r)
        .ok_or("the relay gave no lasting sign-in")?;
    let locked = relay.safe.lock().await?;
    let c = Credential {
        client_id,
        refresh_token,
        token_endpoint: server.token.into(),
        resource: server.resource,
    };
    relay.safe.save(&locked, &c).await?;
    let _ = std::fs::remove_file(&relay.marker);
    Ok(())
}

pub(super) fn browser(url: &Url) -> Result<(), String> {
    #[cfg(windows)]
    let (program, first) = ("rundll32.exe", Some("url.dll,FileProtocolHandler"));
    #[cfg(target_os = "macos")]
    let (program, first) = ("open", None::<&str>);
    #[cfg(not(any(windows, target_os = "macos")))]
    let (program, first) = ("xdg-open", None::<&str>);
    std::process::Command::new(program)
        .args(first)
        .arg(url.as_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| e.to_string())
}

fn plain(e: reqwest::Error) -> String {
    format!("the relay cannot be reached: {}", e.without_url())
}

/// An error with the server's own words, for the terminal only.
fn refused(what: &str, status: reqwest::StatusCode, body: &Value) -> String {
    let why = body["error_description"].as_str().unwrap_or_default();
    let why = crate::web::one_line(why);
    let why: String = why.chars().take(200).collect();
    format!("the relay refused {what} ({}) {why}", status.as_u16())
        .trim_end()
        .into()
}

fn random() -> String {
    let mut raw = [0; 32];
    getrandom::fill(&mut raw).expect("system randomness");
    URL_SAFE_NO_PAD.encode(raw)
}

/// Where a document about `about` lives: its name goes between host and path.
fn well_known(about: &Url, name: &str) -> Url {
    let mut u = about.clone();
    let path = about.path().trim_end_matches('/');
    u.set_path(&format!("/.well-known/{name}{path}"));
    u
}

async fn document(relay: &Relay, at: Url) -> Result<Option<Value>, String> {
    let r = relay.http.get(at).header(ACCEPT, "application/json");
    let resp = r.send().await.map_err(plain)?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    Ok(small(resp).await)
}

async fn discover(relay: &Relay) -> Result<Server, String> {
    // https, or whatever a test speaks to the relay itself.
    let safe = |s: &str| -> Option<Url> {
        let u = Url::parse(s).ok()?;
        let ok = u.scheme() == "https" || u.scheme() == relay.url.scheme();
        (ok && u.host_str().is_some() && u.username().is_empty() && u.password().is_none())
            .then_some(u)
    };
    const WHAT: &str = "oauth-protected-resource";
    let mut found = document(relay, well_known(&relay.url, WHAT)).await?;
    if found.is_none() {
        let mut root = relay.url.clone();
        root.set_path("/");
        found = document(relay, well_known(&root, WHAT)).await?;
    }
    let about = found.ok_or("that address does not say how to sign in; check web.relay")?;
    // A document about something else could send the password there.
    let resource = about["resource"]
        .as_str()
        .filter(|r| Url::parse(r).is_ok_and(|r| r.origin() == relay.url.origin()))
        .ok_or("the relay describes itself under another address; check web.relay")?;
    let issuer = about["authorization_servers"][0]
        .as_str()
        .ok_or("the relay does not say where to sign in")?;
    let at = safe(issuer).ok_or("the relay names an unusable place to sign in")?;
    let meta = document(relay, well_known(&at, "oauth-authorization-server"))
        .await?
        .ok_or("the relay's sign-in service does not describe itself")?;
    if meta["issuer"].as_str() != Some(issuer) {
        return Err("the relay's sign-in service describes itself under another name".into());
    }
    let s256 = meta["code_challenge_methods_supported"]
        .as_array()
        .is_some_and(|m| m.iter().any(|m| m == "S256"));
    if !s256 {
        return Err("the relay's sign-in service does not support PKCE".into());
    }
    let place = |key: &str| {
        meta[key]
            .as_str()
            .and_then(safe)
            .ok_or_else(|| format!("the relay's sign-in service has no usable {key}"))
    };
    let scopes = about["scopes_supported"].as_array();
    let scope: Vec<&str> = scopes
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    Ok(Server {
        authorize: place("authorization_endpoint")?,
        token: place("token_endpoint")?,
        register: place("registration_endpoint")?,
        names_itself: meta["authorization_response_iss_parameter_supported"] == true,
        issuer: issuer.into(),
        resource: resource.into(),
        scope: scope.join(" "),
    })
}

async fn register(relay: &Relay, server: &Server, back: &str) -> Result<String, String> {
    let me = json!({
        "client_name": "murk-mcp",
        "redirect_uris": [back],
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "application_type": "native"
    });
    let resp = relay
        .http
        .post(server.register.clone())
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .body(me.to_string())
        .send()
        .await
        .map_err(plain)?;
    let status = resp.status();
    let body = small(resp).await.unwrap_or_default();
    if !status.is_success() {
        return Err(refused("to register this program", status, &body));
    }
    body["client_id"]
        .as_str()
        .map(String::from)
        .ok_or_else(|| "the relay registered this program without a name".into())
}

/// The code the browser brings. Whatever else knocks is turned away.
async fn receive(listener: &TcpListener, state: &str, server: &Server) -> Result<String, String> {
    let (tx, mut rx) = mpsc::channel(1);
    let mut open = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            Some(answer) = rx.recv() => {
                return answer;
            }
            conn = listener.accept() => {
                let Ok((conn, _)) = conn else { continue };
                let (tx, state) = (tx.clone(), state.to_string());
                let issuer = server.issuer.clone();
                let must = server.names_itself;
                // A browser may open connections and send nothing on them.
                open.spawn(tokio::time::timeout(Duration::from_secs(10), async move {
                    serve(conn, &state, &issuer, must, &tx).await;
                }));
            }
        }
    }
}

async fn serve(
    mut conn: TcpStream,
    state: &str,
    issuer: &str,
    must: bool,
    tx: &mpsc::Sender<Result<String, String>>,
) {
    let mut buf = Vec::new();
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let mut b = [0; 2048];
        match conn.read(&mut b).await {
            Ok(n) if n > 0 && buf.len() < REQUEST => buf.extend_from_slice(&b[..n]),
            _ => return,
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let answer = text
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("GET "))
        .and_then(|l| l.split(' ').next())
        .and_then(|path| callback(path, state, issuer, must));
    let (status, words) = match &answer {
        Some(Ok(_)) => ("200 OK", "Done here. Go back to the terminal."),
        Some(Err(_)) => ("200 OK", "That did not work. The terminal says why."),
        None => ("404 Not Found", "Nothing here."),
    };
    let head = "Content-Type: text/plain\r\nCache-Control: no-store\r\nConnection: close";
    let page = format!(
        "HTTP/1.1 {status}\r\n{head}\r\nContent-Length: {}\r\n\r\n{words}",
        words.len()
    );
    let _ = conn.write_all(page.as_bytes()).await;
    let _ = conn.shutdown().await;
    if let Some(a) = answer {
        let _ = tx.try_send(a);
    }
}

/// What a request to the loopback address says, or `None` when it is not the answer
/// to this sign-in.
fn callback(path: &str, state: &str, issuer: &str, must: bool) -> Option<Result<String, String>> {
    let u = Url::parse("http://127.0.0.1").ok()?.join(path).ok()?;
    if u.path() != "/callback" {
        return None;
    }
    let get = |k: &str| {
        u.query_pairs()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.into_owned())
    };
    if get("state")? != state {
        return None;
    }
    match get("iss") {
        Some(i) if i != issuer => return Some(Err("the answer came from another service".into())),
        // The relay leaves its name out of an error.
        None if must && get("error").is_none() => {
            return Some(Err("the answer does not say who it is from".into()));
        }
        _ => {}
    }
    if let Some(e) = get("error") {
        let e: String = crate::web::one_line(&e).chars().take(100).collect();
        return Some(Err(format!("the relay refused the sign-in: {e}")));
    }
    get("code").map(Ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_answer_to_this_sign_in_counts() {
        let at = |p: &str| callback(p, "s", "https://i.example", true);
        let iss = "iss=https%3A%2F%2Fi.example";
        for no in [
            "/".to_string(),
            format!("/other?code=c&state=s&{iss}"),
            format!("/callback?code=c&state=t&{iss}"),
            format!("/callback?code=c&{iss}"),
            format!("/callback?state=s&{iss}"),
        ] {
            assert!(at(&no).is_none(), "{no}");
        }
        assert_eq!(
            at(&format!("/callback?code=c&state=s&{iss}")),
            Some(Ok("c".into()))
        );
        for bad in [
            "/callback?code=c&state=s".to_string(),
            "/callback?code=c&state=s&iss=https%3A%2F%2Fj.example".into(),
            format!("/callback?error=access_denied&state=s&{iss}"),
        ] {
            assert!(matches!(at(&bad), Some(Err(_))), "{bad}");
        }
    }

    #[test]
    fn descriptions_live_between_host_and_path() {
        let at = |u: &str| well_known(&Url::parse(u).unwrap(), "x").to_string();
        assert_eq!(
            at("https://r.example/mcp"),
            "https://r.example/.well-known/x/mcp"
        );
        assert_eq!(at("https://r.example"), "https://r.example/.well-known/x");
        assert_eq!(at("https://r.example/"), "https://r.example/.well-known/x");
    }
}
