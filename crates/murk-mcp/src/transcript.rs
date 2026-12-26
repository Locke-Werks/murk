//! The session transcripts Claude Code writes, read from where they ended when
//! this was created.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub struct Transcripts {
    root: PathBuf,
    seen: HashMap<PathBuf, u64>,
}

impl Transcripts {
    pub fn new(home: &Path) -> Self {
        let mut t = Transcripts {
            root: home.join("projects"),
            seen: HashMap::new(),
        };
        for f in t.files() {
            let len = std::fs::metadata(&f).map_or(0, |m| m.len());
            t.seen.insert(f, len);
        }
        t
    }

    fn files(&self) -> Vec<PathBuf> {
        let list = |d: &Path| {
            std::fs::read_dir(d)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .collect::<Vec<_>>()
        };
        list(&self.root)
            .iter()
            .flat_map(|d| list(d))
            .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
            .collect()
    }

    /// Every complete line added since the last call.
    pub fn new_lines(&mut self, mut each: impl FnMut(&[u8])) {
        for f in self.files() {
            let at = self.seen.entry(f.clone()).or_default();
            let Ok(mut file) = std::fs::File::open(&f) else {
                continue;
            };
            let mut new = Vec::new();
            if file.seek(SeekFrom::Start(*at)).is_err() || file.read_to_end(&mut new).is_err() {
                continue;
            }
            // Leave a half-written last line for the next look.
            let Some(end) = new.iter().rposition(|b| *b == b'\n') else {
                continue;
            };
            *at += end as u64 + 1;
            new[..end].split(|b| *b == b'\n').for_each(&mut each);
        }
    }
}
