//! A short hash that is stable across builds and platforms. Message ids,
//! wake keys and research keys hold it, so its output must never change.

/// The FNV-1a hash of `text`.
#[must_use]
pub fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The FNV-1a hash of `fields`. Each field starts with its length, so two
/// lists of fields never give the same input.
#[must_use]
pub fn fnv1a_fields(fields: &[&str]) -> u64 {
    let mut input = String::new();
    for field in fields {
        input.push_str(&field.len().to_string());
        input.push(':');
        input.push_str(field);
    }
    fnv1a(&input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_never_changes() {
        assert_eq!(fnv1a(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a("a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_fields(&["a"]), fnv1a("1:a"));
    }

    #[test]
    fn the_fields_never_run_together() {
        assert_ne!(fnv1a_fields(&["ab", ""]), fnv1a_fields(&["a", "b"]));
        assert_ne!(fnv1a_fields(&["a"]), fnv1a_fields(&["a", ""]));
    }
}
