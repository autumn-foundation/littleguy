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
//! Skills wait in a catalog too (ADR `skills-behind-a-catalog`). The skill
//! lens keeps a core skill in the skill listing of the system prompt, as
//! [`lists_skill`] decides. The model finds each other skill with
//! `discover_skills` and reads it with `load_skill`.
//!
//! `formal/verus/src/catalog.rs` proves that a hidden tool is always a
//! catalog tool, and never a core or meta tool. It also proves that an
//! unwrap reaches only an offered tool that the lens hides, in the exact
//! form. It proves that [`page`] lists each match once, in order. Each
//! body between the mirror markers matches the proof. `verus_mirror` fails when
//! they drift.

/// The meta tool that finds catalog tools.
pub const DISCOVER_TOOLS: &str = "discover_tools";

/// The meta tool that shows the schema of one tool.
pub const DESCRIBE_TOOL: &str = "describe_tool";

/// The meta tool that calls one tool.
pub const EXECUTE_TOOL: &str = "execute_tool";

/// The three meta tools.
pub const META_TOOLS: [&str; 3] = [DISCOVER_TOOLS, DESCRIBE_TOOL, EXECUTE_TOOL];

/// The tool that finds skills of the skill catalog. The engine tool
/// `load_skill` reads one, so the skill catalog needs no other tool.
pub const DISCOVER_SKILLS: &str = "discover_skills";

/// The tools that stay in each call.
///
/// Built-in prompts name `plan` and `list_plans`. Most messages use the
/// files and the web. `now` gives the current time during a long run (ADR
/// 0065). The skill listing names `discover_skills` (ADR
/// `skills-behind-a-catalog`). The plan block names `update_plan` (ADR
/// `the-harness-fits-the-model`).
pub const CORE_TOOLS: [&str; 11] = [
    "read_file",
    "write_file",
    "web_search",
    "web_fetch",
    "plan",
    "list_plans",
    "wake",
    "propose_skill",
    "now",
    DISCOVER_SKILLS,
    crate::op_plan::UPDATE_PLAN_TOOL,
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

/// Whether `name` can be a skill name: 1 to 64 of `a-z`, `0-9`, `_` and
/// `-`, as the engine checks it.
#[must_use]
pub fn is_skill_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Whether the skill lens keeps a skill in the skill listing of the
/// system prompt.
///
/// - `lens_on`: the skill catalog is on, and the request offers
///   `discover_skills`.
/// - `kept`: the owner names the skill as a core skill.
#[must_use]
pub const fn lists_skill(lens_on: bool, kept: bool) -> bool {
    // mirror-begin lists_skill
    !lens_on || kept
    // mirror-end lists_skill
}

/// The default number of matches of a discover call with a query.
pub const DEFAULT_LIMIT: usize = 20;

/// The most matches of one discover call. A call with no query lists this
/// many by default, so one call lists a catalog of this size whole.
pub const MAX_LIMIT: usize = 100;

/// The default number of matches of a discover call. A call with no query
/// asks for the whole catalog, so it gets the most that one call holds.
#[must_use]
pub const fn default_limit(has_query: bool) -> usize {
    if has_query { DEFAULT_LIMIT } else { MAX_LIMIT }
}

/// The page of a discover call: the start and the end of the window over
/// `total` matches, from `offset`, of at most `limit` matches.
///
/// The next page starts at the end of this one. A page that ends before
/// `total` holds `limit` matches. So pages that follow `end` list each
/// match once, in order, and reach `total`. `formal/verus/src/catalog.rs`
/// proves it.
#[must_use]
pub const fn page(total: usize, offset: usize, limit: usize) -> (usize, usize) {
    // mirror-begin page
    let start = if offset < total { offset } else { total };
    let end = if limit < total - start {
        start + limit
    } else {
        total
    };
    (start, end)
    // mirror-end page
}

/// The fewest characters of a query word that matches a description.
pub const MIN_TEXT_WORD: usize = 3;

/// The words of `query`, in lower case. A word holds letters, digits, `_`
/// and `-`.
fn words(query: &str) -> Vec<String> {
    query
        .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether `query` holds a word. A query with no word lists the whole
/// catalog, as [`rank`] does.
#[must_use]
pub fn has_words(query: &str) -> bool {
    !words(query).is_empty()
}

/// The positions of `items` that match `query`, best first.
///
/// Each item is a name and a description. A word in the name counts two, and a word in
/// the description counts one. A word of one or two letters matches only
/// a name, because most descriptions hold it. A query with no word matches
/// each item, in order. Items with equal scores keep their order.
/// `discover_tools` and `discover_skills` both rank here.
#[must_use]
pub fn rank<'a>(query: &str, items: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<usize> {
    let words = words(query);
    let mut scored: Vec<(usize, usize)> = items
        .into_iter()
        .enumerate()
        .map(|(index, (name, text))| {
            let name = name.to_lowercase();
            let text = text.to_lowercase();
            let score = words
                .iter()
                .map(|word| {
                    2 * usize::from(name.contains(word.as_str()))
                        + usize::from(
                            word.chars().count() >= MIN_TEXT_WORD && text.contains(word.as_str()),
                        )
                })
                .sum();
            (if words.is_empty() { 1 } else { score }, index)
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    // A stable sort keeps the order between equal scores.
    scored.sort_by_key(|scored| std::cmp::Reverse(scored.0));
    scored.into_iter().map(|(_, index)| index).collect()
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
    fn the_skill_lens_lists_a_core_skill_and_hides_the_others() {
        assert!(lists_skill(true, true));
        assert!(!lists_skill(true, false));
        assert!(lists_skill(false, false));
        assert!(lists_skill(false, true));
    }

    #[test]
    fn a_skill_name_is_lower_case() {
        assert!(is_skill_name("triage-inbox"));
        assert!(is_skill_name("a_1"));
        assert!(!is_skill_name("Triage"));
        assert!(!is_skill_name(""));
        assert!(!is_skill_name(&"x".repeat(65)));
    }

    #[test]
    fn a_page_starts_at_the_offset_and_holds_the_limit() {
        assert_eq!(page(33, 0, 20), (0, 20));
        assert_eq!(page(33, 20, 20), (20, 33));
        assert_eq!(page(33, 0, 100), (0, 33));
    }

    #[test]
    fn a_page_past_the_end_is_empty() {
        assert_eq!(page(33, 33, 20), (33, 33));
        assert_eq!(page(33, 50, 20), (33, 33));
        assert_eq!(page(0, 0, 20), (0, 0));
    }

    #[test]
    fn a_call_with_no_query_asks_for_the_most() {
        assert!(!has_words(""));
        assert!(!has_words("  !? "));
        assert!(has_words("mail"));
        assert_eq!(default_limit(false), MAX_LIMIT);
        assert_eq!(default_limit(true), DEFAULT_LIMIT);
    }

    proptest! {
        /// Pages that follow `end` list each match once, in order.
        #[test]
        fn pages_list_each_match_once(total in 0usize..500, limit in 1usize..=MAX_LIMIT) {
            let mut listed = Vec::new();
            let mut offset = 0;
            loop {
                let (start, end) = page(total, offset, limit);
                prop_assert_eq!(start, offset.min(total));
                prop_assert!(end - start <= limit);
                listed.extend(start..end);
                if end == total {
                    break;
                }
                prop_assert_eq!(end - start, limit);
                offset = end;
            }
            prop_assert_eq!(listed, (0..total).collect::<Vec<_>>());
        }
    }

    #[test]
    fn discover_skills_is_a_core_tool() {
        assert!(CORE_TOOLS.contains(&DISCOVER_SKILLS));
        assert!(!is_meta(DISCOVER_SKILLS));
    }

    #[test]
    fn a_name_word_counts_more_than_a_description_word() {
        let items = [
            ("mail_send", "Send a letter."),
            ("notes", "Keep a note of mail."),
            ("clock", "The time."),
        ];
        assert_eq!(rank("mail", items), vec![0, 1]);
        assert_eq!(rank("", items), vec![0, 1, 2]);
        assert_eq!(rank("ma", items), vec![0]);
        assert_eq!(rank("zebra", items), Vec::<usize>::new());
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
