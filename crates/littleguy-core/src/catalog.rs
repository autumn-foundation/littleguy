//! The catalog kernel (ADR `tools-behind-a-catalog`).
//!
//! Each model call sends the core tools and three meta tools. The other
//! tools wait in a catalog. The model finds one with `discover_tools`,
//! reads it with `describe_tool`, and calls it with `execute_tool`.
//!
//! A model lens rewrites what the provider sees. Two verdicts decide it:
//!
//! - [`hides`]: the lens removes a tool from the tool list.
//! - [`unwraps`]: the lens turns an `execute_tool` call into a call of the
//!   inner tool, before the engine reads it.
//!
//! `formal/verus/src/catalog.rs` proves that a hidden tool is always a
//! catalog tool, and never a core or meta tool. It also proves that an
//! unwrap reaches only an offered tool that the lens hides, in the exact
//! form. Each body
//! between the mirror markers matches the proof. `verus_mirror` fails when
//! they drift.

/// The meta tool that finds catalog tools.
pub const DISCOVER_TOOLS: &str = "discover_tools";

/// The meta tool that shows the schema of one tool.
pub const DESCRIBE_TOOL: &str = "describe_tool";

/// The meta tool that calls one tool.
pub const EXECUTE_TOOL: &str = "execute_tool";

/// The three meta tools.
pub const META_TOOLS: [&str; 3] = [DISCOVER_TOOLS, DESCRIBE_TOOL, EXECUTE_TOOL];

/// The tools that stay in each call. Built-in prompts name `plan` and
/// `list_plans`. Most messages use the files and the web. `now` gives the
/// current time during a long run (ADR 0065).
pub const CORE_TOOLS: [&str; 9] = [
    "read_file",
    "write_file",
    "web_search",
    "web_fetch",
    "plan",
    "list_plans",
    "wake",
    "propose_skill",
    "now",
];

/// Whether `name` is one of [`META_TOOLS`].
#[must_use]
pub fn is_meta(name: &str) -> bool {
    META_TOOLS.contains(&name)
}

/// Whether `name` can be a tool name: 1 to 64 letters, digits, `_` or
/// `-`. Every provider accepts this name.
#[must_use]
pub fn is_tool_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Whether the lens hides a tool from the provider.
///
/// - `lens_on`: the request offers the three meta tools.
/// - `in_catalog`: the tool is in the catalog.
/// - `kept`: the tool is a core tool.
/// - `meta`: the tool is a meta tool.
#[must_use]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "each bool is one fact of the verdict, as the Verus proof states it"
)]
pub const fn hides(lens_on: bool, in_catalog: bool, kept: bool, meta: bool) -> bool {
    // mirror-begin hides
    lens_on && in_catalog && !kept && !meta
    // mirror-end hides
}

/// Whether the lens unwraps an `execute_tool` call to its inner tool.
///
/// - `lens_on`: the request offers the three meta tools.
/// - `offered`: the request offers the inner tool.
/// - `hidden`: the lens hides the inner tool, as [`hides`] decides.
/// - `exact`: the input has the keys `name` and `arguments` only, and
///   `arguments` is a JSON object. So the history can show the call again
///   as the model sent it.
#[must_use]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "each bool is one fact of the verdict, as the Verus proof states it"
)]
pub const fn unwraps(lens_on: bool, offered: bool, hidden: bool, exact: bool) -> bool {
    // mirror-begin unwraps
    lens_on && offered && hidden && exact
    // mirror-end unwraps
}

/// The mark at the end of the id of an unwrapped call. The lens adds it
/// when it unwraps a call. The lens removes it before the provider reads
/// the id. It uses only the characters of a provider id.
pub const UNWRAP_MARK: &str = "_via_execute_tool";

/// `id` with [`UNWRAP_MARK`].
#[must_use]
pub fn marked(id: &str) -> String {
    format!("{id}{UNWRAP_MARK}")
}

/// The id of the model when `id` has [`UNWRAP_MARK`], else `None`.
#[must_use]
pub fn unmarked(id: &str) -> Option<&str> {
    id.strip_suffix(UNWRAP_MARK)
        .filter(|model| !model.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn the_lens_hides_a_catalog_tool() {
        assert!(hides(true, true, false, false));
    }

    #[test]
    fn the_lens_never_hides_a_core_or_meta_tool() {
        assert!(!hides(true, true, true, false));
        assert!(!hides(true, true, false, true));
        assert!(!hides(true, false, false, false));
    }

    #[test]
    fn with_the_lens_off_nothing_is_hidden_or_unwrapped() {
        assert!(!hides(false, true, false, false));
        assert!(!unwraps(false, true, true, true));
    }

    #[test]
    fn the_lens_unwraps_an_exact_call_of_an_offered_hidden_tool() {
        assert!(unwraps(true, true, true, true));
    }

    #[test]
    fn the_lens_never_unwraps_to_a_tool_that_the_run_lacks() {
        assert!(!unwraps(true, false, true, true));
    }

    #[test]
    fn the_lens_never_unwraps_to_a_shown_tool_or_an_inexact_call() {
        assert!(!unwraps(true, true, false, true));
        assert!(!unwraps(true, true, true, false));
    }

    #[test]
    fn a_mark_goes_on_and_comes_off() {
        assert_eq!(marked("toolu_1"), "toolu_1_via_execute_tool");
        assert_eq!(unmarked(&marked("toolu_1")), Some("toolu_1"));
        assert_eq!(unmarked("toolu_1"), None);
        assert_eq!(unmarked(UNWRAP_MARK), None);
        assert!(is_tool_name(UNWRAP_MARK));
    }

    #[test]
    fn the_core_and_the_meta_tools_do_not_overlap() {
        for name in CORE_TOOLS {
            assert!(!is_meta(name), "{name}");
            assert!(is_tool_name(name), "{name}");
        }
        for name in META_TOOLS {
            assert!(is_meta(name));
            assert!(is_tool_name(name), "{name}");
        }
    }

    #[test]
    fn a_tool_name_has_1_to_64_plain_characters() {
        assert!(is_tool_name("fleet__fleet_chat"));
        assert!(is_tool_name("a-b_9"));
        assert!(is_tool_name(&"x".repeat(64)));
        assert!(!is_tool_name(""));
        assert!(!is_tool_name(&"x".repeat(65)));
        assert!(!is_tool_name("two words"));
        assert!(!is_tool_name("dot.name"));
    }

    proptest! {
        /// An unwrap that takes the verdict of `hides` reaches only an
        /// offered catalog tool. It never reaches a core or a meta tool.
        #[test]
        fn an_unwrap_reaches_only_an_offered_catalog_tool(
            lens in any::<bool>(),
            catalog in any::<bool>(),
            kept in any::<bool>(),
            meta in any::<bool>(),
            offered in any::<bool>(),
            exact in any::<bool>(),
        ) {
            let hidden = hides(lens, catalog, kept, meta);
            if unwraps(lens, offered, hidden, exact) {
                prop_assert!(catalog && offered && exact);
                prop_assert!(!kept && !meta);
            }
            if !lens {
                prop_assert!(!hidden && !unwraps(lens, offered, hidden, exact));
            }
        }

        /// The mark round-trips for each id.
        #[test]
        fn a_mark_round_trips(id in "[A-Za-z0-9_-]{1,40}") {
            let mark = marked(&id);
            prop_assert_eq!(unmarked(&mark), Some(id.as_str()));
        }
    }
}
