//! The room kernel of a memory block (ADR `memory-makes-room`): whether a
//! block needs a clean-up, and how much room a clean-up aims for.
//!
//! A block needs room when it holds [`FULL_PERCENT`] of its size or more,
//! or more than [`CONTEXT_SHARE_PERCENT`] of the context of the model. An
//! empty block never needs room. A refused fact also asks for room, and
//! the caller checks that. A block also needs room when it holds more than
//! a smaller size that the owner set ([`owner_limit`]).
//!
//! `formal/verus/src/memory_room.rs` proves each function. Each body
//! between the mirror markers matches the proof. `verus_mirror` fails when
//! they drift.

/// The share of its size, in percent, at which a block needs room.
pub const FULL_PERCENT: u64 = 90;

/// The share of its size, in percent, that a clean-up aims for.
pub const TARGET_PERCENT: u64 = 70;

/// The share of the context, in percent, that one block may hold.
pub const CONTEXT_SHARE_PERCENT: u64 = 10;

/// The characters of one token, as an estimate.
pub const CHARS_PER_TOKEN: u64 = 4;

/// Whether a block that holds `used` of `limit` characters needs room.
/// `context` is the context of the model in characters, or 0 when it is
/// not known.
#[must_use]
pub const fn needs_room(used: u64, limit: u64, context: u64) -> bool {
    // The products run in `u128`, so they never overflow.
    // mirror-begin needs_room
    used > 0
        && (used as u128 * 100 >= limit as u128 * FULL_PERCENT as u128
            || (context > 0
                && used as u128 * 100 > context as u128 * CONTEXT_SHARE_PERCENT as u128))
    // mirror-end needs_room
}

/// The context of the model in characters: the request cap `cap_bytes`,
/// or less when the window of the model is known. `window_tokens` is 0
/// when it is not known.
#[must_use]
pub const fn context_chars(window_tokens: u64, cap_bytes: u64) -> u64 {
    // mirror-begin context_chars
    if window_tokens == 0 || window_tokens > u64::MAX / CHARS_PER_TOKEN {
        cap_bytes
    } else {
        let window = window_tokens * CHARS_PER_TOKEN;
        if window < cap_bytes {
            window
        } else {
            cap_bytes
        }
    }
    // mirror-end context_chars
}

/// The most characters that a block of `limit` holds after a clean-up.
#[must_use]
pub const fn target_chars(limit: u64) -> u64 {
    // The split by 100 keeps the product in `u64`.
    // mirror-begin target_chars
    limit / 100 * TARGET_PERCENT + limit % 100 * TARGET_PERCENT / 100
    // mirror-end target_chars
}

/// The most characters that a block holds after a clean-up.
///
/// The block holds `limit` characters at most. `context` is the context of
/// the model in characters, or 0 when it is not known. The target is
/// [`TARGET_PERCENT`] of the size, and of a tenth of a known context. So a
/// block at the target needs no room for the context.
#[must_use]
pub const fn room_target(limit: u64, context: u64) -> u64 {
    // mirror-begin room_target
    let own = target_chars(limit);
    if context == 0 {
        own
    } else {
        let share =
            context / 100 * CONTEXT_SHARE_PERCENT + context % 100 * CONTEXT_SHARE_PERCENT / 100;
        let shared = target_chars(share);
        if shared < own { shared } else { own }
    }
    // mirror-end room_target
}

/// The size that a clean-up works against: the owner size `configured`
/// when it is smaller than the stored size `stored`. `configured` is 0 when
/// the config names no size for the block.
///
/// A resize never makes a block smaller than its entries, so no entry is
/// lost. So a smaller owner size waits in the config until a clean-up
/// makes room.
#[must_use]
pub const fn owner_limit(stored: u64, configured: u64) -> u64 {
    // mirror-begin owner_limit
    if configured > 0 && configured < stored {
        configured
    } else {
        stored
    }
    // mirror-end owner_limit
}

/// The most characters that a block holds after a clean-up.
///
/// The clean-up works against the owner limit of `stored` and `configured`
/// (see [`owner_limit`]). `context` is the context of the model in
/// characters, or 0 when it is not known.
#[must_use]
pub const fn owner_target(stored: u64, configured: u64, context: u64) -> u64 {
    // mirror-begin owner_target
    room_target(owner_limit(stored, configured), context)
    // mirror-end owner_target
}

/// The context window of the model `name`, in tokens, when lg knows it.
/// A vendor prefix, such as `anthropic/` of OpenRouter, does not count.
#[must_use]
pub fn window_tokens(name: &str) -> Option<u64> {
    let model = name.rsplit_once('/').map_or(name, |(_, model)| model);
    let windows: [(&str, u64); 6] = [
        ("claude-", 200_000),
        ("gpt-4.1", 1_047_576),
        ("gpt-4o", 128_000),
        ("gpt-5", 400_000),
        ("o3", 200_000),
        ("o4-", 200_000),
    ];
    windows
        .iter()
        .find(|(prefix, _)| model.starts_with(prefix))
        .map(|(_, tokens)| *tokens)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_block_at_ninety_percent_needs_room() {
        assert!(needs_room(1_980, 2_200, 0));
        assert!(needs_room(2_200, 2_200, 0));
        assert!(!needs_room(1_979, 2_200, 0));
    }

    #[test]
    fn an_empty_block_never_needs_room() {
        assert!(!needs_room(0, 0, 0));
        assert!(!needs_room(0, 2_200, 10));
    }

    #[test]
    fn a_block_over_a_tenth_of_the_context_needs_room() {
        // A block of 1 000 000 characters is at 5%, but the context holds
        // 800 000 characters.
        assert!(needs_room(80_001, 1_000_000, 800_000));
        assert!(!needs_room(80_000, 1_000_000, 800_000));
        assert!(!needs_room(80_001, 1_000_000, 0), "no context known");
    }

    #[test]
    fn the_target_holds_a_tenth_of_the_context_at_most() {
        // A block of 1 000 000 characters with 800 000 characters of
        // context aims at 70% of 80 000.
        assert_eq!(room_target(1_000_000, 800_000), 56_000);
        assert_eq!(room_target(1_000_000, 0), 700_000, "no context known");
        assert_eq!(room_target(2_200, 2_097_152), 1_540, "the size binds");
    }

    #[test]
    fn the_context_is_the_smaller_of_the_cap_and_the_window() {
        assert_eq!(context_chars(0, 2_097_152), 2_097_152);
        assert_eq!(context_chars(200_000, 2_097_152), 800_000);
        assert_eq!(context_chars(1_000_000, 2_097_152), 2_097_152);
        assert_eq!(context_chars(u64::MAX, 7), 7, "no overflow");
    }

    #[test]
    fn a_clean_up_aims_for_seventy_percent() {
        assert_eq!(target_chars(2_200), 1_540);
        assert_eq!(target_chars(0), 0);
        assert_eq!(target_chars(u64::MAX), u64::MAX / 100 * 70 + 10);
    }

    #[test]
    fn the_owner_size_binds_when_it_is_smaller() {
        assert_eq!(owner_limit(156, 100), 100, "the owner set a smaller size");
        assert_eq!(owner_limit(200, 300), 200, "the store resizes on a reload");
        assert_eq!(owner_limit(200, 0), 200, "no size known");
        assert_eq!(owner_limit(100, 100), 100, "the same size");
        assert_eq!(owner_target(156, 100, 0), 70);
        assert_eq!(owner_target(156, 0, 0), 109, "no size known");
        assert_eq!(owner_target(156, 100, 500), 35, "the context binds");
    }

    #[test]
    fn the_window_comes_from_the_model_id() {
        assert_eq!(window_tokens("claude-sonnet-4-5"), Some(200_000));
        assert_eq!(
            window_tokens("anthropic/claude-opus-4.1"),
            Some(200_000),
            "an OpenRouter id"
        );
        assert_eq!(window_tokens("gpt-4o-mini"), Some(128_000));
        assert_eq!(window_tokens("openai/gpt-4.1"), Some(1_047_576));
        assert_eq!(window_tokens("gpt-5-mini"), Some(400_000));
        assert_eq!(window_tokens("my-local-model"), None);
        assert_eq!(window_tokens(""), None);
    }

    proptest! {
        #[test]
        fn more_use_never_needs_less_room(
            used in 0u64..u64::MAX,
            limit: u64,
            context: u64,
        ) {
            if needs_room(used, limit, context) {
                prop_assert!(needs_room(used + 1, limit, context));
            }
        }

        #[test]
        fn the_target_never_passes_the_size(limit: u64) {
            prop_assert!(target_chars(limit) <= limit);
        }

        #[test]
        fn a_clean_up_never_aims_past_the_owner_size(
            stored: u64,
            configured in 1u64..,
            context: u64,
        ) {
            let limit = owner_limit(stored, configured);
            prop_assert!(limit <= stored && limit <= configured);
            prop_assert!(owner_target(stored, configured, context) <= configured);
            prop_assert_eq!(owner_limit(stored, 0), stored);
        }

        #[test]
        fn the_context_never_passes_the_cap(window: u64, cap: u64) {
            prop_assert!(context_chars(window, cap) <= cap);
        }
    }
}
