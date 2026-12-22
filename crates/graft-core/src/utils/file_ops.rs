use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use crate::utils::hash::CHUNK_SIZE;

/// Copy `file`, a path relative to `target_dir`, to the same relative path
/// in a backup directory, so that files with the same name in different
/// subdirectories get backups of their own.
pub fn backup_file(target_dir: &Path, file: &str, backup_dir: &Path) -> io::Result<()> {
    backup_file_with_progress(target_dir, file, backup_dir, &mut |_| {})
}

/// Like [`backup_file`], reporting the share copied so far to `on_fraction`.
pub fn backup_file_with_progress(
    target_dir: &Path,
    file: &str,
    backup_dir: &Path,
    on_fraction: &mut dyn FnMut(f32),
) -> io::Result<()> {
    copy_with_progress(&target_dir.join(file), &backup_dir.join(file), on_fraction)
}

/// Restore `file`, a path relative to `target_dir`, from its backup,
/// overwriting the file in the target directory.
pub fn restore_file(target_dir: &Path, file: &str, backup_dir: &Path) -> io::Result<()> {
    restore_file_with_progress(target_dir, file, backup_dir, &mut |_| {})
}

/// Like [`restore_file`], reporting the share copied so far to `on_fraction`.
pub fn restore_file_with_progress(
    target_dir: &Path,
    file: &str,
    backup_dir: &Path,
    on_fraction: &mut dyn FnMut(f32),
) -> io::Result<()> {
    copy_with_progress(&backup_dir.join(file), &target_dir.join(file), on_fraction)
}

/// Copy a file, creating the directories the destination needs.
pub fn copy_creating_parents(from: &Path, to: &Path) -> io::Result<()> {
    copy_with_progress(from, to, &mut |_| {})
}

/// Copy a file in chunks, creating the directories the destination needs.
/// `on_fraction` receives the share of the file copied so far after each chunk.
pub fn copy_with_progress(from: &Path, to: &Path, on_fraction: &mut dyn FnMut(f32)) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut source = File::open(from)?;
    let metadata = source.metadata()?;
    let mut destination = File::create(to)?;
    let mut buffer = vec![0; CHUNK_SIZE.min(metadata.len() as usize).max(1)];
    let mut done = 0u64;
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        destination.write_all(&buffer[..read])?;
        done += read as u64;
        on_fraction(done as f32 / metadata.len().max(1) as f32);
    }
    // Keep the permissions, as fs::copy does
    fs::set_permissions(to, metadata.permissions())
}

/// Read a whole file in chunks. `on_fraction` receives the share read so far after each chunk.
pub fn read_with_progress(path: &Path, on_fraction: &mut dyn FnMut(f32)) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut data = Vec::with_capacity(length as usize);
    while (&mut file).take(CHUNK_SIZE as u64).read_to_end(&mut data)? > 0 {
        on_fraction(data.len() as f32 / length.max(1) as f32);
    }
    Ok(data)
}

/// Write a whole file in chunks. `on_fraction` receives the share written so far after each chunk.
pub fn write_with_progress(path: &Path, data: &[u8], on_fraction: &mut dyn FnMut(f32)) -> io::Result<()> {
    let mut file = File::create(path)?;
    let mut done = 0;
    for chunk in data.chunks(CHUNK_SIZE) {
        file.write_all(chunk)?;
        done += chunk.len();
        on_fraction(done as f32 / data.len() as f32);
    }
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
