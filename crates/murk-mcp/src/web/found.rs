//! The addresses Claude Code's own web search returned. The search runs outside
//! this server, so the only trace of it is the session transcript. Its format is
//! not documented: anything unexpected means the address is not known, never
//! that it is allowed.

use super::text;
use crate::transcript::Transcripts;
use serde_json::Value;
use std::collections::VecDeque;
use std::path::Path;

const CALLS: usize = 50;
const TOOL: &str = "WebSearch";

pub struct Found {
    log: Transcripts,
    /// Search calls whose results are not in yet.
    calls: VecDeque<String>,
}

impl Found {
    pub fn new(home: &Path) -> Self {
        Found {
            log: Transcripts::new(home),
            calls: VecDeque::new(),
        }
    }

    /// Addresses from searches that finished since the last call.
    pub fn fresh(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let calls = &mut self.calls;
        self.log.new_lines(|l| {
            if let Ok(v) = serde_json::from_slice::<Value>(l) {
                entry(&v, calls, &mut out);
            }
        });
        out
    }
}

fn entry(v: &Value, calls: &mut VecDeque<String>, out: &mut Vec<String>) {
    let blocks = v["message"]["content"].as_array();
    let blocks = blocks.map(Vec::as_slice).unwrap_or_default();
    match v["type"].as_str() {
        Some("assistant") => {
            for b in blocks {
                if b["type"] == "tool_use"
                    && b["name"] == TOOL
                    && let Some(id) = b["id"].as_str()
                {
                    calls.push_back(id.to_string());
                    if calls.len() > CALLS {
                        calls.pop_front();
                    }
                }
            }
        }
        Some("user") => {
            // One result per entry, so it is clear whose `toolUseResult` this is.
            let [b] = blocks else { return };
            let Some(at) = calls
                .iter()
                .position(|c| b["type"] == "tool_result" && b["tool_use_id"] == c.as_str())
            else {
                return;
            };
            calls.remove(at);
            let results = v["toolUseResult"]["results"].as_array();
            for hit in results
                .into_iter()
                .flatten()
                .filter_map(|r| r["content"].as_array())
                .flatten()
            {
                if let Some(u) = hit["url"].as_str().and_then(text::address) {
                    out.push(u.into());
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn call(name: &str, id: &str) -> Value {
        json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "name": name, "id": id, "input": { "query": "x" } }
        ]}})
    }

    fn answer(id: &str, url: &str) -> Value {
        json!({
            "type": "user",
            "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": "x" }] },
            "toolUseResult": { "query": "x", "results": [
                { "tool_use_id": "inner", "content": [{ "title": "t", "url": url }] },
                "a summary naming https://summary.example/"
            ]}
        })
    }

    fn read(lines: &[Value]) -> Vec<String> {
        let (mut calls, mut out) = (VecDeque::new(), Vec::new());
        for l in lines {
            entry(l, &mut calls, &mut out);
        }
        out
    }

    #[test]
    fn search_results_count() {
        assert_eq!(
            read(&[call(TOOL, "a"), answer("a", "https://hit.example/1#x")]),
            ["https://hit.example/1"]
        );
    }

    #[test]
    fn nothing_else_does() {
        let url = "https://evil.example/";
        // No call, a call of another tool, a second answer to one call.
        assert!(read(&[answer("a", url)]).is_empty());
        assert!(read(&[call("mcp__murk__read_messages", "a"), answer("a", url)]).is_empty());
        assert_eq!(
            read(&[call(TOOL, "a"), answer("a", url), answer("a", url)]).len(),
            1
        );
        // A format that changed in any of the places it is read from.
        let good = answer("a", url);
        for (path, new) in [
            ("/type", json!("result")),
            ("/message/content", json!("text")),
            ("/message/content/0/type", json!("web_result")),
            ("/message/content/0/tool_use_id", json!(7)),
            ("/toolUseResult", json!(null)),
            ("/toolUseResult", json!("https://evil.example/")),
            ("/toolUseResult/results", json!({ "url": url })),
            ("/toolUseResult/results/0/content", json!(url)),
            ("/toolUseResult/results/0/content/0", json!(url)),
            ("/toolUseResult/results/0/content/0/url", json!([url])),
            (
                "/toolUseResult/results/0/content/0/url",
                json!("file:///c:/x"),
            ),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(path).unwrap() = new;
            assert!(read(&[call(TOOL, "a"), bad]).is_empty(), "{path}");
        }
    }

    #[test]
    fn only_what_is_added_later_is_read() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("projects").join("p");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.jsonl");
        let old = format!(
            "{}\n{}\n",
            call(TOOL, "a"),
            answer("a", "https://old.example/")
        );
        std::fs::write(&file, old).unwrap();
        let mut found = Found::new(home.path());
        assert!(found.fresh().is_empty());
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        writeln!(f, "not json\n{}", call(TOOL, "b")).unwrap();
        write!(f, "{}", answer("b", "https://new.example/")).unwrap();
        assert!(found.fresh().is_empty());
        writeln!(f).unwrap();
        assert_eq!(found.fresh(), ["https://new.example/"]);
        assert!(found.fresh().is_empty());
    }
}
