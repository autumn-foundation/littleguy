//! The scan of a stream for the values of the house keys.
//!
//! `propose_branch` scans each changed blob before a push. Code in a run
//! can write a very large file, so the scan never holds a whole blob
//! (issue 452). It reads the blob in parts and keeps only the end of the
//! bytes before the next part. The search itself skips the bytes that no
//! value can end at (ADR `a-key-scan-skips`).

use littleguy_core::secret_scan::Search;

/// Whether `bytes` hold one of `secrets`.
#[must_use]
pub fn holds(secrets: &[String], bytes: &[u8]) -> bool {
    Search::new(secrets).finds(bytes)
}

/// A scan of one stream, part by part. It finds the same values as
/// [`holds`] on the whole stream.
#[derive(Debug)]
pub struct SecretScan {
    /// The values to find.
    search: Search,
    /// How many bytes to carry to the next part: one less than the longest
    /// value. A value that the last part cut has at most that many bytes in
    /// it.
    carry: usize,
    /// The carried bytes, and during a part the part after them.
    window: Vec<u8>,
}

impl SecretScan {
    /// A scan for `secrets`.
    #[must_use]
    pub fn new(secrets: &[String]) -> Self {
        let longest = secrets.iter().map(String::len).max().unwrap_or(0);
        Self {
            search: Search::new(secrets),
            carry: longest.saturating_sub(1),
            window: Vec::new(),
        }
    }

    /// Scans the next part. Returns whether a value ends in it.
    pub fn feed(&mut self, part: &[u8]) -> bool {
        self.window.extend_from_slice(part);
        let found = self.search.finds(&self.window);
        let done = self.window.len().saturating_sub(self.carry);
        self.window.drain(..done);
        found
    }
}

#[cfg(test)]
mod tests;
