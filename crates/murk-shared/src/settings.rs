//! Reading and changing the settings. The caller writes the file.

use murk_config::{Config, Previews};
use serde::Serialize;
use std::collections::BTreeMap;

/// The settings by the names `set` takes. Lists of people and what uploads need are
/// not here, as they depend on more than the configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub theme: String,
    /// The theme for a light appearance, if it has its own.
    pub theme_light: Option<String>,
    pub layout: String,
    pub font_size: u32,
    pub show_joins_parts: bool,
    pub nicklist: bool,
    pub highlights: Vec<String>,
    pub hidden_words: Vec<String>,
    pub inline_media: bool,
    pub previews: Previews,
    pub notify_desktop: bool,
    pub notify_sound: bool,
    pub hide_typing: bool,
    pub update_check: bool,
    /// Limits of the log, `None` for no limit.
    pub log_max_days: Option<u32>,
    pub log_max_mb: Option<u32>,
    /// Changed with `add_ignore` and `remove_ignore`.
    pub ignore: Vec<String>,
    /// Changed with `set_alias`.
    pub aliases: BTreeMap<String, String>,
    pub version: &'static str,
}

pub fn settings(config: &Config) -> Settings {
    let ui = &config.ui;
    Settings {
        theme: ui.theme.clone(),
        theme_light: ui.theme_light.clone(),
        layout: ui.layout.clone(),
        font_size: ui.font_size,
        show_joins_parts: ui.show_joins_parts,
        nicklist: ui.nicklist,
        highlights: ui.highlights.clone(),
        hidden_words: ui.hidden_words.clone(),
        inline_media: ui.inline_media,
        previews: previews(config),
        notify_desktop: ui.notify_desktop,
        notify_sound: ui.notify_sound,
        hide_typing: ui.hide_typing,
        update_check: config.update.check,
        log_max_days: config.log.limit.max_days,
        log_max_mb: config.log.limit.max_mb,
        ignore: config.ignore.clone(),
        aliases: config.aliases.clone(),
        version: env!("CARGO_PKG_VERSION"),
    }
}

/// When to load previews. `inline_media` decides between some and none, since a front
/// end that knows only that one may have changed it last.
pub fn previews(config: &Config) -> Previews {
    match config.ui.previews {
        _ if !config.ui.inline_media => Previews::Never,
        Some(Previews::Unmetered) => Previews::Unmetered,
        _ => Previews::Always,
    }
}

/// Change one setting, named as in the JSON of `Settings`. The value is JSON, or plain
/// text: `on` is written `true`, and a list is separated by commas.
///
/// An empty `themeLight` or log limit, or a limit of 0, takes the setting away. The
/// font size is kept between 8 and 24. On an error nothing has changed.
pub fn set(config: &mut Config, key: &str, value: &str) -> Result<(), String> {
    let value = value.trim();
    let bad = || format!("{value} is not a value for {key}");
    let flag = || value.parse::<bool>().map_err(|_| bad());
    let text = || {
        if value.starts_with('"') {
            json_string(value).ok_or_else(bad)
        } else {
            Ok(value.to_string())
        }
    };
    let words = || match value.strip_prefix('[') {
        Some(rest) => json_strings(rest).ok_or_else(bad),
        None => Ok(text()?.split(',').map(String::from).collect()),
    };
    let limit = || match text()?.as_str() {
        "" | "null" | "0" => Ok(None),
        n => n.parse::<u32>().map(Some).map_err(|_| bad()),
    };
    let ui = &mut config.ui;
    match key {
        "theme" => ui.theme = text()?,
        "themeLight" => ui.theme_light = Some(text()?).filter(|t| !t.is_empty() && t != "null"),
        "layout" => ui.layout = text()?,
        "fontSize" => {
            value.parse::<f64>().map_err(|_| bad())?;
            ui.font_size = value.parse::<u64>().unwrap_or(11).clamp(8, 24) as u32;
        }
        "showJoinsParts" => ui.show_joins_parts = flag()?,
        "nicklist" => ui.nicklist = flag()?,
        "inlineMedia" => {
            ui.inline_media = flag()?;
            // Only where it was set, so that the key does not appear by itself.
            ui.previews = match (ui.previews, ui.inline_media) {
                (Some(_), false) => Some(Previews::Never),
                (Some(Previews::Never), true) => Some(Previews::Always),
                (p, _) => p,
            };
        }
        "previews" => {
            let p = match text()?.as_str() {
                "always" => Previews::Always,
                "unmetered" => Previews::Unmetered,
                "never" => Previews::Never,
                _ => return Err(bad()),
            };
            ui.previews = Some(p);
            ui.inline_media = p != Previews::Never;
        }
        "notifyDesktop" => ui.notify_desktop = flag()?,
        "notifySound" => ui.notify_sound = flag()?,
        "hideTyping" => ui.hide_typing = flag()?,
        "updateCheck" => config.update.check = flag()?,
        "logMaxDays" => config.log.limit.max_days = limit()?,
        "logMaxMb" => config.log.limit.max_mb = limit()?,
        "highlights" => {
            let w = words()?;
            set_highlights(config, w);
        }
        "hiddenWords" => {
            let w = words()?;
            set_hidden_words(config, w);
        }
        _ => return Err(format!("There is no setting named {key}")),
    }
    Ok(())
}

/// A JSON string and what follows it.
fn json_text(s: &str) -> Option<(String, &str)> {
    let mut rest = s.trim_start().strip_prefix('"')?;
    // In UTF-16, as that is what `\u` escapes hold.
    let mut out: Vec<u16> = Vec::new();
    loop {
        let c = rest.chars().next()?;
        rest = &rest[c.len_utf8()..];
        let plain = match c {
            '"' => return Some((String::from_utf16_lossy(&out), rest)),
            '\\' => {
                let e = rest.chars().next()?;
                rest = &rest[e.len_utf8()..];
                match e {
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    '"' | '\\' | '/' => e,
                    'u' => {
                        out.push(u16::from_str_radix(rest.get(..4)?, 16).ok()?);
                        rest = &rest[4..];
                        continue;
                    }
                    _ => return None,
                }
            }
            c => c,
        };
        out.extend_from_slice(plain.encode_utf16(&mut [0; 2]));
    }
}

fn json_string(s: &str) -> Option<String> {
    let (text, rest) = json_text(s)?;
    rest.trim().is_empty().then_some(text)
}

/// The strings of a JSON array whose `[` has been read.
fn json_strings(s: &str) -> Option<Vec<String>> {
    let mut rest = s.trim_start();
    let mut out = Vec::new();
    if rest != "]" {
        loop {
            let (text, after) = json_text(rest)?;
            out.push(text);
            rest = after.trim_start();
            match rest.strip_prefix(',') {
                Some(more) => rest = more,
                None => break,
            }
        }
    }
    (rest == "]").then_some(out)
}

fn trimmed(words: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<String> {
    words
        .into_iter()
        .map(|w| w.as_ref().trim().to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Words that count as a mention. Empty ones are left out.
pub fn set_highlights(config: &mut Config, words: impl IntoIterator<Item = impl AsRef<str>>) {
    config.ui.highlights = trimmed(words);
}

/// Words that hide a message. Empty ones are left out.
pub fn set_hidden_words(config: &mut Config, words: impl IntoIterator<Item = impl AsRef<str>>) {
    config.ui.hidden_words = trimmed(words);
}

/// The form in which the client compares a mask: without a `!` against the nick alone,
/// otherwise against `nick!user@host`. A nick by itself is right as it is, and also
/// holds where the server does not tell the host.
fn ignore_mask(mask: &str) -> Option<String> {
    let mask = mask.trim();
    if mask.is_empty() || mask.contains(char::is_whitespace) {
        return None;
    }
    Some(match mask.split_once('@') {
        Some((user, _)) if !user.contains('!') => format!("*!{mask}"),
        _ => mask.to_string(),
    })
}

/// Ignore a nick, `user@host` or a full mask, with `*` and `?`. False if there is
/// nothing to add.
pub fn add_ignore(config: &mut Config, mask: &str) -> bool {
    let Some(mask) = ignore_mask(mask) else {
        return false;
    };
    let new = !config.ignore.iter().any(|m| m.eq_ignore_ascii_case(&mask));
    if new {
        config.ignore.push(mask);
    }
    new
}

/// False if it was not ignored.
pub fn remove_ignore(config: &mut Config, mask: &str) -> bool {
    let written = mask.trim();
    let mask = ignore_mask(mask);
    let before = config.ignore.len();
    config.ignore.retain(|m| {
        !m.eq_ignore_ascii_case(written)
            && !mask.as_ref().is_some_and(|x| m.eq_ignore_ascii_case(x))
    });
    config.ignore.len() != before
}

/// Set the command `/name` to stand for `body`, or remove it with `None`.
pub fn set_alias(config: &mut Config, name: &str, body: Option<&str>) -> Result<(), String> {
    let name = name.trim();
    // Commands are looked up in lowercase.
    let name = name.strip_prefix('/').unwrap_or(name).to_lowercase();
    let Some(body) = body.map(str::trim) else {
        config.aliases.retain(|k, _| k.to_lowercase() != name);
        return Ok(());
    };
    if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c == '/') {
        return Err("An alias needs a name of one word".into());
    }
    if body.is_empty() {
        return Err(format!("Enter what /{name} is to do"));
    }
    if body.contains(['\r', '\n']) {
        return Err("An alias must be a single line".into());
    }
    config.aliases.retain(|k, _| k.to_lowercase() != name);
    config.aliases.insert(name, body.to_string());
    Ok(())
}
