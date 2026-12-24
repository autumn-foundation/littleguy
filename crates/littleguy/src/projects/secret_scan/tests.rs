//! Tests of the scan of a stream for the house keys.

use proptest::prelude::*;

use super::{SecretScan, holds};

#[test]
fn a_value_that_parts_cut_is_found() {
    let secrets = [String::from("key"), String::from("longer-key")];
    let mut scan = SecretScan::new(&secrets);
    assert!(!scan.feed(b"x longer"));
    assert!(!scan.feed(b"-k"));
    assert!(scan.feed(b"ey y"));
}

#[test]
fn no_value_and_an_empty_value_match_nothing() {
    assert!(!SecretScan::new(&[]).feed(b"text"));
    assert!(!SecretScan::new(&[String::new()]).feed(b"text"));
}

#[test]
fn the_scan_keeps_less_than_one_value_between_parts() {
    let secrets = [String::from("0123456789")];
    let mut scan = SecretScan::new(&secrets);
    for _ in 0..100 {
        assert!(!scan.feed(&[b'a'; 4096]));
        assert_eq!(scan.window.len(), 9);
    }
}

proptest! {
    /// The parts of a stream give the same answer as the whole stream.
    #[test]
    fn the_parts_find_what_the_whole_finds(
        parts in prop::collection::vec(prop::collection::vec(b'a'..=b'c', 0..6), 0..8),
        secrets in prop::collection::vec("[a-c]{0,7}", 0..4),
    ) {
        let mut scan = SecretScan::new(&secrets);
        let mut found = false;
        for part in &parts {
            found |= scan.feed(part);
        }
        prop_assert_eq!(found, holds(&secrets, &parts.concat()));
    }
}
