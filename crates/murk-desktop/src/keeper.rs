//! Which of the programs that have the log open looks after the messages waiting in it.
//! The window and the terminal client may run at the same time, also twice, and none of
//! these messages may go out from both.

use murk_client::App;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};

/// Our part in that. Keep it for as long as the program runs.
pub struct Keeper {
    path: PathBuf,
    lock: Lock,
}

enum Lock {
    /// The system gives it up when the program ends, however it ends.
    Ours(#[allow(dead_code)] File),
    Theirs,
    /// Not to be had in this folder, not by any program.
    None,
}

impl Keeper {
    /// Call this before the first network connects. `dir` is the folder of the log.
    pub fn new(dir: &Path, app: &mut App) -> Keeper {
        let path = dir.join("logs.lock");
        let lock = take(&path);
        // Without locks nobody can tell whether others are there: messages are then
        // kept only when the program is closed.
        app.options.keep_unsent = !matches!(lock, Lock::None);
        app.options.log_shared = matches!(lock, Lock::Theirs);
        Keeper { path, lock }
    }

    /// Call this every second or so. Takes over when the other program has ended.
    pub fn tick(&mut self, app: &mut App) {
        if matches!(self.lock, Lock::Theirs)
            && !app.quit
            && let lock @ Lock::Ours(_) = take(&self.path)
        {
            self.lock = lock;
            app.take_over_unsent();
        }
    }
}

fn take(path: &Path) -> Lock {
    // The file stays when the program ends. Only the lock on it means something.
    let open = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path);
    match open.map(|f| (f.try_lock(), f)) {
        Ok((Ok(()), f)) => Lock::Ours(f),
        Ok((Err(TryLockError::WouldBlock), _)) => Lock::Theirs,
        Ok((Err(TryLockError::Error(_)), _)) => Lock::None,
        // Somebody else could make it, and may have the lock.
        Err(_) if path.exists() => Lock::Theirs,
        Err(_) => Lock::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use murk_config::Config;
    use murk_core::Engine;

    fn app() -> App {
        App::bare(Engine::new(), None, Config::empty())
    }

    #[tokio::test]
    async fn the_first_has_the_lock_and_the_next_gets_it_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let options = |a: &App| (a.options.keep_unsent, a.options.log_shared);
        let (mut one, mut two) = (app(), app());
        let first = Keeper::new(dir.path(), &mut one);
        let mut second = Keeper::new(dir.path(), &mut two);
        assert_eq!(options(&one), (true, false));
        assert_eq!(options(&two), (true, true));
        second.tick(&mut two);
        assert_eq!(options(&two), (true, true));
        drop(first);
        second.tick(&mut two);
        assert_eq!(options(&two), (true, false));
        let mut three = app();
        Keeper::new(dir.path(), &mut three);
        assert_eq!(options(&three), (true, true));
    }

    #[tokio::test]
    async fn a_file_left_behind_is_no_lock_and_no_folder_means_no_lock() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("logs.lock"), "").unwrap();
        let mut a = app();
        let _k = Keeper::new(dir.path(), &mut a);
        assert!(a.options.keep_unsent && !a.options.log_shared);
        let mut b = app();
        let _k = Keeper::new(&dir.path().join("missing"), &mut b);
        assert!(!b.options.keep_unsent && !b.options.log_shared);
    }
}
