//! Keeping the image cache to a size. Nothing here runs by itself: a front end that
//! wants a limit calls `trim_cache` when it suits it.

use crate::Previewer;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A partial file this old was left by a crash; no download takes as long.
const ABANDONED: Duration = Duration::from_secs(3600);

struct Cached {
    path: PathBuf,
    size: u64,
    used: SystemTime,
    partial: bool,
}

/// Mark a cached file as just used.
pub(crate) fn touch(path: &Path) {
    // Failing only makes the file look older than it is.
    let _ = std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|f| f.set_modified(SystemTime::now()));
}

/// The files the cache made. Others in the same folder are not ours to count or delete.
fn files(dir: &Path) -> io::Result<Vec<Cached>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    let mut out = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let ours = path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()));
        let partial = match path.extension().and_then(|e| e.to_str()) {
            Some("img") => false,
            Some("part") => true,
            _ => continue,
        };
        // It can be gone already: a finished download renames its partial file.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if ours && meta.is_file() {
            out.push(Cached {
                path,
                size: meta.len(),
                used: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                partial,
            });
        }
    }
    Ok(out)
}

impl Previewer {
    /// How many bytes the cached images take. Reads the folder, so not for every frame.
    pub fn cache_size(&self) -> u64 {
        files(&self.cache_dir)
            .unwrap_or_default()
            .iter()
            .map(|f| f.size)
            .sum()
    }

    /// Delete the images that were not used for longest until the cache takes
    /// `max_bytes` or less, and return how many bytes that freed. Downloads under way
    /// are left alone. A file that cannot be deleted is passed over, and is an error
    /// only when the cache stays too large for it.
    pub fn trim_cache(&self, max_bytes: u64) -> io::Result<u64> {
        // Held throughout, so that no preview is remembered with an image that goes.
        let mut memo = self.memo.lock().unwrap();
        let (freed, gone, result) = self.delete(Some(max_bytes));
        memo.retain(|_, p| {
            let image = p.as_ref().and_then(|p| p.image.as_ref());
            image.is_none_or(|i| !gone.contains(i))
        });
        result.map(|()| freed)
    }

    /// Delete every cached image and forget every preview, so that all are fetched
    /// again when asked for. Returns how many bytes that freed.
    pub fn clear_cache(&self) -> io::Result<u64> {
        let mut memo = self.memo.lock().unwrap();
        memo.clear();
        let (freed, _, result) = self.delete(None);
        result.map(|()| freed)
    }

    /// Without a limit everything goes, empty files too.
    fn delete(&self, max: Option<u64>) -> (u64, HashSet<PathBuf>, io::Result<()>) {
        let mut gone = HashSet::new();
        let mut found = match files(&self.cache_dir) {
            Ok(f) => f,
            Err(e) => return (0, gone, Err(e)),
        };
        let mut total: u64 = found.iter().map(|f| f.size).sum();
        let now = SystemTime::now();
        found.retain(|f| !f.partial || now.duration_since(f.used).is_ok_and(|age| age > ABANDONED));
        found.sort_by(|a, b| (a.used, &a.path).cmp(&(b.used, &b.path)));
        let (mut freed, mut failed) = (0, None);
        for f in found {
            if max.is_some_and(|max| total <= max) {
                return (freed, gone, Ok(()));
            }
            match std::fs::remove_file(&f.path) {
                Ok(()) => freed += f.size,
                // Another Murk with the same cache was faster.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    failed.get_or_insert(e);
                    continue;
                }
            }
            total -= f.size;
            gone.insert(f.path);
        }
        let done = max.is_some_and(|max| total <= max);
        let result = failed.filter(|_| !done).map_or(Ok(()), Err);
        (freed, gone, result)
    }
}
