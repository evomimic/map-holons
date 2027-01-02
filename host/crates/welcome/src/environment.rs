//! Current environment selection and explicitly requested reset through system Trash.
use std::path::{Path, PathBuf};
use std::sync::RwLock;

const ORIGINAL_ENVIRONMENT: &str = "local-constitution";
const SELECTION_FILE: &str = "active-local-environment";

#[derive(Debug, Default)]
pub struct EnvironmentMismatch(pub RwLock<Option<String>>);

/// Resolve the selected environment. Absence preserves the original installation's path.
pub fn selected_root(base: &Path) -> anyhow::Result<PathBuf> {
    match std::fs::read_to_string(base.join(SELECTION_FILE)) {
        Ok(name) => environment_path(base, &name),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(base.join(ORIGINAL_ENVIRONMENT))
        }
        Err(error) => Err(error.into()),
    }
}

/// Resolve only a native-selected direct directory.
fn environment_path(base: &Path, id: &str) -> anyhow::Result<PathBuf> {
    let root = if id == ORIGINAL_ENVIRONMENT {
        base.join(id)
    } else {
        anyhow::ensure!(valid_name(id), "Invalid saved environment");
        let parent = base.join("environments");
        let metadata = std::fs::symlink_metadata(&parent)?;
        anyhow::ensure!(
            metadata.is_dir() && !metadata.file_type().is_symlink(),
            "Invalid environment directory"
        );
        parent.join(id)
    };
    let metadata = std::fs::symlink_metadata(&root)?;
    anyhow::ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "Saved environment is missing or is not a directory"
    );
    Ok(root)
}

fn write_selection(base: &Path, root: &Path, id: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let pending = root.join(format!("selection-{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&pending)?;
    let result = (|| {
        file.write_all(id.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&pending, base.join(SELECTION_FILE))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&pending);
    }
    Ok(result?)
}

#[cfg(target_os = "macos")]
fn move_to_trash(root: &Path) -> anyhow::Result<()> {
    use objc2_foundation::{NSFileManager, NSURL};
    let url = NSURL::from_file_path(root)
        .ok_or_else(|| anyhow::anyhow!("Invalid environment location"))?;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| anyhow::anyhow!("Could not move environment to Trash: {error}"))
}

#[cfg(not(target_os = "macos"))]
fn move_to_trash(root: &Path) -> anyhow::Result<()> {
    trash::delete(root)?;
    Ok(())
}

fn valid_name(name: &str) -> bool {
    name.starts_with("environment-") && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Reserve a fresh store and atomically select it after the old backend has stopped.
fn create_environment(base: &Path) -> anyhow::Result<PathBuf> {
    let environments = base.join("environments");
    std::fs::create_dir_all(&environments)?;
    let metadata = environments.symlink_metadata()?;
    anyhow::ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "Invalid environment directory"
    );
    let name = format!(
        "environment-{}-{}",
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos(),
        std::process::id()
    );
    let root = environments.join(&name);
    std::fs::create_dir(&root)?;
    write_selection(base, &root, &name)?;
    Ok(root)
}

/// Called only after explicit reset and confirmed shutdown, while the native host
/// holds the previous installation lease through disposal.
pub fn reset_environment(base: &Path) -> anyhow::Result<PathBuf> {
    reset_with(base, move_to_trash)
}

fn reset_with(
    base: &Path,
    dispose: impl FnOnce(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<PathBuf> {
    let previous = selected_root(base)?;
    let previous_exists = match previous.symlink_metadata() {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.is_dir() && !metadata.file_type().is_symlink(),
                "Invalid current environment"
            );
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    let fresh = create_environment(base)?;
    if previous_exists {
        if let Err(error) = dispose(&previous) {
            // Restore selection only when the old directory definitely remains.
            // An uncertain Trash outcome must not select a missing store or start a backend.
            if previous.symlink_metadata().is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
            {
                let id = previous
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| anyhow::anyhow!("Invalid previous environment"))?;
                write_selection(base, &fresh, id)?;
                std::fs::remove_dir(&fresh)?;
            }
            return Err(
                error.context("Reset stopped: previous environment could not be moved to Trash")
            );
        }
    }
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_moves_previous_content_and_selects_an_empty_environment() {
        let temp = tempdir::TempDir::new("map-reset").unwrap();
        let base = temp.path().join("base");
        let previous = selected_root(&base).unwrap();
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::write(previous.join("identity"), b"previous").unwrap();
        let trash = temp.path().join("trash");
        let fresh = reset_with(&base, |path| {
            std::fs::rename(path, &trash)?;
            Ok(())
        })
        .unwrap();
        assert!(!previous.exists());
        assert_eq!(std::fs::read(trash.join("identity")).unwrap(), b"previous");
        assert_eq!(selected_root(&base).unwrap(), fresh);
        assert_eq!(std::fs::read_dir(&fresh).unwrap().count(), 0);
        assert_ne!(fresh, previous);
        let next_trash = temp.path().join("next-trash");
        std::fs::write(fresh.join("identity"), b"current").unwrap();
        let next = reset_with(&base, |path| {
            std::fs::rename(path, &next_trash)?;
            Ok(())
        })
        .unwrap();
        assert!(!fresh.exists());
        assert_eq!(std::fs::read(next_trash.join("identity")).unwrap(), b"current");
        assert_eq!(selected_root(&base).unwrap(), next);
    }

    #[test]
    fn failed_trash_preserves_current_selection_and_content() {
        let temp = tempdir::TempDir::new("map-reset-trash-failure").unwrap();
        let previous = selected_root(temp.path()).unwrap();
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::write(previous.join("identity"), b"keep").unwrap();
        assert!(reset_with(temp.path(), |_| anyhow::bail!("Trash unavailable")).is_err());
        assert_eq!(selected_root(temp.path()).unwrap(), previous);
        assert_eq!(std::fs::read(previous.join("identity")).unwrap(), b"keep");
        assert_eq!(std::fs::read_dir(temp.path().join("environments")).unwrap().count(), 0);
    }

    #[test]
    fn uncertain_trash_result_never_reselects_a_missing_environment() {
        let temp = tempdir::TempDir::new("map-reset-trash-uncertain").unwrap();
        let previous = selected_root(temp.path()).unwrap();
        std::fs::create_dir(&previous).unwrap();
        let moved = temp.path().join("moved");
        assert!(reset_with(temp.path(), |path| {
            std::fs::rename(path, &moved)?;
            anyhow::bail!("Trash outcome unavailable")
        })
        .is_err());
        assert!(!previous.exists());
        let selected = selected_root(temp.path()).unwrap();
        assert_ne!(selected, previous);
        assert!(selected.is_dir());
    }

    #[test]
    fn first_reset_can_create_an_environment_without_an_old_store() {
        let temp = tempdir::TempDir::new("map-reset-absent").unwrap();
        let fresh = reset_with(temp.path(), |_| panic!("no old store to dispose")).unwrap();
        assert_eq!(selected_root(temp.path()).unwrap(), fresh);
    }

    #[test]
    fn malformed_or_missing_selection_does_not_fall_back_to_another_store() {
        let temp = tempdir::TempDir::new("map-invalid-environment").unwrap();
        for name in ["../elsewhere", "environment-missing", "", "/absolute"] {
            std::fs::write(temp.path().join(SELECTION_FILE), name).unwrap();
            assert!(selected_root(temp.path()).is_err());
            assert!(reset_with(temp.path(), |_| panic!("invalid selection")).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn reset_never_follows_environment_symlinks() {
        let temp = tempdir::TempDir::new("map-reset-links").unwrap();
        let outside = tempdir::TempDir::new("map-reset-outside").unwrap();
        std::os::unix::fs::symlink(outside.path(), temp.path().join(ORIGINAL_ENVIRONMENT)).unwrap();
        assert!(reset_with(temp.path(), |_| panic!("must not dispose external data")).is_err());
        assert!(outside.path().exists());
    }
}
