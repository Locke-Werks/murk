//! The pictures of previews on disk, and keeping them to a size. Nothing here runs by
//! itself: a front end that wants a limit trims when it suits it, or leaves that to
//! `Previewer::with_cache_limit`.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// What the desktop and terminal clients let the pictures take, in bytes.
pub const DESKTOP_LIMIT: u64 = 512 * 1024 * 1024;

/// A partial file this old was left by a crash; no download takes as long.
const ABANDONED: Duration = Duration::from_secs(3600);

/// A folder of pictures, named by the addresses they came from.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

/// What `Cache::trim` and `Cache::clear` did.
#[derive(Debug, Default)]
pub struct Trimmed {
    /// How many bytes that freed.
    pub freed: u64,
    /// The files that are gone. A preview that shows one has to be fetched again.
    pub gone: HashSet<PathBuf>,
    /// Why the cache is still too large.
    pub error: Option<io::Error>,
}

impl Trimmed {
    /// The bytes freed, or the error.
    pub fn result(self) -> io::Result<u64> {
        self.error.map_or(Ok(self.freed), Err)
    }
}

struct Cached {
    path: PathBuf,
    size: u64,
    used: SystemTime,
    partial: bool,
}

/// Mark a cached file as just used.
pub fn touch(path: &Path) {
    // Failing only makes the file look older than it is.
    let _ = std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|f| f.set_modified(SystemTime::now()));
}

impl Cache {
    /// Creates the folder if it can.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let _ = std::fs::create_dir_all(&dir);
        Cache { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the picture at `url` is kept, whether it is there or not.
    pub fn path(&self, url: &str) -> PathBuf {
        // FNV-1a 64 is plenty to name cache files; collisions only cost a wrong thumbnail.
        let h = url.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
        });
        self.dir.join(format!("{h:016x}.img"))
    }

    /// Where to write that picture before renaming the finished file to `path`.
    pub fn partial(&self, url: &str) -> PathBuf {
        self.path(url).with_extension("part")
    }

    /// The picture at `url` if it is in the cache, marked as just used.
    pub fn find(&self, url: &str) -> Option<PathBuf> {
        let path = self.path(url);
        if !path.exists() {
            return None;
        }
        touch(&path);
        Some(path)
    }

    /// How many bytes the pictures take. Reads the folder, so not for every frame.
    pub fn size(&self) -> u64 {
        self.files()
            .unwrap_or_default()
            .iter()
            .map(|f| f.size)
            .sum()
    }

    /// Delete the pictures that were not used for longest until the cache takes
    /// `max_bytes` or less. Downloads under way are left alone. A file that cannot be
    /// deleted is passed over, and is an error only when the cache stays too large for it.
    pub fn trim(&self, max_bytes: u64) -> Trimmed {
        self.delete(Some(max_bytes))
    }

    /// Delete every picture.
    pub fn clear(&self) -> Trimmed {
        self.delete(None)
    }

    /// The files the cache made. Others in the same folder are not ours to count or delete.
    fn files(&self) -> io::Result<Vec<Cached>> {
        let entries = match std::fs::read_dir(&self.dir) {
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

    /// Without a limit everything goes, empty files too.
    fn delete(&self, max: Option<u64>) -> Trimmed {
        let mut out = Trimmed::default();
        let mut found = match self.files() {
            Ok(f) => f,
            Err(e) => {
                out.error = Some(e);
                return out;
            }
        };
        let mut total: u64 = found.iter().map(|f| f.size).sum();
        let now = SystemTime::now();
        found.retain(|f| !f.partial || now.duration_since(f.used).is_ok_and(|age| age > ABANDONED));
        found.sort_by(|a, b| (a.used, &a.path).cmp(&(b.used, &b.path)));
        for f in found {
            if max.is_some_and(|max| total <= max) {
                break;
            }
            match std::fs::remove_file(&f.path) {
                Ok(()) => out.freed += f.size,
                // Another Murk with the same cache was faster.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    out.error.get_or_insert(e);
                    continue;
                }
            }
            total -= f.size;
            out.gone.insert(f.path);
        }
        if max.is_some_and(|max| total <= max) {
            out.error = None;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_found_by_its_address() {
        let dir = std::env::temp_dir().join(format!("murk-media-names-{}", std::process::id()));
        let cache = Cache::new(&dir);
        let url = "https://ex.com/a.png";
        // Caches from before must stay readable, so the name is fixed.
        assert_eq!(cache.path(""), dir.join("cbf29ce484222325.img"));
        assert_eq!(cache.path("a"), dir.join("af63dc4c8601ec8c.img"));
        assert_eq!(cache.find(url), None);

        std::fs::write(cache.partial(url), "12345").unwrap();
        assert_eq!((cache.find(url), cache.size()), (None, 5));
        assert_eq!(cache.clear().result().unwrap(), 0);
        std::fs::rename(cache.partial(url), cache.path(url)).unwrap();
        assert_eq!(cache.find(url), Some(cache.path(url)));

        assert!(cache.trim(5).gone.is_empty());
        let trimmed = cache.trim(4);
        assert_eq!(trimmed.gone, HashSet::from([cache.path(url)]));
        assert_eq!(trimmed.result().unwrap(), 5);
        assert_eq!((cache.find(url), cache.size()), (None, 0));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
