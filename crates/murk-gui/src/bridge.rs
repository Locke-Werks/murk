//! The QObject QML talks to. It owns the shared client `App` on the Qt thread and
//! receives engine events from a pump thread through `qt_thread().queue`.

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    #[namespace = "murk"]
    unsafe extern "C++" {
        include!("badge.h");
        fn set_badge_number(n: i32);
    }

    #[auto_cxx_name]
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(QString, buffers)]
        #[qproperty(i32, active)]
        #[qproperty(QString, title)]
        #[qproperty(QString, network)]
        #[qproperty(QString, topic)]
        #[qproperty(QString, modes)]
        #[qproperty(QString, nicks)]
        #[qproperty(QString, status)]
        #[qproperty(QString, typing)]
        #[qproperty(QString, nick)]
        #[qproperty(QString, kind)]
        #[qproperty(QString, settings)]
        #[qproperty(bool, ready)]
        #[qproperty(QString, transfers)]
        /// Self-update state as JSON: `{state, version, progress, message, manual}`.
        #[qproperty(QString, update_info)]
        type Controller = super::ControllerRust;

        /// The whole active buffer changed: a JSON array of line objects.
        #[qsignal]
        fn lines_reset(self: Pin<&mut Controller>, lines: QString);

        /// Lines appended to the active buffer, as a JSON array.
        #[qsignal]
        fn lines_appended(self: Pin<&mut Controller>, lines: QString);

        /// One line of the active buffer changed in place (reactions).
        #[qsignal]
        fn line_changed(self: Pin<&mut Controller>, index: i32, line: QString);

        /// Another conversation is on screen, with the text typed there earlier and
        /// the message it answers: JSON `{msgid, sender, text}` or `null`.
        #[qsignal]
        fn draft_changed(self: Pin<&mut Controller>, text: QString, reply: QString);

        /// Every network has finished disconnecting after a quit.
        #[qsignal]
        fn finished(self: Pin<&mut Controller>);

        /// A link preview finished: JSON card, or `null` when there is nothing to show.
        #[qsignal]
        fn preview_ready(self: Pin<&mut Controller>, url: QString, preview: QString);

        /// An upload moved: `fraction` is 0.0 to 1.0.
        #[qsignal]
        fn upload_progress(self: Pin<&mut Controller>, id: i32, fraction: f64);

        /// An upload ended: `url` on success, otherwise `error`. `id` is -1 when
        /// it could not start at all.
        #[qsignal]
        fn upload_finished(self: Pin<&mut Controller>, id: i32, url: QString, error: QString);

        /// A LIST finished: JSON `[{name, users, topic}]`, busiest first.
        #[qsignal]
        fn channel_list(self: Pin<&mut Controller>, channels: QString);

        /// A WHOIS finished: the nick and a JSON profile.
        #[qsignal]
        fn whois_ready(self: Pin<&mut Controller>, nick: QString, info: QString);

        /// Someone mentioned us or messaged us privately.
        #[qsignal]
        fn alert(self: Pin<&mut Controller>, title: QString, text: QString, index: i32);

        #[qinvokable]
        fn start(self: Pin<&mut Controller>);

        #[qinvokable]
        fn submit(self: Pin<&mut Controller>, text: &QString);

        /// Send text into buffer `index` without switching to it (quick replies).
        #[qinvokable]
        fn submit_to(self: Pin<&mut Controller>, index: i32, text: &QString);

        #[qinvokable]
        fn reply(self: Pin<&mut Controller>, msgid: &QString, text: &QString);

        #[qinvokable]
        fn react(self: Pin<&mut Controller>, msgid: &QString, emoji: &QString);

        #[qinvokable]
        fn switch_to(self: Pin<&mut Controller>, index: i32);

        #[qinvokable]
        fn switch_relative(self: Pin<&mut Controller>, delta: i32);

        #[qinvokable]
        fn switch_activity(self: Pin<&mut Controller>);

        #[qinvokable]
        fn load_older(self: Pin<&mut Controller>);

        #[qinvokable]
        fn tick(self: Pin<&mut Controller>);

        /// Called on every change of the message box, including to nothing.
        #[qinvokable]
        fn edited(self: Pin<&mut Controller>, text: &QString);

        /// The message the draft here answers; an empty `msgid` means none.
        #[qinvokable]
        fn set_reply(self: Pin<&mut Controller>, msgid: &QString, sender: &QString, text: &QString);

        /// Tab completion at the end of `text`; returns the new text.
        #[qinvokable]
        fn complete(self: Pin<&mut Controller>, text: &QString) -> QString;

        /// Input history; returns the recalled text.
        #[qinvokable]
        fn history(self: Pin<&mut Controller>, text: &QString, up: bool) -> QString;

        /// Emoji catalog for the picker: JSON `[{code, emoji, category}]`.
        #[qinvokable]
        fn emoji_catalog(self: &Controller) -> QString;

        #[qinvokable]
        fn quick_reactions(self: &Controller) -> QString;

        /// Composer preview: the draft rendered as it will appear, or empty when
        /// it carries no formatting worth previewing.
        #[qinvokable]
        fn preview_html(self: &Controller, text: &QString) -> QString;

        /// Ask the active buffer's network about `nick`; answers with `whois_ready`.
        #[qinvokable]
        fn whois(self: Pin<&mut Controller>, nick: &QString);

        /// Sidebar context actions: mute, unmute, read, close, connect, disconnect.
        #[qinvokable]
        fn buffer_action(self: Pin<&mut Controller>, index: i32, action: &QString);

        #[qinvokable]
        fn dcc_accept(self: Pin<&mut Controller>, id: i32);

        #[qinvokable]
        fn dcc_decline(self: Pin<&mut Controller>, id: i32);

        /// Offer a local file (path or file:// URL) to `nick`.
        #[qinvokable]
        fn dcc_send(self: Pin<&mut Controller>, nick: &QString, file: &QString);

        /// Misspelled ranges in `text` as JSON `[[start, length], ...]` in UTF-16 units.
        #[qinvokable]
        fn misspelled(self: &Controller, text: &QString) -> QString;

        /// Spelling suggestions for one word: JSON array.
        #[qinvokable]
        fn suggestions(self: &Controller, word: &QString) -> QString;

        /// Add a word to the user's dictionary.
        #[qinvokable]
        fn learn_word(self: &Controller, word: &QString);

        /// Full-text search of the log: JSON array of hits, newest first.
        #[qinvokable]
        fn search(self: &Controller, query: &QString) -> QString;

        /// Every logged line that highlighted us: JSON array, newest first.
        #[qinvokable]
        fn mentions(self: &Controller) -> QString;

        /// Switch to a logged buffer by network and buffer name.
        #[qinvokable]
        fn open_stored(self: Pin<&mut Controller>, network: &QString, buffer: &QString) -> bool;

        /// Fetch a link preview in the background; answers with `preview_ready`.
        #[qinvokable]
        fn request_preview(self: Pin<&mut Controller>, url: &QString);

        /// Upload a local file (path or file:// URL) to the configured host.
        /// Returns a job id; progress and the result arrive as signals.
        #[qinvokable]
        fn upload_file(self: Pin<&mut Controller>, file: &QString) -> i32;

        /// Whether a file shared from the active buffer has a host to go to:
        /// the network's FILEHOST with a SASL PLAIN login, or `[upload]`.
        #[qinvokable]
        fn can_upload(self: &Controller) -> bool;

        /// Share what is on the clipboard: copied media files, or a copied image.
        /// JSON `[{id, name}]` of uploads started; empty means paste as text.
        #[qinvokable]
        fn paste_media(self: Pin<&mut Controller>) -> QString;

        /// Put text on the system clipboard.
        #[qinvokable]
        fn copy_text(self: &Controller, text: &QString);

        /// Slash commands with usage: JSON `[{name, usage}]`.
        #[qinvokable]
        fn commands(self: &Controller) -> QString;

        /// Show a desktop notification.
        #[qinvokable]
        fn notify(self: &Controller, title: &QString, text: &QString);

        /// Unread count on the taskbar button or dock icon; zero clears it.
        #[qinvokable]
        fn set_badge(self: &Controller, count: i32);

        /// Change one UI setting and persist it. `value` is JSON.
        #[qinvokable]
        fn set_setting(self: Pin<&mut Controller>, key: &QString, value: &QString);

        /// Configured networks, secrets omitted: JSON array.
        #[qinvokable]
        fn network_list(self: &Controller) -> QString;

        /// Add or replace a network from JSON, save, and connect it if `connect`.
        #[qinvokable]
        fn save_network(self: Pin<&mut Controller>, json: &QString, connect: bool) -> QString;

        #[qinvokable]
        fn remove_network(self: Pin<&mut Controller>, name: &QString);

        #[qinvokable]
        fn config_path(self: &Controller) -> QString;

        /// Send QUIT everywhere; `finished` fires when the links are down.
        #[qinvokable]
        fn shutdown(self: Pin<&mut Controller>);

        /// Look for a new release. `manual` reports "up to date" and errors too;
        /// the automatic check is silent and runs at most once a day.
        #[qinvokable]
        fn check_update(self: Pin<&mut Controller>, manual: bool);

        /// Download, verify and install the release `update_info` offers, then quit.
        #[qinvokable]
        fn install_update(self: Pin<&mut Controller>);

        /// Never offer this version again.
        #[qinvokable]
        fn skip_update(self: Pin<&mut Controller>);

        /// Hide the offer for this session.
        #[qinvokable]
        fn dismiss_update(self: Pin<&mut Controller>);
    }

    impl cxx_qt::Threading for Controller {}
}

use crate::model;
use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::QString;
use murk_client::App;
use murk_core::{ConnState, Engine, Event, LineKind};
use std::path::PathBuf;
use std::pin::Pin;
use std::time::SystemTime;

#[derive(Default)]
pub struct ControllerRust {
    buffers: QString,
    active: i32,
    title: QString,
    network: QString,
    topic: QString,
    modes: QString,
    nicks: QString,
    status: QString,
    typing: QString,
    nick: QString,
    kind: QString,
    settings: QString,
    ready: bool,
    transfers: QString,
    update_info: QString,
    upd: Upd,
    app: Option<App>,
    path: PathBuf,
    /// What the view currently shows, to send appends instead of full resets.
    shown: Shown,
    /// msgids whose reactions changed since the last refresh.
    dirty: Vec<String>,
    previewer: Option<murk_media::Previewer>,
    next_upload: i32,
}

#[derive(Default)]
struct Upd {
    available: Option<murk_update::Update>,
    busy: bool,
    /// `/update install` with nothing found yet: install as soon as the check finds it.
    install_when_found: bool,
    /// Started once every network has said goodbye, so the new copy does not
    /// collide with our nick on the way out.
    relaunch: Option<PathBuf>,
}

#[derive(Default, PartialEq, Clone)]
struct Shown {
    buffer: Option<(u32, Option<String>)>,
    rev: u64,
    len: usize,
    last: Option<(SystemTime, String)>,
}

fn qs(s: &str) -> QString {
    QString::from(s)
}

fn json_str(v: &serde_json::Value) -> QString {
    QString::from(v.to_string().as_str())
}

/// Logged lines for the search and mentions views. Matches of `query` words are marked.
fn stored_json(hits: &[murk_store::Stored], query: Option<&str>) -> serde_json::Value {
    let words: Vec<String> = query
        .map(|q| {
            q.split_whitespace()
                .map(|w| w.trim_matches('"').to_lowercase())
                .filter(|w| w.len() > 1)
                .collect()
        })
        .unwrap_or_default();
    let mark = |text: &str| -> String {
        let plain = murk_proto::format::strip(text);
        if words.is_empty() {
            return crate::html::escape(&plain);
        }
        // Mark case-insensitively on char boundaries of the original text.
        let lower = plain.to_lowercase();
        if lower.len() != plain.len() {
            return crate::html::escape(&plain);
        }
        let mut out = String::new();
        let mut i = 0;
        while i < plain.len() {
            let hit = words.iter().find(|w| {
                lower[i..].starts_with(w.as_str()) && plain.is_char_boundary(i + w.len())
            });
            match hit {
                Some(w) => {
                    out.push_str(&format!(
                        "<b><u>{}</u></b>",
                        crate::html::escape(&plain[i..i + w.len()])
                    ));
                    i += w.len();
                }
                None => {
                    let c = plain[i..].chars().next().unwrap();
                    out.push_str(&crate::html::escape(&c.to_string()));
                    i += c.len_utf8();
                }
            }
        }
        out
    };
    let v: Vec<_> = hits
        .iter()
        .map(|s| {
            let sender = s.sender.clone().unwrap_or_default();
            let ms = s
                .time
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let t = chrono::DateTime::from_timestamp_millis(ms)
                .unwrap_or_default()
                .with_timezone(&chrono::Local);
            serde_json::json!({
                "network": s.network,
                "buffer": s.buffer,
                "sender": sender,
                "initial": model::initial(&sender),
                "color": crate::html::nick_color(&sender),
                "html": mark(&s.text),
                "when": t.format("%b %-d, %H:%M").to_string(),
            })
        })
        .collect();
    v.into()
}

/// Undo URL percent-encoding (file URLs from drag and drop and file dialogs).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Chat volume over the last 30 minutes in 12 bins, oldest first, scaled 0..=8.
/// Empty when the buffer has been quiet, so idle rooms draw nothing.
fn pulse(lines: &std::collections::VecDeque<murk_core::Line>) -> Vec<u8> {
    use murk_core::LineKind;
    const BINS: usize = 12;
    const SPAN: u64 = 30 * 60;
    let now = std::time::SystemTime::now();
    let mut bins = [0u32; BINS];
    for l in lines.iter().rev() {
        let Ok(age) = now.duration_since(l.time) else {
            continue;
        };
        let age = age.as_secs();
        if age >= SPAN {
            break;
        }
        if matches!(
            l.kind,
            LineKind::Privmsg | LineKind::Action | LineKind::Notice
        ) {
            bins[BINS - 1 - (age * BINS as u64 / SPAN) as usize] += 1;
        }
    }
    let max = *bins.iter().max().unwrap_or(&0);
    if max == 0 {
        return Vec::new();
    }
    // Scale against a floor so a single line does not look like a riot.
    let top = max.max(6);
    bins.iter()
        .map(|&n| ((n * 8).div_ceil(top)) as u8)
        .collect()
}

/// The FILEHOST URL the active buffer's network advertises (`draft/FILEHOST`,
/// or soju's `soju.im/FILEHOST`), with the network's display name.
fn active_filehost(app: &App) -> Option<(String, String)> {
    let net = app.buffers.get(app.active).map(|b| b.network)?;
    let url = app
        .engine
        .with_state(net, |s| {
            ["DRAFT/FILEHOST", "SOJU.IM/FILEHOST"]
                .iter()
                .find_map(|k| s.isupport.get(k).flatten().map(str::to_string))
        })
        .flatten()
        .filter(|u| u.starts_with("https://"))?;
    let name = app
        .networks
        .get(&net)
        .map(|n| n.name.clone())
        .unwrap_or_default();
    Some((url, name))
}

/// The SASL PLAIN login configured for the network called `name`.
fn plain_login(app: &App, name: &str) -> Option<(String, murk_config::Secret)> {
    let n = app
        .config
        .networks
        .iter()
        .find(|n| n.name.eq_ignore_ascii_case(name))?;
    match n.sasl.clone() {
        Some(murk_config::SaslConfig::Plain { username, password }) => Some((username, password)),
        _ => None,
    }
}

fn upload_configured(app: &App) -> bool {
    app.config
        .upload
        .url
        .as_ref()
        .is_some_and(|u| !u.trim().is_empty())
}

/// Whether a file shared from the active buffer has somewhere to go. Cheap:
/// it reads no secrets, so the UI can ask on every drop and buffer switch.
fn upload_ready(app: &App) -> bool {
    let filehost = active_filehost(app).is_some_and(|(_, name)| plain_login(app, &name).is_some());
    filehost || upload_configured(app)
}

/// Where an upload from the active buffer goes, and how it logs in.
///
/// A network that advertises FILEHOST gets its own host, logged into with the
/// network's SASL PLAIN account as the spec describes. Anything else uses
/// `[upload]`. Each refusal names the case it hit, since they need different
/// fixes.
fn upload_target(app: &App) -> Result<(String, murk_media::upload::Auth), String> {
    use murk_media::upload::Auth;
    let filehost = active_filehost(app);
    if let Some((url, name)) = &filehost
        && let Some((user, password)) = plain_login(app, name)
    {
        let pass = password
            .resolve(app.host.secrets.as_ref())
            .map_err(|e| format!("Could not read the {name} password: {e}"))?;
        return Ok((url.clone(), Auth::Basic { user, pass }));
    }
    let Some(endpoint) = app
        .config
        .upload
        .url
        .clone()
        .filter(|u| !u.trim().is_empty())
    else {
        return Err(match filehost {
            Some((_, name)) => format!(
                "{name} has a file host, but uploading to it needs this network's SASL PLAIN \
                 login. Set the account and password in the network editor."
            ),
            None => {
                "This network has no file host. Set [upload] in the config to share files here."
                    .into()
            }
        });
    };
    let auth = match app
        .config
        .upload
        .token
        .as_ref()
        .map(|t| t.resolve(app.host.secrets.as_ref()))
    {
        Some(Ok(t)) => Auth::Bearer(t),
        Some(Err(e)) => return Err(format!("Could not read the upload token: {e}")),
        None => Auth::None,
    };
    Ok((endpoint, auth))
}

enum UploadSource {
    Path(std::path::PathBuf),
    Bytes {
        data: Vec<u8>,
        name: String,
        mime: &'static str,
    },
}

enum ClipMedia {
    /// Files copied in a file manager.
    Files(Vec<std::path::PathBuf>),
    /// A copied bitmap (a screenshot, "Copy image"), encoded as PNG.
    Image(Vec<u8>),
    Nothing,
}

/// What on the clipboard could be shared as media. Plain text is `Nothing`, so
/// the caller falls back to an ordinary text paste.
fn read_clipboard_media() -> ClipMedia {
    let Ok(mut clip) = arboard::Clipboard::new() else {
        return ClipMedia::Nothing;
    };
    if let Ok(files) = clip.get().file_list() {
        let files: Vec<_> = files.into_iter().filter(|p| p.is_file()).collect();
        if !files.is_empty() {
            return ClipMedia::Files(files);
        }
    }
    // A bitmap only counts when there is no text: copying text out of some apps
    // also places a rendered image of it on the clipboard.
    if clip.get_text().is_ok_and(|t| !t.trim().is_empty()) {
        return ClipMedia::Nothing;
    }
    match clip.get_image() {
        Ok(img) => encode_png(img.width as u32, img.height as u32, &img.bytes)
            .map(ClipMedia::Image)
            .unwrap_or(ClipMedia::Nothing),
        Err(_) => ClipMedia::Nothing,
    }
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || rgba.len() != (width * height * 4) as usize {
        return None;
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    Some(out)
}

/// A filename-safe local timestamp for pasted images: 20261111-143005.
fn chrono_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // UTC is fine here: the name only has to be unique and roughly sortable.
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// QML hands over file:///C:/x on Windows and file:///home/x elsewhere.
fn local_path(file: &str) -> String {
    let path = match file.strip_prefix("file:///") {
        Some(p) if cfg!(windows) => p.to_string(),
        Some(p) => format!("/{p}"),
        None => file.to_string(),
    };
    percent_decode(&path)
}

fn settings_json(app: &App) -> serde_json::Value {
    let ui = &app.config.ui;
    serde_json::json!({
        "theme": ui.theme,
        "layout": ui.layout,
        "fontSize": ui.font_size,
        "showJoinsParts": ui.show_joins_parts,
        "nicklist": ui.nicklist,
        "highlights": ui.highlights,
        "inlineMedia": ui.inline_media,
        "notifyDesktop": ui.notify_desktop,
        "notifySound": ui.notify_sound,
        "updateCheck": app.config.update.check,
        "version": env!("CARGO_PKG_VERSION"),
        "uploadReady": upload_ready(app),
        "friends": app.friends().into_iter()
            .map(|(nick, nets)| serde_json::json!({ "nick": nick, "online": nets }))
            .collect::<Vec<_>>(),
    })
}

impl qobject::Controller {
    fn app_mut(self: Pin<&mut Self>) -> Option<&mut App> {
        self.rust_mut().get_mut().app.as_mut()
    }

    pub fn start(mut self: Pin<&mut Self>) {
        if self.app.is_some() {
            return;
        }
        let path = crate::config_path();
        let config = match murk_config::Config::load(&path) {
            Ok(c) => c,
            Err(e) => {
                self.as_mut().set_status(qs(&format!("Config error: {e}")));
                return;
            }
        };
        if !path.exists() {
            let _ = config.save(&path);
        }
        let dir = murk_desktop::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let store = murk_store::Store::open(dir.join("logs.db")).ok();
        let engine = Engine::new();
        let mut events = engine.subscribe();
        let mut app = App::new(engine, store, config, murk_desktop::host());
        let startup: Vec<String> = app
            .config
            .networks
            .iter()
            .filter(|n| n.autoconnect)
            .map(|n| n.name.clone())
            .collect();
        for name in startup {
            if let Err(e) = app.connect(&name) {
                app.set_status(e);
            }
        }
        app.config_path = Some(path.clone());
        let settings = json_str(&settings_json(&app));
        {
            let r = self.as_mut().rust_mut().get_mut();
            r.app = Some(app);
            r.path = path;
        }
        self.as_mut().set_settings(settings);

        // Batch events so a burst (joins, NAMES, playback) is one UI update.
        let qt = self.qt_thread();
        let rt = crate::runtime();
        std::thread::spawn(move || {
            rt.block_on(async move {
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    let first = match events.recv().await {
                        Ok(e) => e,
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => return,
                    };
                    let mut batch = vec![first];
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                    while let Ok(e) = events.try_recv() {
                        batch.push(e);
                    }
                    if qt.queue(move |mut c| c.as_mut().apply(batch)).is_err() {
                        return;
                    }
                }
            });
        });
        self.as_mut().set_ready(true);
        self.as_mut().refresh();
        self.check_update(false);
    }

    fn apply(mut self: Pin<&mut Self>, batch: Vec<Event>) {
        let mut dirty = Vec::new();
        let mut whois: Vec<murk_core::Whois> = Vec::new();
        let mut listed: Option<Vec<serde_json::Value>> = None;
        let mut alert = None;
        {
            let Some(app) = self.as_mut().app_mut() else {
                return;
            };
            for e in batch {
                match &e {
                    Event::Line(l)
                        if !l.own
                            && !l.history
                            && matches!(
                                l.kind,
                                LineKind::Privmsg | LineKind::Action | LineKind::Notice
                            ) =>
                    {
                        let query = l.buffer.as_deref().is_some_and(|b| {
                            !b.starts_with(['#', '&', '!', '+'])
                                && l.sender
                                    .as_deref()
                                    .is_some_and(|s| s.eq_ignore_ascii_case(b))
                        });
                        let idx = app.buffer_index(l.network, l.buffer.as_deref());
                        if app.should_alert(idx, l.highlight, query) {
                            let sender = l.sender.clone().unwrap_or_default();
                            let title = match (&l.buffer, query) {
                                (Some(b), false) => format!("{sender} in {b}"),
                                _ => sender.clone(),
                            };
                            alert = Some((
                                title,
                                murk_proto::format::strip(&l.text),
                                l.network,
                                l.buffer.clone(),
                            ));
                        }
                    }
                    Event::React { msgid, .. } => dirty.push(msgid.clone()),
                    Event::Whois { info, .. } => whois.push(info.clone()),
                    Event::ChannelList { channels, .. } => {
                        listed = Some(
                            channels
                                .iter()
                                .map(|c| {
                                    serde_json::json!({
                                        "name": c.name,
                                        "users": c.users,
                                        "topic": murk_proto::format::strip(&c.topic),
                                    })
                                })
                                .collect::<Vec<_>>(),
                        )
                    }
                    _ => {}
                }
                app.handle_event(e);
            }
            app.bell = false;
        }
        self.as_mut().rust_mut().get_mut().dirty.extend(dirty);
        if let Some(l) = listed {
            self.as_mut().channel_list(json_str(&l.into()));
        }
        for w in whois {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let since = |secs: u64| {
                let d = secs;
                match d {
                    0..60 => format!("{d}s"),
                    60..3600 => format!("{}m", d / 60),
                    3600..86400 => format!("{}h {}m", d / 3600, (d % 3600) / 60),
                    _ => format!("{}d {}h", d / 86400, (d % 86400) / 3600),
                }
            };
            let json = serde_json::json!({
                "nick": w.nick,
                "initial": model::initial(&w.nick),
                "color": crate::html::nick_color(&w.nick),
                "mask": format!("{}@{}", w.user, w.host),
                "realname": murk_proto::format::strip(&w.realname),
                "server": w.server,
                "account": w.account.unwrap_or_default(),
                "channels": w.channels,
                "idle": w.idle_secs.map(since).unwrap_or_default(),
                "online": w.signon.map(|s| since(now.saturating_sub(s))).unwrap_or_default(),
                "away": w.away.unwrap_or_default(),
                "operator": w.operator,
                "secure": w.secure,
            });
            self.as_mut().whois_ready(qs(&w.nick), json_str(&json));
        }
        if let Some((title, text, net, buf)) = alert {
            let idx = self
                .as_mut()
                .app_mut()
                .map(|a| a.buffer_index(net, buf.as_deref()) as i32)
                .unwrap_or(-1);
            self.as_mut().alert(qs(&title), qs(&text), idx);
        }
        self.as_mut().refresh();
        let done = self.app.as_ref().is_some_and(|app| {
            app.quit
                && app
                    .networks
                    .values()
                    .all(|n| n.state == ConnState::Disconnected)
        });
        if done {
            self.finish();
        }
    }

    /// Push the app state into properties, and new lines into the view.
    fn refresh(mut self: Pin<&mut Self>) {
        let prev = self.shown.clone();
        let dirty = std::mem::take(&mut self.as_mut().rust_mut().get_mut().dirty);
        let Some(app) = self.as_mut().app_mut() else {
            return;
        };
        let active = app.active;
        let mut list = Vec::new();
        let mut last_net = None;
        for (i, b) in app.buffers.iter().enumerate() {
            let net = app.networks.get(&b.network);
            let net_name = net.map(|n| n.name.clone()).unwrap_or_default();
            list.push(serde_json::json!({
                "index": i,
                "name": b.name.clone().unwrap_or_else(|| net_name.clone()),
                "network": net_name,
                "firstOfNetwork": last_net != Some(b.network),
                "server": b.name.is_none(),
                "channel": b.is_channel_like(),
                "unread": b.unread,
                "highlight": b.highlighted,
                "joined": b.joined || b.name.is_none() || !b.is_channel_like(),
                "state": match net.map(|n| n.state) {
                    Some(ConnState::Connected) => "connected",
                    Some(ConnState::Connecting) | Some(ConnState::Registering) => "connecting",
                    _ => "disconnected",
                },
                "active": i == active,
                "typing": !b.typing.is_empty(),
                "muted": app.is_muted(i),
                "notify": app.notify_level(i).name(),
                "pulse": pulse(&b.lines),
            }));
            last_net = Some(b.network);
        }
        let buffers = json_str(&serde_json::Value::Array(list));

        let mut title = String::new();
        let mut network = String::new();
        let mut topic = String::new();
        let mut modes = String::new();
        let mut kind = "none";
        let mut nicks = serde_json::Value::Array(vec![]);
        let mut own_nick = String::new();
        let mut typing = String::new();
        let mut shown = Shown::default();
        let mut reset = None;
        let mut appended = None;
        let mut changed = Vec::new();
        if let Some(b) = app.buffers.get(active) {
            let net = app.networks.get(&b.network);
            own_nick = net.map(|n| n.nick.clone()).unwrap_or_default();
            network = net.map(|n| n.name.clone()).unwrap_or_default();
            kind = if b.name.is_none() {
                "server"
            } else if b.is_channel_like() {
                "channel"
            } else {
                "query"
            };
            title = match (&b.name, net) {
                (Some(n), _) => n.clone(),
                (None, Some(net)) => net.name.clone(),
                (None, None) => String::new(),
            };
            if b.name.is_none()
                && let Some(n) = net
                && n.state == ConnState::Disconnected
            {
                topic = match &n.detail {
                    Some(d) => format!("Disconnected: {}", crate::html::escape(d)),
                    None => "Disconnected".into(),
                };
            }
            if let Some(name) = &b.name {
                let st = app.engine.with_state(b.network, |s| {
                    let ch = s.channel(name);
                    let topic = ch.and_then(|c| c.topic.clone());
                    let modes = ch.map(|c| c.modes.clone()).unwrap_or_default();
                    let members: Vec<_> = s
                        .sorted_members(name)
                        .into_iter()
                        .map(|m| {
                            serde_json::json!({
                                "prefix": m.highest_prefix().map(String::from).unwrap_or_default(),
                                "nick": m.nick,
                                "initial": model::initial(&m.nick),
                                "color": crate::html::nick_color(&m.nick),
                                "away": m.away,
                            })
                        })
                        .collect();
                    (topic, modes, members)
                });
                if let Some((t, m, list)) = st {
                    topic = t.map(|t| crate::html::styled(&t)).unwrap_or_default();
                    modes = if m.is_empty() { m } else { format!("+{m}") };
                    nicks = serde_json::Value::Array(list);
                }
            }
            if !b.typing.is_empty() {
                let mut who: Vec<&str> = b.typing.keys().map(String::as_str).collect();
                who.sort();
                typing = match who.len() {
                    1 => format!("{} is typing", who[0]),
                    2 => format!("{} and {} are typing", who[0], who[1]),
                    n => format!("{n} people are typing"),
                };
            }
            shown = Shown {
                buffer: Some((b.network, b.name.clone())),
                rev: b.rev,
                len: b.lines.len(),
                last: b.lines.back().map(|l| (l.time, l.text.clone())),
            };
            let me = own_nick.as_str();
            let all = || {
                (0..b.lines.len())
                    .map(|i| model::line(b, i, me))
                    .collect::<Vec<_>>()
            };
            if prev.buffer != shown.buffer || prev.last.is_none() {
                reset = Some(all());
            } else if prev.rev != shown.rev {
                if prev.last != shown.last {
                    // Find the last line the view has and send what follows it.
                    let pos = b.lines.iter().rev().take(2000).position(|l| {
                        prev.last
                            .as_ref()
                            .is_some_and(|(t, s)| *t == l.time && *s == l.text)
                    });
                    match pos {
                        Some(n) if b.lines.len() >= prev.len => {
                            let start = b.lines.len() - n;
                            appended = Some(
                                (start..b.lines.len())
                                    .map(|i| model::line(b, i, me))
                                    .collect::<Vec<_>>(),
                            );
                            // The line before may have been the end of a membership run that now continues.
                            if start > 0
                                && start < b.lines.len()
                                && murk_client::fold::is_foldable(&b.lines[start - 1])
                                && murk_client::fold::is_foldable(&b.lines[start])
                            {
                                changed.push(((start - 1) as i32, model::line(b, start - 1, me)));
                            }
                        }
                        _ => reset = Some(all()),
                    }
                } else if prev.len != shown.len {
                    reset = Some(all());
                }
                if reset.is_none() {
                    for id in &dirty {
                        if let Some(i) =
                            b.lines.iter().rposition(|l| l.msgid.as_deref() == Some(id))
                        {
                            changed.push((i as i32, model::line(b, i, me)));
                        }
                    }
                }
            }
        } else if prev.buffer.is_some() {
            reset = Some(vec![]);
        }
        let status = app
            .status
            .as_ref()
            .map(|(s, _)| s.clone())
            .unwrap_or_default();
        let transfers: Vec<_> = app
            .transfers
            .list
            .iter()
            .map(|t| {
                use murk_client::dcc::{State, human_size};
                let (state, error) = match &t.state {
                    State::Offered => ("offered", String::new()),
                    State::Waiting => ("waiting", String::new()),
                    State::Active => ("active", String::new()),
                    State::Done => ("done", String::new()),
                    State::Failed(e) => ("failed", e.clone()),
                    State::Declined => ("declined", String::new()),
                };
                serde_json::json!({
                    "id": t.id,
                    "peer": t.peer,
                    "file": t.filename,
                    "outgoing": t.outgoing,
                    "state": state,
                    "error": error,
                    "progress": t.size.filter(|s| *s > 0).map(|s| t.done as f64 / s as f64).unwrap_or(0.0),
                    "sizeText": t.size.map(human_size).unwrap_or_else(|| "unknown size".into()),
                    "doneText": human_size(t.done),
                    "rateText": format!("{}/s", human_size(t.rate as u64)),
                    "path": t.path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
                })
            })
            .collect();
        let transfers = json_str(&transfers.into());
        let draft = app.editor.text().to_string();
        let reply = match app.current().and_then(|b| b.reply.as_ref()) {
            Some(r) => {
                serde_json::json!({ "msgid": r.msgid, "sender": r.sender, "text": r.text })
            }
            None => serde_json::Value::Null,
        };
        // Commands like /theme change settings too; pick that up here.
        let settings = json_str(&settings_json(app));

        let mut this = self.as_mut();
        if *this.settings() != settings {
            this.as_mut().set_settings(settings);
        }
        if *this.transfers() != transfers {
            this.as_mut().set_transfers(transfers);
        }
        let moved = prev.buffer != shown.buffer;
        this.as_mut().rust_mut().get_mut().shown = shown;
        if *this.buffers() != buffers {
            this.as_mut().set_buffers(buffers);
        }
        this.as_mut().set_active(active as i32);
        this.as_mut().set_title(qs(&title));
        this.as_mut().set_network(qs(&network));
        this.as_mut().set_topic(qs(&topic));
        this.as_mut().set_modes(qs(&modes));
        let nicks = json_str(&nicks);
        if *this.nicks() != nicks {
            this.as_mut().set_nicks(nicks);
        }
        this.as_mut().set_status(qs(&status));
        this.as_mut().set_typing(qs(&typing));
        this.as_mut().set_nick(qs(&own_nick));
        this.as_mut().set_kind(qs(kind));
        if moved {
            this.as_mut().draft_changed(qs(&draft), json_str(&reply));
        }
        if let Some(r) = reset {
            this.as_mut().lines_reset(json_str(&r.into()));
        } else if let Some(a) = appended
            && !a.is_empty()
        {
            this.as_mut().lines_appended(json_str(&a.into()));
        }
        for (i, l) in changed {
            this.as_mut().line_changed(i, json_str(&l));
        }
    }

    fn with_app(mut self: Pin<&mut Self>, f: impl FnOnce(&mut App)) {
        let mut req = None;
        if let Some(app) = self.as_mut().app_mut() {
            f(app);
            req = app.update_request.take();
        }
        self.as_mut().refresh();
        match req {
            Some(murk_client::app::UpdateRequest::Check) => self.check_update(true),
            Some(murk_client::app::UpdateRequest::Install) => {
                if self.upd.available.is_some() {
                    self.install_update();
                } else {
                    self.as_mut().rust_mut().get_mut().upd.install_when_found = true;
                    self.check_update(true);
                }
            }
            None => {}
        }
    }

    pub fn submit(self: Pin<&mut Self>, text: &QString) {
        let text = text.to_string();
        self.with_app(|app| {
            app.editor.set(text);
            app.submit();
        });
    }

    pub fn submit_to(self: Pin<&mut Self>, index: i32, text: &QString) {
        let text = text.to_string();
        if index < 0 || text.trim().is_empty() {
            return;
        }
        self.with_app(|app| app.submit_to(index as usize, &text));
    }

    pub fn reply(self: Pin<&mut Self>, msgid: &QString, text: &QString) {
        let (msgid, text) = (msgid.to_string(), text.to_string());
        self.with_app(|app| {
            // Record in input history like any other line.
            app.editor.set(text.clone());
            let _ = app.editor.take();
            app.reply(&msgid, &text);
        });
    }

    pub fn react(self: Pin<&mut Self>, msgid: &QString, emoji: &QString) {
        let (msgid, emoji) = (msgid.to_string(), emoji.to_string());
        self.with_app(|app| app.react(&msgid, &emoji));
    }

    pub fn switch_to(self: Pin<&mut Self>, index: i32) {
        self.with_app(|app| app.switch(index.max(0) as usize));
    }

    pub fn switch_relative(self: Pin<&mut Self>, delta: i32) {
        self.with_app(|app| app.switch_relative(delta as isize));
    }

    pub fn switch_activity(self: Pin<&mut Self>) {
        self.with_app(|app| app.switch_activity());
    }

    pub fn load_older(mut self: Pin<&mut Self>) {
        if let Some(app) = self.as_mut().app_mut() {
            app.load_older();
        }
        // Prepends invalidate positions; force a full reset.
        self.as_mut().rust_mut().get_mut().shown.last = None;
        self.refresh();
    }

    pub fn tick(self: Pin<&mut Self>) {
        self.with_app(|app| app.tick());
    }

    pub fn edited(mut self: Pin<&mut Self>, text: &QString) {
        if let Some(app) = self.as_mut().app_mut() {
            let text = text.to_string();
            if app.editor.text() != text {
                app.editor.set(text);
            }
            app.typing_changed();
        }
    }

    pub fn set_reply(mut self: Pin<&mut Self>, msgid: &QString, sender: &QString, text: &QString) {
        if let Some(app) = self.as_mut().app_mut()
            && let Some(b) = app.buffers.get_mut(app.active)
        {
            let msgid = msgid.to_string();
            b.reply = (!msgid.is_empty()).then(|| murk_client::Reply {
                msgid,
                sender: sender.to_string(),
                text: text.to_string(),
            });
        }
    }

    pub fn complete(mut self: Pin<&mut Self>, text: &QString) -> QString {
        let text = text.to_string();
        let Some(app) = self.as_mut().app_mut() else {
            return qs(&text);
        };
        if app.editor.text() != text {
            app.editor.set(text);
        }
        let words = app
            .editor
            .completion_prefix()
            .map(|p| app.completions(&p))
            .unwrap_or_default();
        app.editor.complete(|_| words);
        qs(app.editor.text())
    }

    pub fn history(mut self: Pin<&mut Self>, text: &QString, up: bool) -> QString {
        let text = text.to_string();
        let Some(app) = self.as_mut().app_mut() else {
            return qs(&text);
        };
        if app.editor.text() != text {
            app.editor.set(text);
        }
        if up {
            app.editor.history_up();
        } else {
            app.editor.history_down();
        }
        qs(app.editor.text())
    }

    pub fn emoji_catalog(&self) -> QString {
        let v: Vec<_> = murk_client::emoji::EMOJI
            .iter()
            .map(|(c, e, cat)| serde_json::json!({ "code": c, "emoji": e, "category": cat }))
            .collect();
        json_str(&v.into())
    }

    pub fn quick_reactions(&self) -> QString {
        json_str(&murk_client::emoji::QUICK_REACTIONS.into())
    }

    pub fn preview_html(&self, text: &QString) -> QString {
        let text = text.to_string();
        let mirc = text.chars().any(|c| {
            matches!(
                c,
                '\x02' | '\x03' | '\x04' | '\x11' | '\x16' | '\x1d' | '\x1e' | '\x1f'
            )
        });
        if text.starts_with('/') || !(mirc || murk_proto::markdown::has_markup(&text)) {
            return QString::default();
        }
        QString::from(crate::html::styled(&text).replace('\n', "<br>").as_str())
    }

    pub fn whois(mut self: Pin<&mut Self>, nick: &QString) {
        let nick = nick.to_string();
        if nick.is_empty() || nick.contains(char::is_whitespace) {
            return;
        }
        if let Some(app) = self.as_mut().app_mut()
            && let Some(net) = app.current().map(|b| b.network)
        {
            app.engine
                .send(net, murk_core::Command::Raw(format!("WHOIS {nick} {nick}")));
        }
    }

    pub fn buffer_action(mut self: Pin<&mut Self>, index: i32, action: &QString) {
        let action = action.to_string();
        let path = self.path.clone();
        if let Some(app) = self.as_mut().app_mut() {
            let i = index.max(0) as usize;
            if i < app.buffers.len() {
                match action.as_str() {
                    "mute" | "unmute" => {
                        app.set_muted(i, action == "mute");
                        if let Err(e) = app.config.save(&path) {
                            app.set_status(format!("Could not save settings: {e}"));
                        }
                    }
                    a if a.starts_with("notify:") => {
                        if let Some(level) = murk_client::NotifyLevel::parse(&a[7..]) {
                            app.set_notify_level(i, level);
                            if let Err(e) = app.config.save(&path) {
                                app.set_status(format!("Could not save settings: {e}"));
                            }
                        }
                    }
                    "read" => app.mark_read_at(i),
                    // These act on a buffer the way typing the command in it would.
                    "close" | "connect" | "disconnect" => {
                        let back = app.active;
                        app.switch(i);
                        app.submit_text(&format!("/{action}"));
                        if action != "close" && back < app.buffers.len() {
                            app.switch(back);
                        }
                    }
                    _ => {}
                }
            }
        }
        self.refresh();
    }

    pub fn dcc_accept(self: Pin<&mut Self>, id: i32) {
        self.with_app(|a| a.dcc_accept(Some(id as u32)));
    }

    pub fn dcc_decline(self: Pin<&mut Self>, id: i32) {
        self.with_app(|a| a.dcc_decline(id as u32));
    }

    pub fn dcc_send(self: Pin<&mut Self>, nick: &QString, file: &QString) {
        let nick = nick.to_string();
        let path = local_path(&file.to_string());
        self.with_app(|a| a.dcc_send(&nick, &path));
    }

    pub fn upload_file(self: Pin<&mut Self>, file: &QString) -> i32 {
        let path = std::path::PathBuf::from(local_path(&file.to_string()));
        self.start_upload(UploadSource::Path(path))
    }

    pub fn can_upload(&self) -> bool {
        self.app.as_ref().is_some_and(upload_ready)
    }

    pub fn paste_media(mut self: Pin<&mut Self>) -> QString {
        let started: Vec<serde_json::Value> = match read_clipboard_media() {
            ClipMedia::Files(paths) => paths
                .into_iter()
                .filter_map(|p| {
                    let name = p.file_name()?.to_string_lossy().into_owned();
                    let id = self.as_mut().start_upload(UploadSource::Path(p));
                    (id >= 0).then(|| serde_json::json!({ "id": id, "name": name }))
                })
                .collect(),
            ClipMedia::Image(png) => {
                let name = format!("pasted-{}.png", chrono_stamp());
                let id = self.as_mut().start_upload(UploadSource::Bytes {
                    data: png,
                    name: name.clone(),
                    mime: "image/png",
                });
                if id >= 0 {
                    vec![serde_json::json!({ "id": id, "name": name })]
                } else {
                    Vec::new()
                }
            }
            ClipMedia::Nothing => Vec::new(),
        };
        json_str(&serde_json::Value::Array(started))
    }

    pub fn copy_text(&self, text: &QString) {
        if let Ok(mut clip) = arboard::Clipboard::new() {
            let _ = clip.set_text(text.to_string());
        }
    }

    fn start_upload(mut self: Pin<&mut Self>, source: UploadSource) -> i32 {
        let Some(app) = self.app.as_ref() else {
            return -1;
        };
        let (endpoint, auth) = match upload_target(app) {
            Ok(t) => t,
            Err(msg) => {
                let qt = self.qt_thread();
                let _ = qt.queue(move |c| c.upload_finished(-1, QString::default(), qs(&msg)));
                return -1;
            }
        };
        let id = {
            let r = self.as_mut().rust_mut().get_mut();
            r.next_upload += 1;
            r.next_upload
        };
        let qt = self.qt_thread();
        let qt_progress = self.qt_thread();
        crate::runtime().spawn(async move {
            // Coalesce progress to whole percents so the UI thread is not flooded.
            let last = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
            let progress = move |sent: u64, total: u64| {
                let pct = sent * 100 / total.max(1);
                if last.swap(pct, std::sync::atomic::Ordering::Relaxed) != pct {
                    let _ = qt_progress.queue(move |c| c.upload_progress(id, pct as f64 / 100.0));
                }
            };
            let result = match source {
                UploadSource::Path(path) => {
                    murk_media::upload::upload(&endpoint, auth, &path, progress).await
                }
                UploadSource::Bytes { data, name, mime } => {
                    murk_media::upload::upload_bytes(&endpoint, auth, data, name, mime, progress)
                        .await
                }
            };
            let _ = qt.queue(move |c| match result {
                Ok(url) => c.upload_finished(id, qs(&url), QString::default()),
                Err(e) => c.upload_finished(id, QString::default(), qs(&e)),
            });
        });
        id
    }

    pub fn misspelled(&self, text: &QString) -> QString {
        let text = text.to_string();
        if text.starts_with('/') && !text.to_lowercase().starts_with("/me ") {
            return qs("[]");
        }
        // Nicks in the current channel are never typos.
        let nicks: Vec<String> = self
            .app
            .as_ref()
            .and_then(|a| {
                let b = a.current()?;
                let name = b.name.clone()?;
                a.engine.with_state(b.network, |s| {
                    s.sorted_members(&name)
                        .into_iter()
                        .map(|m| m.nick)
                        .collect()
                })
            })
            .unwrap_or_default();
        let ranges: Vec<_> = crate::spell::check(&text)
            .into_iter()
            .filter(|&(s, l)| !crate::spell::ignorable(&text, s, l, &nicks))
            .map(|(s, l)| serde_json::json!([s, l]))
            .collect();
        json_str(&ranges.into())
    }

    pub fn suggestions(&self, word: &QString) -> QString {
        json_str(&crate::spell::suggest(&word.to_string()).into())
    }

    pub fn learn_word(&self, word: &QString) {
        crate::spell::add(&word.to_string());
    }

    pub fn search(&self, query: &QString) -> QString {
        let q = query.to_string();
        let Some(store) = self.app.as_ref().and_then(|a| a.store.as_ref()) else {
            return qs("[]");
        };
        if q.trim().is_empty() {
            return qs("[]");
        }
        let hits = store.search(&q, None, None, 200).unwrap_or_default();
        json_str(&stored_json(&hits, Some(&q)))
    }

    pub fn mentions(&self) -> QString {
        let Some(store) = self.app.as_ref().and_then(|a| a.store.as_ref()) else {
            return qs("[]");
        };
        json_str(&stored_json(&store.mentions(300).unwrap_or_default(), None))
    }

    pub fn open_stored(mut self: Pin<&mut Self>, network: &QString, buffer: &QString) -> bool {
        let (n, b) = (network.to_string(), buffer.to_string());
        let ok = self
            .as_mut()
            .app_mut()
            .is_some_and(|a| a.open_stored(&n, &b));
        self.refresh();
        ok
    }

    pub fn request_preview(mut self: Pin<&mut Self>, url: &QString) {
        if self.app.as_ref().is_some_and(|a| !a.config.ui.inline_media) {
            return;
        }
        if self.previewer.is_none() {
            let dir = murk_desktop::data_dir().join("media");
            let p = murk_media::Previewer::new(dir).ok();
            self.as_mut().rust_mut().get_mut().previewer = p;
        }
        let Some(p) = self.previewer.clone() else {
            return;
        };
        let url = url.to_string();
        let qt = self.qt_thread();
        crate::runtime().spawn(async move {
            let preview = p.preview(&url).await;
            let json = match preview {
                Some(p) => serde_json::json!({
                    "url": p.url,
                    "kind": p.kind,
                    "title": p.title,
                    "description": p.description,
                    "site": p.site,
                    "image": p.image.map(|i| format!("file:///{}", i.display().to_string().replace('\\', "/").trim_start_matches('/'))),
                }),
                None => serde_json::Value::Null,
            };
            let _ = qt.queue(move |c| c.preview_ready(qs(&url), json_str(&json)));
        });
    }

    pub fn commands(&self) -> QString {
        let mut v: Vec<_> = murk_core::input::HELP
            .iter()
            .map(|(n, u)| serde_json::json!({ "name": n, "usage": u }))
            .collect();
        v.push(serde_json::json!({ "name": "script", "usage": "/script [list|reload]" }));
        v.push(serde_json::json!({ "name": "update", "usage": "/update [check|install]" }));
        if let Some(s) = self.app.as_ref().and_then(|a| a.scripts.as_ref()) {
            for (n, u) in s.commands() {
                v.push(serde_json::json!({ "name": n, "usage": format!("{u}  (script)") }));
            }
        }
        json_str(&v.into())
    }

    pub fn notify(&self, title: &QString, text: &QString) {
        let (title, text) = (title.to_string(), text.to_string());
        let sound = self.app.as_ref().is_none_or(|a| a.config.ui.notify_sound);
        // Toasts can block briefly while the shell answers; keep that off the UI thread.
        std::thread::spawn(move || {
            let mut n = notify_rust::Notification::new();
            n.appname("Murk").summary(&title).body(&text);
            // Without it Windows attributes the toast to PowerShell.
            #[cfg(windows)]
            n.app_id(crate::AUMID);
            // Without a sound name Windows posts the toast silently.
            if sound {
                n.sound_name(if cfg!(target_os = "macos") {
                    "Glass"
                } else {
                    "IM"
                });
            }
            let _ = n.show();
        });
    }

    pub fn set_badge(&self, count: i32) {
        qobject::set_badge_number(count.max(0));
    }

    pub fn set_setting(mut self: Pin<&mut Self>, key: &QString, value: &QString) {
        let key = key.to_string();
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&value.to_string()) else {
            return;
        };
        let path = self.path.clone();
        let Some(app) = self.as_mut().app_mut() else {
            return;
        };
        let ui = &mut app.config.ui;
        match (key.as_str(), &v) {
            ("theme", serde_json::Value::String(s)) => ui.theme = s.clone(),
            ("layout", serde_json::Value::String(s)) => ui.layout = s.clone(),
            ("fontSize", serde_json::Value::Number(n)) => {
                ui.font_size = n.as_u64().unwrap_or(11).clamp(8, 24) as u32
            }
            ("showJoinsParts", serde_json::Value::Bool(b)) => ui.show_joins_parts = *b,
            ("nicklist", serde_json::Value::Bool(b)) => ui.nicklist = *b,
            ("inlineMedia", serde_json::Value::Bool(b)) => ui.inline_media = *b,
            ("notifyDesktop", serde_json::Value::Bool(b)) => ui.notify_desktop = *b,
            ("notifySound", serde_json::Value::Bool(b)) => ui.notify_sound = *b,
            ("updateCheck", serde_json::Value::Bool(b)) => app.config.update.check = *b,
            ("highlights", serde_json::Value::Array(a)) => {
                ui.highlights = a
                    .iter()
                    .filter_map(|x| x.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            }
            _ => return,
        }
        if let Err(e) = app.config.save(&path) {
            app.set_status(format!("Could not save settings: {e}"));
        }
        let s = json_str(&settings_json(app));
        self.as_mut().set_settings(s);
    }

    pub fn network_list(&self) -> QString {
        let Some(app) = &self.app else {
            return qs("[]");
        };
        let v: Vec<_> = app
            .config
            .networks
            .iter()
            .map(|n| {
                let state = app
                    .networks
                    .values()
                    .find(|x| x.name.eq_ignore_ascii_case(&n.name))
                    .map(|x| x.state);
                serde_json::json!({
                    "name": n.name,
                    "host": n.host,
                    "port": n.port,
                    "tls": n.tls,
                    "nick": n.nick.clone().unwrap_or_default(),
                    "autojoin": n.autojoin.join(" "),
                    "autoconnect": n.autoconnect,
                    "hasPassword": n.password.is_some(),
                    "saslUser": match &n.sasl {
                        Some(murk_config::SaslConfig::Plain { username, .. }) => username.clone(),
                        _ => String::new(),
                    },
                    "connected": matches!(state, Some(ConnState::Connected)),
                })
            })
            .collect();
        json_str(&v.into())
    }

    pub fn save_network(mut self: Pin<&mut Self>, json: &QString, connect: bool) -> QString {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&json.to_string()) else {
            return qs("Invalid network data");
        };
        let s = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let name = s("name");
        let host = s("host");
        if name.is_empty() || host.is_empty() {
            return qs("A network needs a name and a server address");
        }
        let path = self.path.clone();
        let Some(app) = self.as_mut().app_mut() else {
            return qs("Not ready");
        };
        let original = s("original");
        let key = if original.is_empty() {
            &name
        } else {
            &original
        };
        let existing = app
            .config
            .networks
            .iter()
            .position(|n| n.name.eq_ignore_ascii_case(key));
        let mut n = existing
            .map(|i| app.config.networks[i].clone())
            .unwrap_or_default();
        n.name = name.clone();
        n.host = host;
        n.port = v.get("port").and_then(|x| x.as_u64()).unwrap_or(6697) as u16;
        n.tls = v.get("tls").and_then(|x| x.as_bool()).unwrap_or(true);
        let nick = s("nick");
        n.nick = (!nick.is_empty()).then_some(nick);
        n.autojoin = s("autojoin")
            .split([' ', ','])
            .filter(|c| !c.is_empty())
            .map(|c| {
                if c.starts_with(['#', '&']) {
                    c.to_string()
                } else {
                    format!("#{c}")
                }
            })
            .collect();
        n.autoconnect = v
            .get("autoconnect")
            .and_then(|x| x.as_bool())
            .unwrap_or(true);
        // Secrets go to the OS keyring (Credential Manager on Windows), never the config file.
        let password = s("password");
        if !password.is_empty() {
            match murk_config::Secret::store(
                app.host.secrets.as_ref(),
                &format!("{name}/server"),
                &password,
            ) {
                Ok(secret) => n.password = Some(secret),
                Err(e) => {
                    return qs(&format!(
                        "Could not save the password to the system keyring: {e}"
                    ));
                }
            }
        }
        let sasl_user = s("saslUser");
        let sasl_pass = s("saslPassword");
        if sasl_user.is_empty() {
            n.sasl = None;
        } else if !sasl_pass.is_empty() {
            match murk_config::Secret::store(
                app.host.secrets.as_ref(),
                &format!("{name}/sasl"),
                &sasl_pass,
            ) {
                Ok(secret) => {
                    n.sasl = Some(murk_config::SaslConfig::Plain {
                        username: sasl_user,
                        password: secret,
                    })
                }
                Err(e) => {
                    return qs(&format!(
                        "Could not save the password to the system keyring: {e}"
                    ));
                }
            }
        } else if let Some(murk_config::SaslConfig::Plain { username, .. }) = &mut n.sasl {
            // Account renamed, password unchanged.
            *username = sasl_user;
        } else {
            return qs("Enter the account password to log in with SASL");
        }
        match existing {
            Some(i) => app.config.networks[i] = n,
            None => app.config.networks.push(n),
        }
        let mut msg = String::new();
        if let Err(e) = app.config.save(&path) {
            msg = format!("Could not save: {e}");
        }
        if connect && msg.is_empty() {
            let running = app
                .networks
                .values()
                .any(|x| x.name.eq_ignore_ascii_case(&name) && x.state != ConnState::Disconnected);
            if !running && let Err(e) = app.connect(&name) {
                msg = e;
            }
        }
        self.refresh();
        qs(&msg)
    }

    pub fn remove_network(mut self: Pin<&mut Self>, name: &QString) {
        let name = name.to_string();
        let path = self.path.clone();
        if let Some(app) = self.as_mut().app_mut() {
            app.config
                .networks
                .retain(|n| !n.name.eq_ignore_ascii_case(&name));
            let _ = app.config.save(&path);
        }
        self.refresh();
    }

    pub fn config_path(&self) -> QString {
        qs(&self.path.display().to_string())
    }

    pub fn shutdown(mut self: Pin<&mut Self>) {
        let done = match self.as_mut().app_mut() {
            Some(app) => {
                app.submit_quit();
                app.networks
                    .values()
                    .all(|n| n.state == ConnState::Disconnected)
            }
            None => true,
        };
        if done {
            self.finish();
        }
    }

    fn finish(mut self: Pin<&mut Self>) {
        if let Some(exe) = self.as_mut().rust_mut().get_mut().upd.relaunch.take()
            && let Err(e) = murk_update::spawn(&exe)
        {
            eprintln!("murk-gui: {e}");
        }
        self.finished();
    }

    fn publish_update(self: Pin<&mut Self>, v: serde_json::Value) {
        self.set_update_info(json_str(&v));
    }

    pub fn check_update(mut self: Pin<&mut Self>, manual: bool) {
        if self.upd.busy {
            return;
        }
        let target = match murk_update::Target::detect(murk_update::Frontend::Gui) {
            Ok(t) => t,
            Err(e) => {
                if manual {
                    self.publish_update(
                        serde_json::json!({ "state": "error", "message": e, "manual": true }),
                    );
                }
                return;
            }
        };
        if !manual {
            let path = self.path.clone();
            let Some(app) = self.as_mut().app_mut() else {
                return;
            };
            let now = murk_update::now_secs();
            if !app.config.update.check || !murk_update::due(app.config.update.last_check, now) {
                return;
            }
            app.config.update.last_check = Some(now);
            let _ = app.config.save(&path);
        }
        self.as_mut().rust_mut().get_mut().upd.busy = true;
        if manual {
            self.as_mut()
                .publish_update(serde_json::json!({ "state": "checking", "manual": true }));
        }
        let qt = self.qt_thread();
        crate::runtime().spawn(async move {
            let r = murk_update::check(&target).await;
            let _ = qt.queue(move |c| c.update_checked(manual, r));
        });
    }

    fn update_checked(
        mut self: Pin<&mut Self>,
        manual: bool,
        r: Result<Option<murk_update::Update>, String>,
    ) {
        let install = {
            let upd = &mut self.as_mut().rust_mut().get_mut().upd;
            upd.busy = false;
            std::mem::take(&mut upd.install_when_found)
        };
        match r {
            Ok(Some(u)) => {
                let version = u.version.to_string();
                let skipped = self
                    .app
                    .as_ref()
                    .is_some_and(|a| a.config.update.skip.as_deref() == Some(version.as_str()));
                if skipped && !manual {
                    return;
                }
                self.as_mut().rust_mut().get_mut().upd.available = Some(u);
                self.as_mut().publish_update(
                    serde_json::json!({ "state": "available", "version": version, "manual": manual }),
                );
                if install {
                    self.install_update();
                }
            }
            Ok(None) if manual => self.publish_update(serde_json::json!({
                "state": "current", "version": env!("CARGO_PKG_VERSION"), "manual": true,
            })),
            Err(e) if manual => self.publish_update(
                serde_json::json!({ "state": "error", "message": e, "manual": true }),
            ),
            _ => {}
        }
    }

    pub fn install_update(mut self: Pin<&mut Self>) {
        if self.upd.busy {
            return;
        }
        let Some(update) = self.upd.available.clone() else {
            return;
        };
        let target = match murk_update::Target::detect(murk_update::Frontend::Gui) {
            Ok(t) => t,
            Err(e) => {
                self.publish_update(
                    serde_json::json!({ "state": "error", "message": e, "manual": true }),
                );
                return;
            }
        };
        self.as_mut().rust_mut().get_mut().upd.busy = true;
        let version = update.version.to_string();
        self.as_mut().publish_update(
            serde_json::json!({ "state": "downloading", "version": version, "progress": 0.0 }),
        );
        let qt = self.qt_thread();
        crate::runtime().spawn(async move {
            let dir = murk_update::download_dir();
            let pqt = qt.clone();
            let v = version.clone();
            let mut last = u64::MAX;
            let file = murk_update::download(&update, &dir, move |got, total| {
                // One queued call per percent, not one per network chunk.
                let pct = got * 100 / total.max(1);
                if pct != last {
                    last = pct;
                    let v = v.clone();
                    let _ = pqt.queue(move |c| {
                        c.publish_update(serde_json::json!({
                            "state": "downloading", "version": v, "progress": pct as f64 / 100.0,
                        }))
                    });
                }
            })
            .await;
            let result = match file {
                Ok(file) => {
                    let v = version.clone();
                    let _ = qt.queue(move |c| {
                        c.publish_update(serde_json::json!({ "state": "installing", "version": v }))
                    });
                    tokio::task::spawn_blocking(move || {
                        murk_update::install(&target, &file, murk_update::Frontend::Gui)
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
                }
                Err(e) => Err(e),
            };
            let _ = qt.queue(move |c| c.update_installed(version, result));
        });
    }

    fn update_installed(
        mut self: Pin<&mut Self>,
        version: String,
        r: Result<murk_update::After, String>,
    ) {
        match r {
            Ok(after) => {
                if let murk_update::After::Relaunch(exe) = after {
                    self.as_mut().rust_mut().get_mut().upd.relaunch = Some(exe);
                }
                self.as_mut().publish_update(serde_json::json!({
                    "state": "installing", "version": version, "message": "Restarting",
                }));
                self.shutdown();
            }
            Err(e) => {
                self.as_mut().rust_mut().get_mut().upd.busy = false;
                self.publish_update(serde_json::json!({
                    "state": "error", "version": version, "message": e, "manual": true, "retry": true,
                }));
            }
        }
    }

    pub fn skip_update(mut self: Pin<&mut Self>) {
        let path = self.path.clone();
        if let Some(u) = self.as_mut().rust_mut().get_mut().upd.available.take()
            && let Some(app) = self.as_mut().app_mut()
        {
            app.config.update.skip = Some(u.version.to_string());
            let _ = app.config.save(&path);
        }
        self.publish_update(serde_json::json!({ "state": "" }));
    }

    pub fn dismiss_update(self: Pin<&mut Self>) {
        self.publish_update(serde_json::json!({ "state": "" }));
    }
}
