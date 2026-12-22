pub mod apply;
pub mod backup;
mod constants;
mod error;
pub mod validate;
pub mod verify;

/// Action being performed on a file during progress.
///
/// Consumers can format this enum however they want for display or localization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressAction {
    // Validation phase
    Validating,
    CheckingNotExists,

    // Backup phase
    BackingUp,
    Skipping,

    // Apply phase
    Patching,
    Adding,
    Deleting,

    // Rollback phase
    Restoring,
    Removing,
}

/// Progress information passed to callbacks during batch operations.
#[derive(Debug, Clone)]
pub struct Progress<'a> {
    /// File being processed
    pub file: &'a str,
    /// Current index (0-based)
    pub index: usize,
    /// Total number of entries
    pub total: usize,
    /// Action being performed
    pub action: ProgressAction,
    /// Share of this file's work that is done: 0.0 in the first report for a file,
    /// which announces it, then rising while a large file is processed.
    pub fraction: f32,
}

// Re-export public items
pub use apply::{apply_entries, apply_entry, apply_entry_with_progress};
pub use backup::{backup_entries, rollback};
pub use constants::{ASSETS_DIR, BACKUP_DIR, DIFFS_DIR, DIFF_EXTENSION, FILES_DIR, ICON_FILENAME, MANIFEST_FILENAME};
pub use error::PatchError;
pub use validate::{validate_backup, validate_entries, validate_patch_dir, validate_patched_entries, validate_path_restrictions};
pub use verify::{verify_entry, verify_entry_with_progress};

/// Map a fraction of one step onto the part of a file's work from `start` to `end`,
/// so that several steps on the same file report one rising fraction.
pub(crate) fn progress_range(
    on_fraction: &mut dyn FnMut(f32),
    start: f32,
    end: f32,
) -> impl FnMut(f32) + '_ {
    move |fraction| on_fraction(start + fraction * (end - start))
}
