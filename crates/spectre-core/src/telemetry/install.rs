//! The install id: a random UUID made once, which names this install to the
//! telemetry sinks.
//!
//! It is random on purpose. Nothing about the computer goes into it, so it
//! cannot be worked back to a machine or recreated after it is deleted.

use std::path::Path;

use anyhow::{Context, Result};
use uuid::Uuid;

use crate::paths;

/// The id in `path`, if the file holds one.
pub fn read(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    Uuid::parse_str(text.trim()).ok().map(|id| id.to_string())
}

/// The id in `path`, creating it when the file is missing or does not hold
/// a UUID.
pub fn read_or_create(path: &Path) -> Result<String> {
    if let Some(id) = read(path) {
        return Ok(id);
    }
    let id = Uuid::new_v4().to_string();
    std::fs::write(path, &id).with_context(|| format!("writing {}", path.display()))?;
    Ok(id)
}

/// This install's id, created on first use.
pub fn install_id() -> Result<String> {
    read_or_create(&paths::install_id_file()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("spectre-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn the_id_is_made_once_and_then_kept() {
        let path = scratch_file("install-id");
        assert_eq!(read(&path), None);
        let first = read_or_create(&path).unwrap();
        assert_eq!(Uuid::parse_str(&first).unwrap().get_version_num(), 4);
        assert_eq!(read_or_create(&path).unwrap(), first);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_file_that_holds_no_id_is_replaced() {
        let path = scratch_file("install-id");
        std::fs::write(&path, "not an id").unwrap();
        let id = read_or_create(&path).unwrap();
        assert!(Uuid::parse_str(&id).is_ok());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
