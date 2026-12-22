use flate2::read::GzDecoder;
use graft_core::patch;
use graft_core::utils::manifest::Manifest;
use std::io::Read;
use tar::Archive;

// Re-export PatchInfo for use by other modules in this crate
pub use graft_core::utils::manifest::PatchInfo;

/// Validates patch data and extracts metadata without full extraction
pub struct PatchValidator;

impl PatchValidator {
    /// Validate patch data and extract info by reading only the manifest.
    /// Does NOT extract files to disk - just reads manifest from archive.
    pub fn validate(data: &[u8]) -> Result<PatchInfo, PatchValidationError> {
        Ok(PatchInfo::from_manifest(&Self::read_manifest(data)?))
    }

    /// Read the manifest from patch data, without extracting anything else.
    pub fn read_manifest(data: &[u8]) -> Result<Manifest, PatchValidationError> {
        let decoder = GzDecoder::new(data);
        let mut archive = Archive::new(decoder);

        let entries = archive.entries().map_err(|e| {
            PatchValidationError::DecompressionFailed(format!("Failed to read archive: {}", e))
        })?;

        for entry in entries {
            let mut entry = entry.map_err(|e| {
                PatchValidationError::DecompressionFailed(format!("Failed to read entry: {}", e))
            })?;

            let path = entry.path().map_err(|e| {
                PatchValidationError::DecompressionFailed(format!("Failed to read path: {}", e))
            })?;

            if path.ends_with(patch::MANIFEST_FILENAME) {
                let mut content = String::new();
                entry.read_to_string(&mut content).map_err(|e| {
                    PatchValidationError::ManifestInvalid(format!("Failed to read manifest: {}", e))
                })?;

                let manifest: Manifest = serde_json::from_str(&content).map_err(|e| {
                    PatchValidationError::ManifestInvalid(format!("Invalid manifest JSON: {}", e))
                })?;

                return Ok(manifest);
            }
        }

        Err(PatchValidationError::ManifestNotFound)
    }

    /// Read the patcher icon (.graft_assets/icon.png) from patch data, if the patch has one.
    pub fn read_icon(data: &[u8]) -> Option<Vec<u8>> {
        let icon_path = std::path::Path::new(patch::ASSETS_DIR).join(patch::ICON_FILENAME);
        let mut archive = Archive::new(GzDecoder::new(data));
        for entry in archive.entries().ok()? {
            let mut entry = entry.ok()?;
            if entry.path().ok()?.ends_with(&icon_path) {
                let mut icon = Vec::new();
                entry.read_to_end(&mut icon).ok()?;
                return Some(icon);
            }
        }
        None
    }
}

/// Errors from patch validation
#[derive(Debug, Clone)]
pub enum PatchValidationError {
    DecompressionFailed(String),
    ManifestNotFound,
    ManifestInvalid(String),
}

impl std::fmt::Display for PatchValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatchValidationError::DecompressionFailed(msg) => {
                write!(f, "Decompression failed: {}", msg)
            }
            PatchValidationError::ManifestNotFound => write!(f, "Manifest not found in archive"),
            PatchValidationError::ManifestInvalid(msg) => write!(f, "Invalid manifest: {}", msg),
        }
    }
}

impl std::error::Error for PatchValidationError {}

#[cfg(test)]
mod tests {
    use super::*;
    use graft_core::archive::create_archive_bytes;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn extracts_title_from_archive() {
        let patch_dir = tempdir().unwrap();

        // Create manifest with name and title
        fs::write(
            patch_dir.path().join("manifest.json"),
            r#"{"version": 1, "name": "TestPatcher", "title": "My Test Title", "entries": []}"#,
        )
        .unwrap();

        // Create archive
        let archive_data = create_archive_bytes(patch_dir.path()).unwrap();

        // Validate and check title
        let info = PatchValidator::validate(&archive_data).unwrap();
        assert_eq!(info.name, "TestPatcher");
        assert_eq!(info.title, Some("My Test Title".to_string()));
    }

    #[test]
    fn read_icon_returns_the_icon_from_the_archive() {
        let patch_dir = tempdir().unwrap();
        fs::write(patch_dir.path().join("manifest.json"), r#"{"version": 1, "entries": []}"#).unwrap();
        fs::create_dir(patch_dir.path().join(patch::ASSETS_DIR)).unwrap();
        fs::write(patch_dir.path().join(patch::ASSETS_DIR).join(patch::ICON_FILENAME), b"png bytes").unwrap();

        let archive_data = create_archive_bytes(patch_dir.path()).unwrap();
        assert_eq!(PatchValidator::read_icon(&archive_data), Some(b"png bytes".to_vec()));
    }

    #[test]
    fn read_icon_returns_none_when_the_patch_has_no_icon() {
        let patch_dir = tempdir().unwrap();
        fs::write(patch_dir.path().join("manifest.json"), r#"{"version": 1, "entries": []}"#).unwrap();

        let archive_data = create_archive_bytes(patch_dir.path()).unwrap();
        assert_eq!(PatchValidator::read_icon(&archive_data), None);
    }
}
