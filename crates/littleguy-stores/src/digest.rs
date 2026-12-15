//! A stable digest of framed values: 64-bit FNV-1a.
//!
//! The move to AletheiaDB keeps the digest of the memory rows that it read
//! (issue 130). Each later start compares it with the rows that it finds,
//! and a later build can run that start. So the digest must not change
//! between builds. FNV-1a is stable, and the standard hasher is not.

use std::fmt;

/// The FNV-1a offset basis: the digest of nothing.
const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// The FNV-1a prime.
const PRIME: u64 = 0x0100_0000_01b3;

/// The digest of a file with no memory row, as
/// [`memory_digest`](crate::SqliteStores::memory_digest) returns it.
pub const EMPTY_MEMORY_DIGEST: &str = "cbf29ce484222325";

/// A digest of framed values.
pub struct Digest(u64);

impl Default for Digest {
    fn default() -> Self {
        Self(OFFSET)
    }
}

impl Digest {
    /// Adds `value`. A tag and a length come first, so `NULL` differs from
    /// an empty text, and `ab`, `c` differs from `a`, `bc`.
    pub fn frame(&mut self, value: Option<&str>) {
        match value {
            None => self.add(&[0]),
            Some(text) => {
                self.add(&[1]);
                self.add(&u64::try_from(text.len()).unwrap_or(u64::MAX).to_le_bytes());
                self.add(text.as_bytes());
            }
        }
    }

    fn add(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(PRIME);
        }
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(values: &[Option<&str>]) -> String {
        let mut digest = Digest::default();
        for value in values {
            digest.frame(*value);
        }
        digest.to_string()
    }

    #[test]
    fn the_digest_of_nothing_is_the_empty_digest() {
        assert_eq!(of(&[]), EMPTY_MEMORY_DIGEST);
    }

    #[test]
    fn a_framed_text_has_a_fixed_digest() {
        // A stored digest must keep its meaning in a later build.
        assert_eq!(of(&[Some("a")]), "e4981b2632418b44");
    }

    #[test]
    fn the_frame_keeps_values_apart() {
        assert_ne!(of(&[None]), of(&[Some("")]));
        assert_ne!(of(&[Some("ab"), Some("c")]), of(&[Some("a"), Some("bc")]));
        assert_ne!(of(&[Some("a"), Some("b")]), of(&[Some("b"), Some("a")]));
    }
}
