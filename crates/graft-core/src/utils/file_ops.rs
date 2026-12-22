use std::fs;
use std::io;
use std::path::Path;

/// Copy `file`, a path relative to `target_dir`, to the same relative path
/// in a backup directory, so that files with the same name in different
/// subdirectories get backups of their own.
pub fn backup_file(target_dir: &Path, file: &str, backup_dir: &Path) -> io::Result<()> {
    copy_creating_parents(&target_dir.join(file), &backup_dir.join(file))
}

/// Restore `file`, a path relative to `target_dir`, from its backup,
/// overwriting the file in the target directory.
pub fn restore_file(target_dir: &Path, file: &str, backup_dir: &Path) -> io::Result<()> {
    copy_creating_parents(&backup_dir.join(file), &target_dir.join(file))
}

/// Copy a file, creating the directories the destination needs.
pub fn copy_creating_parents(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(from, to)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn backup_copies_file() {
        let source_dir = tempdir().unwrap();
        let backup_dir = tempdir().unwrap();

        fs::write(source_dir.path().join("test.bin"), b"original content").unwrap();

        backup_file(source_dir.path(), "test.bin", backup_dir.path()).unwrap();

        let backup_path = backup_dir.path().join("test.bin");
        assert!(backup_path.exists());
        assert_eq!(fs::read(&backup_path).unwrap(), b"original content");
    }

    #[test]
    fn backup_creates_directory() {
        let source_dir = tempdir().unwrap();
        let parent_dir = tempdir().unwrap();
        let backup_dir = parent_dir.path().join("nested").join("backup");

        fs::write(source_dir.path().join("test.bin"), b"content").unwrap();

        assert!(!backup_dir.exists());
        backup_file(source_dir.path(), "test.bin", &backup_dir).unwrap();
        assert!(backup_dir.exists());
        assert!(backup_dir.join("test.bin").exists());
    }

    #[test]
    fn backup_keeps_files_with_the_same_name_in_different_subdirectories_apart() {
        let source_dir = tempdir().unwrap();
        let backup_dir = tempdir().unwrap();

        fs::create_dir_all(source_dir.path().join("one")).unwrap();
        fs::create_dir_all(source_dir.path().join("two").join("deeper")).unwrap();
        fs::write(source_dir.path().join("one").join("icon.png"), b"first").unwrap();
        fs::write(source_dir.path().join("two").join("deeper").join("icon.png"), b"second").unwrap();

        backup_file(source_dir.path(), "one/icon.png", backup_dir.path()).unwrap();
        backup_file(source_dir.path(), "two/deeper/icon.png", backup_dir.path()).unwrap();

        assert_eq!(fs::read(backup_dir.path().join("one").join("icon.png")).unwrap(), b"first");
        assert_eq!(fs::read(backup_dir.path().join("two").join("deeper").join("icon.png")).unwrap(), b"second");
    }

    #[test]
    fn backup_missing_file_errors() {
        let source_dir = tempdir().unwrap();
        let backup_dir = tempdir().unwrap();

        let result = backup_file(source_dir.path(), "file.bin", backup_dir.path());

        assert!(result.is_err());
    }

    #[test]
    fn restore_replaces_file() {
        let target_dir = tempdir().unwrap();
        let backup_dir = tempdir().unwrap();

        let file_path = target_dir.path().join("test.bin");
        fs::write(&file_path, b"modified content").unwrap();
        fs::write(backup_dir.path().join("test.bin"), b"original content").unwrap();

        restore_file(target_dir.path(), "test.bin", backup_dir.path()).unwrap();

        assert_eq!(fs::read(&file_path).unwrap(), b"original content");
    }

    #[test]
    fn restore_creates_file_if_missing() {
        let target_dir = tempdir().unwrap();
        let backup_dir = tempdir().unwrap();

        let file_path = target_dir.path().join("test.bin");
        fs::write(backup_dir.path().join("test.bin"), b"backup content").unwrap();

        assert!(!file_path.exists());
        restore_file(target_dir.path(), "test.bin", backup_dir.path()).unwrap();
        assert!(file_path.exists());
        assert_eq!(fs::read(&file_path).unwrap(), b"backup content");
    }

    #[test]
    fn restore_recreates_missing_subdirectories() {
        let target_dir = tempdir().unwrap();
        let backup_dir = tempdir().unwrap();

        fs::create_dir_all(backup_dir.path().join("sub")).unwrap();
        fs::write(backup_dir.path().join("sub").join("test.bin"), b"backup content").unwrap();

        restore_file(target_dir.path(), "sub/test.bin", backup_dir.path()).unwrap();

        assert_eq!(fs::read(target_dir.path().join("sub").join("test.bin")).unwrap(), b"backup content");
    }

    #[test]
    fn restore_missing_backup_errors() {
        let target_dir = tempdir().unwrap();
        let backup_dir = tempdir().unwrap();

        let result = restore_file(target_dir.path(), "test.bin", backup_dir.path());

        assert!(result.is_err());
    }
}
