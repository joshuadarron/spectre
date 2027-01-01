//! Writing a file so that it is never seen half-written.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};

/// Replaces `path` with `contents` in one step: the bytes go to a temporary
/// file next to it, are flushed to disk, and the temporary file is then
/// renamed over `path`. A crash or power loss at any point leaves either the
/// old file or the new one, never an empty or partial one.
pub fn write(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    let temp = temp_path(path);
    let written = write_and_rename(&temp, path, contents.as_ref());
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written.with_context(|| format!("writing {}", path.display()))
}

fn write_and_rename(temp: &Path, path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::File::create(temp)?;
    file.write_all(contents)?;
    // Without this the rename can reach the disk before the bytes do.
    file.sync_all()?;
    drop(file);
    rename(temp, path)
}

/// On Windows a virus scanner or another reader can hold the target for a
/// moment, which makes the rename fail with "access denied". That passes, so
/// it is tried a few more times before giving up.
fn rename(temp: &Path, path: &Path) -> std::io::Result<()> {
    const ATTEMPTS: u32 = 5;
    let mut attempt = 1;
    loop {
        match std::fs::rename(temp, path) {
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    && attempt < ATTEMPTS
                    && !path.is_dir() =>
            {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

/// A name in the same folder as `path` (a rename is only atomic within one
/// volume) that no other writer uses: the app, the CLI and several threads
/// may all be saving at once.
fn temp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("spectre-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn replaces_the_file_and_leaves_no_temporary_file() {
        let dir = temp_dir();
        let path = dir.join("file.json");
        write(&path, "first").unwrap();
        write(&path, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("file.json")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_reader_never_sees_a_partial_file_while_it_is_being_saved() {
        let dir = temp_dir();
        let path = dir.join("file.json");
        let long = "x".repeat(64 * 1024);
        write(&path, &long).unwrap();
        let writer = {
            let (path, long) = (path.clone(), long.clone());
            std::thread::spawn(move || {
                for _ in 0..200 {
                    write(&path, &long).unwrap();
                }
            })
        };
        while !writer.is_finished() {
            // A read can fail outright while the file is being swapped on
            // Windows; what must never happen is a short read.
            if let Ok(text) = std::fs::read_to_string(&path) {
                assert_eq!(text.len(), long.len());
            }
        }
        writer.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_write_keeps_the_old_file() {
        let dir = temp_dir();
        // A folder cannot be replaced by a file, so the rename fails.
        let path = dir.join("taken");
        std::fs::create_dir(&path).unwrap();
        assert!(write(&path, "new").is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
