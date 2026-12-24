//! A count with its noun, so 1 never takes a plural: `1 day`, `2 days`
//! (issue #415).

/// The regular noun `one` for `count` things: `call` for 1, else `calls`.
#[must_use]
pub fn noun(count: u64, one: &str) -> String {
    if count == 1 {
        one.to_owned()
    } else {
        format!("{one}s")
    }
}

/// `count` with its noun, such as `1 call` or `2 calls`.
#[must_use]
pub fn counted(count: u64, one: &str) -> String {
    format!("{count} {}", noun(count, one))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_is_singular() {
        assert_eq!(counted(0, "day"), "0 days");
        assert_eq!(counted(1, "day"), "1 day");
        assert_eq!(counted(2, "day"), "2 days");
    }
}
