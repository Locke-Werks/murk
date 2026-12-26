//! GitHub links through its public API, without any sign-in. GitHub answers the
//! same for a private repository and a missing one, and so does this.

use super::fetch::{self, Reader};
use super::text;
use reqwest::header::{ACCEPT, HeaderName};
use reqwest::{Response, StatusCode, Url};
use serde_json::Value;
use std::fmt::Write;

const MAX_JSON: usize = 4 * 1024 * 1024;
const MAX_README: usize = 512 * 1024;
const COMMENTS: usize = 20;
const LISTED: usize = 100;
const PATCH: usize = 1500;
const GIST_FILE: usize = 20_000;

pub(super) const MISSING: &str = "GitHub has nothing public there: it does not exist, or it is private. There is no way to tell which.";
const LIMITED: &str = "GitHub allows only a limited number of lookups per hour without an account, \
and they are used up. Try again later.";

pub(super) struct Bases {
    pub api: String,
    pub raw: String,
}

impl Default for Bases {
    fn default() -> Self {
        Bases {
            api: "https://api.github.com".into(),
            raw: "https://raw.githubusercontent.com".into(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Link {
    /// The file itself, to be read like any other address.
    File(String),
    Api(Thing),
}

#[derive(Debug, PartialEq)]
pub(super) enum Thing {
    Repo(String),
    Folder {
        repo: String,
        rev: String,
        path: String,
    },
    Issue(String, String),
    Pull(String, String),
    Commit(String, String),
    Releases(String),
    /// `latest` or `tags/<tag>`.
    Release(String, String),
    Gist(String),
}

/// What a link shows, or `None` when it is an ordinary page.
pub(super) fn parse(url: &Url) -> Option<Link> {
    let word = |s: &str| {
        !s.is_empty()
            && !matches!(s, "." | "..")
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    let number = |s: &str| !s.is_empty() && s.len() < 12 && s.bytes().all(|b| b.is_ascii_digit());
    let hash = |s: &str| s.len() >= 7 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let mut parts: Vec<&str> = url.path_segments()?.collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    match url.host_str()? {
        "gist.github.com" => match parts[..] {
            [_, id] | [id] if hash(id) => Some(Link::Api(Thing::Gist(id.into()))),
            _ => None,
        },
        "github.com" | "www.github.com" => {
            let (&owner, rest) = parts.split_first()?;
            let (&name, rest) = rest.split_first()?;
            // Pages of GitHub itself, not of an account.
            if !word(owner) || !word(name) || RESERVED.contains(&owner) {
                return None;
            }
            let repo = format!("{owner}/{}", name.strip_suffix(".git").unwrap_or(name));
            let thing = match *rest {
                [] => Thing::Repo(repo),
                ["blob" | "raw", rev, ref path @ ..] if !path.is_empty() => {
                    return Some(Link::File(format!("{repo}/{rev}/{}", path.join("/"))));
                }
                ["tree", rev, ref path @ ..] => Thing::Folder {
                    repo,
                    rev: rev.into(),
                    path: path.join("/"),
                },
                ["issues", n] if number(n) => Thing::Issue(repo, n.into()),
                ["pull", n, ..] if number(n) => Thing::Pull(repo, n.into()),
                ["commit", id] if hash(id) => Thing::Commit(repo, id.into()),
                ["releases"] => Thing::Releases(repo),
                ["releases", "latest"] => Thing::Release(repo, "latest".into()),
                ["releases", "tag", ref tag @ ..] if !tag.is_empty() => {
                    Thing::Release(repo, format!("tags/{}", tag.join("/")))
                }
                _ => return None,
            };
            Some(Link::Api(thing))
        }
        _ => None,
    }
}

const RESERVED: &[&str] = &[
    "about",
    "apps",
    "collections",
    "customer-stories",
    "enterprise",
    "events",
    "explore",
    "features",
    "login",
    "marketplace",
    "orgs",
    "search",
    "security",
    "settings",
    "site",
    "sponsors",
    "stars",
    "topics",
    "trending",
    "users",
];

pub(super) fn is_github(url: &Url) -> bool {
    url.host_str().is_some_and(|h| {
        h == "github.com" || h.ends_with(".github.com") || h == "raw.githubusercontent.com"
    })
}

pub(super) struct Page {
    pub title: String,
    pub text: String,
}

pub(super) struct Api<'a> {
    pub reader: &'a Reader,
    pub bases: &'a Bases,
}

const JSON: (HeaderName, &str) = (ACCEPT, "application/vnd.github+json");
const RAW: (HeaderName, &str) = (ACCEPT, "application/vnd.github.raw+json");

impl Api<'_> {
    async fn request(
        &self,
        path: &str,
        accept: (HeaderName, &'static str),
    ) -> Result<Response, String> {
        let url = Url::parse(&format!("{}{path}", self.bases.api)).map_err(|_| MISSING)?;
        let version = HeaderName::from_static("x-github-api-version");
        let resp = self
            .reader
            .get(&url, &[accept, (version, "2022-11-28")])
            .await?;
        let status = resp.status();
        let empty = resp
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|v| v == "0");
        match status {
            s if s.is_success() => Ok(resp),
            StatusCode::TOO_MANY_REQUESTS => Err(LIMITED.into()),
            StatusCode::FORBIDDEN if empty || resp.headers().contains_key("retry-after") => {
                Err(LIMITED.into())
            }
            StatusCode::NOT_FOUND
            | StatusCode::FORBIDDEN
            | StatusCode::UNAUTHORIZED
            | StatusCode::GONE
            | StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS
            | StatusCode::UNPROCESSABLE_ENTITY => Err(MISSING.into()),
            s => Err(format!("GitHub answered with an error ({})", s.as_u16())),
        }
    }

    async fn json(&self, path: &str) -> Result<Value, String> {
        let body = fetch::read(self.request(path, JSON).await?, MAX_JSON).await?;
        if body.cut {
            return Err("GitHub's answer is too large".into());
        }
        serde_json::from_slice(&body.bytes).map_err(|_| "GitHub's answer cannot be read".into())
    }

    pub async fn show(&self, thing: &Thing) -> Result<Page, String> {
        match thing {
            Thing::Repo(r) => self.repo(r).await,
            Thing::Folder { repo, rev, path } => {
                let v = self
                    .json(&format!("/repos/{repo}/contents/{path}?ref={rev}"))
                    .await?;
                let list = v.as_array().ok_or("that is not a folder")?;
                let mut t = String::new();
                for f in list.iter().take(LISTED) {
                    let slash = if f["type"] == "dir" { "/" } else { "" };
                    let _ = writeln!(t, "- {}{slash}", s(&f["name"]));
                }
                more(&mut t, list.len(), LISTED);
                Ok(Page {
                    title: format!("{repo}: folder /{path} at {rev}"),
                    text: t,
                })
            }
            Thing::Issue(r, n) => {
                let v = self.json(&format!("/repos/{r}/issues/{n}")).await?;
                let mut t = head(&v);
                self.comments(r, n, &v, &mut t).await;
                Ok(Page {
                    title: format!("{r} issue #{n}: {}", s(&v["title"])),
                    text: t,
                })
            }
            Thing::Pull(r, n) => {
                let v = self.json(&format!("/repos/{r}/pulls/{n}")).await?;
                let mut t = head(&v);
                if v["merged"] == true {
                    t.insert_str(0, "Merged. ");
                } else if v["draft"] == true {
                    t.insert_str(0, "Draft. ");
                }
                let _ = writeln!(
                    t,
                    "\nChanges: {} commits, {} files, +{} -{}",
                    v["commits"], v["changed_files"], v["additions"], v["deletions"]
                );
                // Extras: without them the pull request is still worth showing.
                if let Ok(files) = self
                    .json(&format!("/repos/{r}/pulls/{n}/files?per_page=100"))
                    .await
                {
                    changed(&mut t, &files, false);
                }
                self.comments(r, n, &v, &mut t).await;
                Ok(Page {
                    title: format!("{r} pull request #{n}: {}", s(&v["title"])),
                    text: t,
                })
            }
            Thing::Commit(r, id) => {
                let v = self.json(&format!("/repos/{r}/commits/{id}")).await?;
                let c = &v["commit"];
                let mut t = format!(
                    "By {} on {}\n\n{}\n\n+{} -{}\n",
                    s(&c["author"]["name"]),
                    s(&c["author"]["date"]),
                    s(&c["message"]),
                    v["stats"]["additions"],
                    v["stats"]["deletions"]
                );
                changed(&mut t, &v["files"], true);
                let first = s(&c["message"]).lines().next().unwrap_or("");
                Ok(Page {
                    title: format!("{r} commit {}: {first}", &id[..7]),
                    text: t,
                })
            }
            Thing::Releases(r) => {
                let v = self
                    .json(&format!("/repos/{r}/releases?per_page=10"))
                    .await?;
                let list = v.as_array().map(Vec::as_slice).unwrap_or_default();
                let text = list.iter().map(release).collect::<Vec<_>>().join("\n");
                Ok(Page {
                    title: format!("{r}: newest releases"),
                    text: if list.is_empty() {
                        "No releases.".into()
                    } else {
                        text
                    },
                })
            }
            Thing::Release(r, which) => {
                let v = self.json(&format!("/repos/{r}/releases/{which}")).await?;
                Ok(Page {
                    title: format!("{r}: release {}", s(&v["tag_name"])),
                    text: release(&v),
                })
            }
            Thing::Gist(id) => {
                let v = self.json(&format!("/gists/{id}")).await?;
                let mut t = format!("By {}\n", s(&v["owner"]["login"]));
                for f in v["files"].as_object().into_iter().flatten().map(|f| f.1) {
                    let _ = writeln!(
                        t,
                        "\n# {}\n{}",
                        s(&f["filename"]),
                        cut(s(&f["content"]), GIST_FILE)
                    );
                }
                Ok(Page {
                    title: format!("Gist: {}", s(&v["description"])),
                    text: t,
                })
            }
        }
    }

    async fn repo(&self, r: &str) -> Result<Page, String> {
        let v = self.json(&format!("/repos/{r}")).await?;
        let mut t = format!("{}\n\n", s(&v["description"]));
        let _ = writeln!(
            t,
            "Language: {}. Stars: {}. Forks: {}. Open issues and pull requests: {}. License: {}. Default branch: {}. Last push: {}.{}",
            or_none(&v["language"]),
            v["stargazers_count"],
            v["forks_count"],
            v["open_issues_count"],
            or_none(&v["license"]["spdx_id"]),
            s(&v["default_branch"]),
            s(&v["pushed_at"]),
            if v["archived"] == true {
                " Archived."
            } else {
                ""
            }
        );
        if let Some(home) = v["homepage"].as_str().filter(|h| !h.is_empty()) {
            let _ = writeln!(t, "Homepage: {home}");
        }
        // Not every repository has one.
        if let Ok(resp) = self.request(&format!("/repos/{r}/readme"), RAW).await
            && let Ok(body) = fetch::read(resp, MAX_README).await
        {
            let readme = String::from_utf8_lossy(&body.bytes).into_owned();
            let _ = write!(t, "\nReadme:\n{}", text::without_comments(&readme));
        }
        Ok(Page {
            title: format!("{} on GitHub", s(&v["full_name"])),
            text: t,
        })
    }

    async fn comments(&self, r: &str, n: &str, v: &Value, t: &mut String) {
        let total = v["comments"].as_u64().unwrap_or(0);
        if total == 0 {
            return;
        }
        let path = format!("/repos/{r}/issues/{n}/comments?per_page={COMMENTS}");
        let Ok(list) = self.json(&path).await else {
            let _ = writeln!(t, "\n{total} comments, which could not be loaded.");
            return;
        };
        let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
        let _ = writeln!(t, "\nComments, the first {} of {total}:", list.len());
        for c in list {
            let _ = writeln!(
                t,
                "\n{} on {}:\n{}",
                s(&c["user"]["login"]),
                s(&c["created_at"]),
                text::without_comments(s(&c["body"]))
            );
        }
    }
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn or_none(v: &Value) -> &str {
    v.as_str().unwrap_or("none given")
}

fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}\n(cut here)", &s[..i]),
        None => s.to_string(),
    }
}

fn more(t: &mut String, have: usize, shown: usize) {
    if have > shown {
        let _ = writeln!(t, "and {} more", have - shown);
    }
}

/// State, author and text of an issue or pull request.
fn head(v: &Value) -> String {
    let labels: Vec<_> = v["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| s(&l["name"]))
        .collect();
    let labels = if labels.is_empty() {
        String::new()
    } else {
        format!(" Labels: {}.", labels.join(", "))
    };
    format!(
        "State: {}. Opened by {} on {}.{labels}\n\n{}\n",
        s(&v["state"]),
        s(&v["user"]["login"]),
        s(&v["created_at"]),
        text::without_comments(s(&v["body"]))
    )
}

fn changed(t: &mut String, files: &Value, patches: bool) {
    let files = files.as_array().map(Vec::as_slice).unwrap_or_default();
    for f in files.iter().take(LISTED) {
        let _ = writeln!(
            t,
            "- {} (+{} -{})",
            s(&f["filename"]),
            f["additions"],
            f["deletions"]
        );
        if patches && let Some(p) = f["patch"].as_str() {
            let _ = writeln!(t, "{}\n", cut(p, PATCH));
        }
    }
    more(t, files.len(), LISTED);
}

fn release(v: &Value) -> String {
    let mut t = format!(
        "{} ({}), published {}{}\n\n{}\n",
        s(&v["name"]),
        s(&v["tag_name"]),
        s(&v["published_at"]),
        if v["prerelease"] == true {
            ", prerelease"
        } else {
            ""
        },
        text::without_comments(s(&v["body"]))
    );
    for a in v["assets"].as_array().into_iter().flatten().take(LISTED) {
        let _ = writeln!(t, "- file {}, {} bytes", s(&a["name"]), a["size"]);
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_told_apart() {
        let p = |s: &str| parse(&Url::parse(s).unwrap());
        let r = || "o/r".to_string();
        let api = |t| Some(Link::Api(t));
        assert_eq!(p("https://github.com/o/r"), api(Thing::Repo(r())));
        assert_eq!(p("https://github.com/o/r.git/"), api(Thing::Repo(r())));
        assert_eq!(
            p("https://github.com/o/r/blob/main/a/b%20c.rs"),
            Some(Link::File("o/r/main/a/b%20c.rs".into()))
        );
        assert_eq!(
            p("https://github.com/o/r/tree/main/src"),
            api(Thing::Folder {
                repo: r(),
                rev: "main".into(),
                path: "src".into()
            })
        );
        assert_eq!(
            p("https://github.com/o/r/issues/7"),
            api(Thing::Issue(r(), "7".into()))
        );
        assert_eq!(
            p("https://github.com/o/r/pull/7/files"),
            api(Thing::Pull(r(), "7".into()))
        );
        assert_eq!(
            p("https://github.com/o/r/commit/0123abcdef"),
            api(Thing::Commit(r(), "0123abcdef".into()))
        );
        assert_eq!(
            p("https://github.com/o/r/releases/tag/v1"),
            api(Thing::Release(r(), "tags/v1".into()))
        );
        assert_eq!(
            p("https://gist.github.com/o/0123456789abcdef"),
            api(Thing::Gist("0123456789abcdef".into()))
        );
        for other in [
            "https://github.com/",
            "https://github.com/o",
            "https://github.com/settings/tokens",
            "https://github.com/o/r/issues",
            "https://github.com/o/r/issues/7x",
            "https://github.com/o%2f..%2f/r",
            "https://github.com.evil.example/o/r",
            "https://gitlab.com/o/r",
        ] {
            assert_eq!(p(other), None, "{other}");
        }
    }
}
