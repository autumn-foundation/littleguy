//! What each chat spent (ADR `a-side-thread-shows-its-cost`).

/// The settings that a model id carries after its name start here, as in
/// `claude-sonnet-5-5+effort:low`.
const SETTINGS: &str = "+effort";

/// The share of the main chat: `total` without the part `threads` of the side
/// threads. A part above the total leaves nothing.
#[must_use]
pub const fn rest(total: u64, threads: u64) -> u64 {
    // mirror-begin rest
    total.saturating_sub(threads)
    // mirror-end rest
}

/// The name of the model `id`, with no settings. The spend has one row for
/// each model, whatever its effort.
#[must_use]
pub fn model_name(id: &str) -> &str {
    id.split_once(SETTINGS).map_or(id, |(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shares_add_up_to_the_total() {
        assert_eq!(rest(9, 4), 5);
        assert_eq!(rest(9, 9), 0);
        assert_eq!(rest(4, 9), 0, "no underflow");
        assert_eq!(rest(u64::MAX, 1) + 1, u64::MAX);
    }

    #[test]
    fn a_name_has_no_settings() {
        assert_eq!(
            model_name("claude-opus-5-5+effort:high+fallbacks:default"),
            "claude-opus-5-5"
        );
        for whole in [
            "claude-haiku-5-5",
            "openrouter:a/b:nitro",
            "local+tuned",
            "",
        ] {
            assert_eq!(model_name(whole), whole);
        }
    }
}
