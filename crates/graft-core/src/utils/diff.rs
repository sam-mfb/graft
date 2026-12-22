use std::io;

pub fn create_diff(old: &[u8], new: &[u8]) -> io::Result<Vec<u8>> {
    let mut diff = Vec::new();
    bsdiff::diff(old, new, &mut diff)?;
    Ok(diff)
}

pub fn apply_diff(orig: &[u8], diff: &[u8]) -> io::Result<Vec<u8>> {
    apply_diff_with_progress(orig, diff, &mut |_| {})
}

/// Apply a diff. `on_fraction` receives the share of the diff applied so far,
/// measured by how much of it bsdiff has read, about once per percent.
pub fn apply_diff_with_progress(
    orig: &[u8],
    diff: &[u8],
    on_fraction: &mut dyn FnMut(f32),
) -> io::Result<Vec<u8>> {
    let mut output = Vec::with_capacity(orig.len());
    let mut reader = ProgressReader { remaining: diff, length: diff.len().max(1), reported: 0.0, on_fraction };
    bsdiff::patch(orig, &mut reader, &mut output)?;
    Ok(output)
}

struct ProgressReader<'a> {
    remaining: &'a [u8],
    length: usize,
    reported: f32,
    on_fraction: &'a mut dyn FnMut(f32),
}

impl io::Read for ProgressReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // Hand out at most 1 MiB per call, because bsdiff reads a whole block of the
        // diff with read_to_end, and one block can cover a file of several GB.
        let limit = buffer.len().min(1024 * 1024);
        let read = self.remaining.read(&mut buffer[..limit])?;
        let fraction = 1.0 - self.remaining.len() as f32 / self.length as f32;
        if fraction - self.reported >= 0.01 || (fraction == 1.0 && self.reported < 1.0) {
            self.reported = fraction;
            (self.on_fraction)(fraction);
        }
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_diff_for_different_data() {
        let old = b"hello world";
        let new = b"hello rust";

        let diff = create_diff(old, new).unwrap();

        assert!(!diff.is_empty());
    }

    #[test]
    fn creates_diff_for_identical_data() {
        let data = b"same content";

        let diff = create_diff(data, data).unwrap();

        assert!(!diff.is_empty());
    }

    #[test]
    fn diff_can_be_applied() {
        let old = b"original file content";
        let new = b"modified file content here";

        let diff = create_diff(old, new).unwrap();
        let restored = apply_diff(old, &diff).unwrap();

        assert_eq!(restored, new);
    }

    #[test]
    fn apply_diff_with_progress_reports_rising_fractions_up_to_the_end() {
        // A diff of a single bsdiff block, as for a large file with changes spread all over it:
        // the lengths of the mixed and the copied data, the seek offset, then the mixed data,
        // which adds 1 to every byte.
        let length = 16 * 1024 * 1024;
        let orig = vec![0u8; length];
        let mut diff = Vec::new();
        diff.extend((length as u64).to_le_bytes());
        diff.extend(0u64.to_le_bytes());
        diff.extend(0u64.to_le_bytes());
        diff.extend(std::iter::repeat_n(1u8, length));

        let mut fractions = Vec::new();
        let result = apply_diff_with_progress(&orig, &diff, &mut |fraction| fractions.push(fraction)).unwrap();

        assert_eq!(result, vec![1u8; length]);
        assert!(fractions.len() > 10);
        assert!(fractions.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(fractions.last(), Some(&1.0));
    }

    #[test]
    fn apply_diff_roundtrip() {
        let orig = b"the quick brown fox";
        let modified = b"the slow brown dog";

        let diff = create_diff(orig, modified).unwrap();
        let result = apply_diff(orig, &diff).unwrap();

        assert_eq!(result, modified);
    }
}
