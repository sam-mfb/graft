use std::fs;
use std::path::Path;

use crate::patch::backup::rollback;
use crate::patch::verify::verify_entry_with_progress;
use crate::patch::{progress_range, PatchError, Progress, ProgressAction, DIFFS_DIR, DIFF_EXTENSION, FILES_DIR};
use crate::utils::diff::apply_diff_with_progress;
use crate::utils::file_ops::{copy_with_progress, read_with_progress, write_with_progress};
use crate::utils::manifest::ManifestEntry;

/// Apply a single manifest entry to the target directory.
///
/// - Patch: reads original file, applies diff, writes result
/// - Add: copies file from patch files/ directory
/// - Delete: removes file from target directory
pub fn apply_entry(
    entry: &ManifestEntry,
    target_dir: &Path,
    patch_dir: &Path,
) -> Result<(), PatchError> {
    apply_entry_with_progress(entry, target_dir, patch_dir, &mut |_| {})
}

/// Like [`apply_entry`], reporting the share of the entry's work done so far to `on_fraction`.
pub fn apply_entry_with_progress(
    entry: &ManifestEntry,
    target_dir: &Path,
    patch_dir: &Path,
    on_fraction: &mut dyn FnMut(f32),
) -> Result<(), PatchError> {
    match entry {
        ManifestEntry::Patch { file, .. } => {
            let target_path = target_dir.join(file);
            let diff_path = patch_dir
                .join(DIFFS_DIR)
                .join(format!("{}{}", file, DIFF_EXTENSION));

            // Validate files exist before attempting operations
            if !target_path.exists() {
                return Err(PatchError::ValidationFailed {
                    file: file.clone(),
                    reason: "target file not found".to_string(),
                });
            }
            if !diff_path.exists() {
                return Err(PatchError::ValidationFailed {
                    file: file.clone(),
                    reason: "diff file not found in patch".to_string(),
                });
            }

            let original_data = read_with_progress(&target_path, &mut progress_range(on_fraction, 0.0, 0.25))
                .map_err(|e| PatchError::ApplyFailed {
                    file: file.clone(),
                    reason: format!("failed to read original file: {}", e),
                })?;

            let diff_data = read_with_progress(&diff_path, &mut progress_range(on_fraction, 0.25, 0.4))
                .map_err(|e| PatchError::ApplyFailed {
                    file: file.clone(),
                    reason: format!("failed to read diff file: {}", e),
                })?;

            let patched_data =
                apply_diff_with_progress(&original_data, &diff_data, &mut progress_range(on_fraction, 0.4, 0.75))
                    .map_err(|e| PatchError::ApplyFailed {
                        file: file.clone(),
                        reason: format!("failed to apply diff: {}", e),
                    })?;

            write_with_progress(&target_path, &patched_data, &mut progress_range(on_fraction, 0.75, 1.0))
                .map_err(|e| PatchError::ApplyFailed {
                    file: file.clone(),
                    reason: format!("failed to write patched file: {}", e),
                })?;
        }
        ManifestEntry::Add { file, .. } => {
            let source_path = patch_dir.join(FILES_DIR).join(file);
            let target_path = target_dir.join(file);

            // Validate source file exists
            if !source_path.exists() {
                return Err(PatchError::ValidationFailed {
                    file: file.clone(),
                    reason: "source file not found in patch".to_string(),
                });
            }

            copy_with_progress(&source_path, &target_path, on_fraction).map_err(|e| PatchError::ApplyFailed {
                file: file.clone(),
                reason: format!("failed to copy new file: {}", e),
            })?;
        }
        ManifestEntry::Delete { file, .. } => {
            let target_path = target_dir.join(file);

            // Only delete if file exists (already deleted is not an error)
            if target_path.exists() {
                fs::remove_file(&target_path).map_err(|e| PatchError::ApplyFailed {
                    file: file.clone(),
                    reason: format!("failed to delete file: {}", e),
                })?;
            }
        }
    }

    Ok(())
}

/// Apply all entries with progress callback and automatic rollback on failure.
///
/// This is a batch operation that:
/// 1. Iterates over all entries
/// 2. Calls the progress callback before each entry (if provided)
/// 3. Applies the entry and verifies the result
/// 4. On any failure, rolls back all previously applied entries
///
/// Note: This assumes backup_entries has already been called to create backups.
pub fn apply_entries<F>(
    entries: &[ManifestEntry],
    target_dir: &Path,
    patch_dir: &Path,
    backup_dir: &Path,
    mut on_progress: Option<F>,
) -> Result<(), PatchError>
where
    F: FnMut(Progress),
{
    let total = entries.len();
    let mut applied = Vec::new();

    for (index, entry) in entries.iter().enumerate() {
        let action = match entry {
            ManifestEntry::Patch { .. } => ProgressAction::Patching,
            ManifestEntry::Add { .. } => ProgressAction::Adding,
            ManifestEntry::Delete { .. } => ProgressAction::Deleting,
        };

        let mut report = |fraction| {
            if let Some(callback) = on_progress.as_mut() {
                callback(Progress { file: entry.file(), index, total, action, fraction });
            }
        };
        report(0.0);

        if let Err(e) = apply_entry_with_progress(entry, target_dir, patch_dir, &mut progress_range(&mut report, 0.0, 0.7)) {
            rollback(&applied, target_dir, backup_dir, None::<fn(Progress)>)?;
            return Err(e);
        }

        if let Err(e) = verify_entry_with_progress(entry, target_dir, &mut progress_range(&mut report, 0.7, 1.0)) {
            rollback(&applied, target_dir, backup_dir, None::<fn(Progress)>)?;
            return Err(e);
        }

        applied.push(entry);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::diff::create_diff;
    use crate::utils::hash::hash_bytes;
    use tempfile::tempdir;

    #[test]
    fn apply_patch_entry() {
        let target_dir = tempdir().unwrap();
        let patch_dir = tempdir().unwrap();

        let original_content = b"original content";
        let new_content = b"modified content";

        // Set up target file
        fs::write(target_dir.path().join("file.bin"), original_content).unwrap();

        // Set up diff file
        let diff_data = create_diff(original_content, new_content).unwrap();
        fs::create_dir_all(patch_dir.path().join(DIFFS_DIR)).unwrap();
        fs::write(
            patch_dir
                .path()
                .join(DIFFS_DIR)
                .join(format!("file.bin{}", DIFF_EXTENSION)),
            &diff_data,
        )
        .unwrap();

        let entry = ManifestEntry::Patch {
            file: "file.bin".to_string(),
            original_hash: hash_bytes(original_content),
            diff_hash: hash_bytes(&diff_data),
            final_hash: hash_bytes(new_content),
        };

        apply_entry(&entry, target_dir.path(), patch_dir.path()).unwrap();

        let result = fs::read(target_dir.path().join("file.bin")).unwrap();
        assert_eq!(result, new_content);
    }

    #[test]
    fn apply_entries_reports_rising_progress_while_patching_a_large_file() {
        let target_dir = tempdir().unwrap();
        let patch_dir = tempdir().unwrap();
        let backup_dir = tempdir().unwrap();

        // A file of more than two chunks, and a diff of a single bsdiff block that adds 1 to
        // every byte: the lengths of the mixed and the copied data, the seek offset, the data.
        let length = crate::utils::hash::CHUNK_SIZE * 2 + 1;
        fs::write(target_dir.path().join("big.bin"), vec![0u8; length]).unwrap();
        let mut diff_data = Vec::new();
        diff_data.extend((length as u64).to_le_bytes());
        diff_data.extend(0u64.to_le_bytes());
        diff_data.extend(0u64.to_le_bytes());
        diff_data.extend(std::iter::repeat_n(1u8, length));
        fs::create_dir_all(patch_dir.path().join(DIFFS_DIR)).unwrap();
        fs::write(patch_dir.path().join(DIFFS_DIR).join(format!("big.bin{}", DIFF_EXTENSION)), &diff_data).unwrap();

        let entry = ManifestEntry::Patch {
            file: "big.bin".to_string(),
            original_hash: hash_bytes(&vec![0u8; length]),
            diff_hash: hash_bytes(&diff_data),
            final_hash: hash_bytes(&vec![1u8; length]),
        };

        let mut fractions = Vec::new();
        let on_progress = |progress: Progress| fractions.push(progress.fraction);
        apply_entries(&[entry], target_dir.path(), patch_dir.path(), backup_dir.path(), Some(on_progress)).unwrap();

        assert_eq!(fractions.first(), Some(&0.0));
        assert!(fractions.len() > 10);
        assert!(fractions.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(*fractions.last().unwrap() > 0.99);
    }

    #[test]
    fn apply_add_entry() {
        let target_dir = tempdir().unwrap();
        let patch_dir = tempdir().unwrap();

        let content = b"new file content";

        // Set up source file in patch
        fs::create_dir_all(patch_dir.path().join(FILES_DIR)).unwrap();
        fs::write(patch_dir.path().join(FILES_DIR).join("new.bin"), content).unwrap();

        let entry = ManifestEntry::Add {
            file: "new.bin".to_string(),
            final_hash: hash_bytes(content),
        };

        apply_entry(&entry, target_dir.path(), patch_dir.path()).unwrap();

        let result = fs::read(target_dir.path().join("new.bin")).unwrap();
        assert_eq!(result, content);
    }

    #[test]
    fn apply_delete_entry() {
        let target_dir = tempdir().unwrap();
        let patch_dir = tempdir().unwrap();

        let content = b"to be deleted";

        // Set up file to delete
        fs::write(target_dir.path().join("delete.bin"), content).unwrap();

        let entry = ManifestEntry::Delete {
            file: "delete.bin".to_string(),
            original_hash: hash_bytes(content),
        };

        assert!(target_dir.path().join("delete.bin").exists());
        apply_entry(&entry, target_dir.path(), patch_dir.path()).unwrap();
        assert!(!target_dir.path().join("delete.bin").exists());
    }

    #[test]
    fn apply_delete_already_missing() {
        let target_dir = tempdir().unwrap();
        let patch_dir = tempdir().unwrap();

        let entry = ManifestEntry::Delete {
            file: "already_gone.bin".to_string(),
            original_hash: "somehash".to_string(),
        };

        // Should not error if file doesn't exist
        let result = apply_entry(&entry, target_dir.path(), patch_dir.path());
        assert!(result.is_ok());
    }

    #[test]
    fn apply_patch_missing_target_returns_validation_error() {
        let target_dir = tempdir().unwrap();
        let patch_dir = tempdir().unwrap();

        // Create diff file but not target file
        fs::create_dir_all(patch_dir.path().join(DIFFS_DIR)).unwrap();
        fs::write(
            patch_dir
                .path()
                .join(DIFFS_DIR)
                .join(format!("missing.bin{}", DIFF_EXTENSION)),
            b"diff",
        )
        .unwrap();

        let entry = ManifestEntry::Patch {
            file: "missing.bin".to_string(),
            original_hash: "x".to_string(),
            diff_hash: "y".to_string(),
            final_hash: "z".to_string(),
        };

        let result = apply_entry(&entry, target_dir.path(), patch_dir.path());
        assert!(matches!(result, Err(PatchError::ValidationFailed { .. })));
    }

    #[test]
    fn apply_patch_missing_diff_returns_validation_error() {
        let target_dir = tempdir().unwrap();
        let patch_dir = tempdir().unwrap();

        // Create target file but not diff file
        fs::write(target_dir.path().join("file.bin"), b"content").unwrap();

        let entry = ManifestEntry::Patch {
            file: "file.bin".to_string(),
            original_hash: "x".to_string(),
            diff_hash: "y".to_string(),
            final_hash: "z".to_string(),
        };

        let result = apply_entry(&entry, target_dir.path(), patch_dir.path());
        assert!(matches!(result, Err(PatchError::ValidationFailed { .. })));
    }

    #[test]
    fn apply_add_missing_source_returns_validation_error() {
        let target_dir = tempdir().unwrap();
        let patch_dir = tempdir().unwrap();

        let entry = ManifestEntry::Add {
            file: "missing.bin".to_string(),
            final_hash: "x".to_string(),
        };

        let result = apply_entry(&entry, target_dir.path(), patch_dir.path());
        assert!(matches!(result, Err(PatchError::ValidationFailed { .. })));
    }
}
