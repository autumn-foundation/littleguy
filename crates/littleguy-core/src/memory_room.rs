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

/// The model id in `name`. A vendor prefix, such as `anthropic/` of
/// OpenRouter, does not count.
fn model_id(name: &str) -> &str {
    name.rsplit_once('/').map_or(name, |(_, model)| model)
}

/// The tokens that the model `name` takes in one request, when lg knows
/// them. A vendor prefix does not count.
///
/// Anthropic lists one million tokens for each model from 4.6 on, and
/// 200,000 before. `OpenAI` states a GPT-5 window as the input plus 128,000
/// tokens of answer, and refuses more input than that. So a GPT-5 entry
/// here is the input alone.
#[must_use]
pub fn window_tokens(name: &str) -> Option<u64> {
    let model = model_id(name);
    // The first prefix that fits wins, so a narrower one comes first.
    let windows: [(&str, u64); 26] = [
        ("claude-opus-4-6", 1_000_000),
        ("claude-opus-4.6", 1_000_000),
        ("claude-opus-4-7", 1_000_000),
        ("claude-opus-4.7", 1_000_000),
        ("claude-opus-4-8", 1_000_000),
        ("claude-opus-4.8", 1_000_000),
        ("claude-sonnet-4-6", 1_000_000),
        ("claude-sonnet-4.6", 1_000_000),
        ("claude-opus-4", 200_000),
        ("claude-sonnet-4", 200_000),
        ("claude-haiku-4", 200_000),
        ("claude-3", 200_000),
        ("claude-2", 200_000),
        ("claude-instant", 200_000),
        ("claude-", 1_000_000),
        ("gpt-4.1", 1_047_576),
        ("gpt-4o", 128_000),
        ("gpt-5-chat", 128_000),
        ("gpt-5.4-mini", 272_000),
        ("gpt-5.4-nano", 272_000),
        ("gpt-5.4", 922_000),
        ("gpt-5.5", 922_000),
        ("gpt-5.6", 922_000),
        ("gpt-5", 272_000),
        ("o3", 200_000),
        ("o4-", 200_000),
    ];
    windows
        .iter()
        .find(|(prefix, _)| model.starts_with(prefix))
        .map(|(_, tokens)| *tokens)
}

/// The most tokens of answer that a GPT-5 model writes.
const GPT_5_ANSWER: u64 = 128_000;

/// The least listed window that holds the answer of a GPT-5 model too:
/// 272,000 tokens of input and [`GPT_5_ANSWER`].
const GPT_5_TOTAL: u64 = 400_000;

/// The tokens that the model `name` takes in one request, for a window of
/// `listed` tokens in a model list.
///
/// A list gives a GPT-5 model its input and its answer in one number, such
/// as 400,000. The model refuses more than 272,000 tokens of input. A
/// smaller window, such as that of `gpt-5-chat`, is not such a sum.
#[must_use]
pub fn input_tokens(name: &str, listed: u64) -> u64 {
    if model_id(name).starts_with("gpt-5") && listed >= GPT_5_TOTAL {
        listed - GPT_5_ANSWER
    } else {
        listed
    }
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
        assert_eq!(window_tokens("my-local-model"), None);
        assert_eq!(window_tokens(""), None);
    }

    #[test]
    fn a_claude_model_from_4_6_on_has_one_million_tokens() {
        for name in [
            "claude-opus-4-6",
            "claude-sonnet-4-6",
            "anthropic/claude-opus-4.7",
            "claude-opus-4-8",
            "claude-opus-5",
            "claude-opus-5-5",
            "claude-sonnet-5-6",
            "claude-haiku-5-5",
            "claude-fable-5-2",
        ] {
            assert_eq!(window_tokens(name), Some(1_000_000), "{name}");
        }
    }

    #[test]
    fn an_older_claude_model_keeps_200k_tokens() {
        for name in [
            "claude-3-5-sonnet-20241022",
            "anthropic/claude-3.7-sonnet",
            "claude-opus-4-20250514",
            "claude-opus-4-1",
            "claude-opus-4-5-20251101",
            "claude-sonnet-4-5",
            "anthropic/claude-haiku-4.5",
        ] {
            assert_eq!(window_tokens(name), Some(200_000), "{name}");
        }
    }

    #[test]
    fn a_gpt_5_window_is_the_input_that_it_takes() {
        for name in [
            "gpt-5",
            "gpt-5-mini",
            "openai/gpt-5.1",
            "gpt-5.3-codex",
            "gpt-5.4-mini",
            "gpt-5.4-nano",
        ] {
            assert_eq!(window_tokens(name), Some(272_000), "{name}");
        }
        for name in ["gpt-5.4", "gpt-5.5-pro", "gpt-5.6-sol"] {
            assert_eq!(window_tokens(name), Some(922_000), "{name}");
        }
        assert_eq!(window_tokens("gpt-5-chat-latest"), Some(128_000));
    }

    #[test]
    fn a_listed_gpt_5_window_leaves_out_the_answer() {
        assert_eq!(input_tokens("openai/gpt-5", 400_000), 272_000);
        assert_eq!(input_tokens("~openai/gpt-5-mini", 400_000), 272_000);
        assert_eq!(input_tokens("openai/gpt-5.5", 1_050_000), 922_000);
        // A smaller window is not input plus 128k of answer.
        assert_eq!(input_tokens("openai/gpt-5-chat", 128_000), 128_000);
        assert_eq!(input_tokens("openai/gpt-5", 399_999), 399_999);
        // Another vendor lists the input that it takes.
        assert_eq!(
            input_tokens("anthropic/claude-opus-5.5", 1_000_000),
            1_000_000
        );
        assert_eq!(input_tokens("qwen/qwen3-coder", 400_000), 400_000);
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
