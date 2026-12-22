use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Size of the pieces in which large files are read, written and hashed, so that
/// progress can be reported while a single file is processed.
pub const CHUNK_SIZE: usize = 8 * 1024 * 1024;

pub fn hash_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let result = hasher.finalize();
    format!("{:x}", result)
}

/// SHA-256 of a file, read in chunks instead of loading it whole.
/// `on_fraction` receives the share of the file hashed so far after each chunk.
pub fn hash_file(path: &Path, on_fraction: &mut dyn FnMut(f32)) -> io::Result<String> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len().max(1);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; CHUNK_SIZE];
    let mut done = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        done += read as u64;
        on_fraction(done as f32 / length as f32);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_bytes() {
        let hash = hash_bytes(b"hello world");
        assert_eq!(hash.len(), 64); // SHA-256 produces 64 hex chars
    }

    #[test]
    fn same_input_same_hash() {
        let hash1 = hash_bytes(b"test data");
        let hash2 = hash_bytes(b"test data");
        assert_eq!(hash1, hash2);
    }

    #[test]
    fn hash_file_matches_hash_bytes_and_reports_each_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.bin");
        let data: Vec<u8> = (0..CHUNK_SIZE * 2 + 100).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();

        let mut fractions = Vec::new();
        let hash = hash_file(&path, &mut |fraction| fractions.push(fraction)).unwrap();

        assert_eq!(hash, hash_bytes(&data));
        assert!(fractions.len() >= 3);
        assert_eq!(fractions.last(), Some(&1.0));
    }

    #[test]
    fn different_input_different_hash() {
        let hash1 = hash_bytes(b"data a");
        let hash2 = hash_bytes(b"data b");
        assert_ne!(hash1, hash2);
    }
}
