//! The catalog kernel (ADR `tools-behind-a-catalog`).
//!
//! Each model call sends the core tools and three meta tools. The other
//! tools wait in a catalog. The model finds one with `discover_tools`,
//! reads it with `describe_tool`, and calls it with `execute_tool`.
//!
//! A model lens rewrites what the provider sees. Three verdicts decide it:
//!
//! - [`hides`]: the lens removes a tool from the tool list.
//! - [`unwraps`]: the lens turns an `execute_tool` call into a call of the
//!   inner tool, before the engine reads it.
//! - [`peels`]: the lens first removes one extra wrapper from such a call.
//!
//! Skills wait in a catalog too (ADR `skills-behind-a-catalog`). The skill
//! lens keeps a core skill in the skill listing of the system prompt, as
//! [`lists_skill`] decides. The model finds each other skill with
//! `discover_skills` and reads it with `load_skill`.
//!
//! `formal/verus/src/catalog.rs` proves that a hidden tool is always a
//! catalog tool, and never a core or meta tool. It also proves that an
//! unwrap reaches only an offered tool that the lens hides, in the exact
//! form. It proves that a peel never changes the tool that the call names.
//! It proves that [`page`] lists each match once, in order. It
//! proves that [`fused`] keeps each match of the words or the meaning, and
//! puts each tool whose name holds every query word first. Each body
//! between the mirror markers matches the proof. `verus_mirror` fails when
//! they drift.
//!
//! A discover call ranks by the words and by the meaning (ADR
//! `catalogs-search-by-meaning`). [`rank`] matches the words. The mirror of
//! AletheiaDB gives the closest items by meaning. [`fuse`] joins the two
//! lists with the score of [`fused`].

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

/// Whether the lens removes one extra wrapper from an `execute_tool` call.
///
/// A model can wrap a call twice. The arguments of the call then have the
/// form `{name, arguments}` again.
///
/// - `exact`: the input has the exact form, as for [`unwraps`].
/// - `inner_exact`: its arguments have the exact form too.
/// - `wrapper`: the outer name is `execute_tool`. That call has no other
///   meaning, because `execute_tool` is not a catalog tool.
/// - `same`: the two names are the same.
/// - `closed`: the schema of the tool does not take the form
///   `{name, arguments}`. So the form is not an input of the tool.
#[must_use]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "each bool is one fact of the verdict, as the Verus proof states it"
)]
pub const fn peels(
    exact: bool,
    inner_exact: bool,
    wrapper: bool,
    same: bool,
    closed: bool,
) -> bool {
    // mirror-begin peels
    exact && inner_exact && (wrapper || (same && closed))
    // mirror-end peels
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

/// The most matches by meaning that one discover call joins.
///
/// An embedder gives a score above zero to most pairs of texts. So the meaning adds
/// only its closest items, and a query still matches a few items, not the
/// whole catalog.
pub const MEANING_HITS: usize = 10;

/// The most items that [`fused`] scores apart. Each score then fits a
/// `u64`. A catalog past it scores its later items as its last one.
pub const MAX_FUSED: u64 = 0xFFFF_FFFF;

/// Whether `name` holds each word of `query`, and the query has a word.
///
/// Such an item comes before each other match (ADR
/// `catalogs-search-by-meaning`). So a model that asks for a tool by its
/// name gets that tool first.
#[must_use]
pub fn named(query: &str, name: &str) -> bool {
    let words = words(query);
    let name = name.to_lowercase();
    !words.is_empty() && words.iter().all(|word| name.contains(word.as_str()))
}

/// The score of one item of [`fuse`], higher first.
///
/// `total` counts the items, at most [`MAX_FUSED`]. `word_at` is the
/// place of the item in the word ranking, when `in_words`. `meaning_at` is
/// its place in the meaning ranking, when `in_meaning`. Each list gives
/// its first item `total + 1` and each later item one less, down to one.
/// So an item in both lists beats an item in one list at the same place.
/// An item that is `named` gets `2 * total + 3` more, so it beats each
/// item that is not. An item in neither list and not named scores zero,
/// and the discover call leaves it out. `formal/verus/src/catalog.rs`
/// proves it.
#[must_use]
pub const fn fused(
    total: u64,
    in_words: bool,
    word_at: u64,
    in_meaning: bool,
    meaning_at: u64,
    named: bool,
) -> u64 {
    // mirror-begin fused
    let words = if in_words {
        if word_at < total {
            total - word_at + 1
        } else {
            1
        }
    } else {
        0
    };
    let meaning = if in_meaning {
        if meaning_at < total {
            total - meaning_at + 1
        } else {
            1
        }
    } else {
        0
    };
    if named {
        words + meaning + 2 * total + 3
    } else {
        words + meaning
    }
    // mirror-end fused
}

/// The place of each item of `list`, the first place of a repeat.
fn places(list: &[usize]) -> std::collections::BTreeMap<usize, u64> {
    let mut places = std::collections::BTreeMap::new();
    for (at, index) in list.iter().enumerate() {
        places
            .entry(*index)
            .or_insert_with(|| u64::try_from(at).unwrap_or(u64::MAX));
    }
    places
}

/// The positions of `items` that match `query`, best first, by the words
/// and by the meaning.
///
/// `meaning` holds the positions of the items closest to the query by
/// meaning, best first. Only its first [`MEANING_HITS`] positions of an
/// item count. A query with no word, or no meaning, ranks as [`rank`]
/// does. Each match of [`rank`] and each counted match of the meaning comes
/// once. Items with equal scores keep the order of [`rank`], then the order
/// of the meaning.
#[must_use]
pub fn fuse(query: &str, items: &[(&str, &str)], meaning: &[usize]) -> Vec<usize> {
    let by_words = rank(query, items.iter().copied());
    if !has_words(query) {
        return by_words;
    }
    let mut by_meaning: Vec<usize> = Vec::new();
    for index in meaning {
        if by_meaning.len() == MEANING_HITS {
            break;
        }
        if *index < items.len() && !by_meaning.contains(index) {
            by_meaning.push(*index);
        }
    }
    if by_meaning.is_empty() {
        return by_words;
    }
    let total = u64::try_from(items.len())
        .unwrap_or(MAX_FUSED)
        .min(MAX_FUSED);
    let (word_places, meaning_places) = (places(&by_words), places(&by_meaning));
    let mut candidates = by_words;
    candidates.extend(
        by_meaning
            .iter()
            .filter(|index| !word_places.contains_key(index)),
    );
    let mut scored: Vec<(u64, usize)> = candidates
        .into_iter()
        .map(|index| {
            let word_at = word_places.get(&index).copied();
            let meaning_at = meaning_places.get(&index).copied();
            let name = items.get(index).map_or("", |(name, _)| *name);
            let score = fused(
                total,
                word_at.is_some(),
                word_at.unwrap_or(0),
                meaning_at.is_some(),
                meaning_at.unwrap_or(0),
                named(query, name),
            );
            (score, index)
        })
        .collect();
    // A stable sort keeps the order of the candidates between equal scores.
    scored.sort_by_key(|scored| std::cmp::Reverse(scored.0));
    scored.into_iter().map(|(_, index)| index).collect()
}

/// How the model wrapped a call that the lens unwrapped. The mark of the
/// call id keeps it, so the history can show the call as the model sent it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrapping {
    /// `execute_tool {name: X, arguments: {..}}`.
    Once,
    /// `execute_tool {name: execute_tool, arguments: {name: X, arguments: {..}}}`.
    Twice,
    /// `execute_tool {name: X, arguments: {name: X, arguments: {..}}}`.
    Repeated,
}

impl Wrapping {
    /// Each wrapping.
    pub const ALL: [Self; 3] = [Self::Once, Self::Twice, Self::Repeated];

    /// The mark at the end of the id of the unwrapped call. The lens adds
    /// it when it unwraps a call. The lens removes it before the provider
    /// reads the id. It uses only the characters of a provider id. No mark
    /// is the end of another one, so an id gives one wrapping.
    #[must_use]
    pub const fn mark(self) -> &'static str {
        match self {
            Self::Once => "_via_execute_tool",
            Self::Twice => "_via_execute_tool_twice",
            Self::Repeated => "_via_execute_tool_repeated",
        }
    }
}

/// `id` with the mark of `wrapping`.
#[must_use]
pub fn marked(id: &str, wrapping: Wrapping) -> String {
    format!("{id}{}", wrapping.mark())
}

/// The id of the model and the wrapping, when `id` has a mark of
/// [`Wrapping`], else `None`.
#[must_use]
pub fn unmarked(id: &str) -> Option<(&str, Wrapping)> {
    Wrapping::ALL.into_iter().find_map(|wrapping| {
        id.strip_suffix(wrapping.mark())
            .filter(|model| !model.is_empty())
            .map(|model| (model, wrapping))
    })
}

/// The mark at the end of the id of a `discover_tools` or `describe_tool`
/// call to which the lens added [`IN_TOOL_LIST`]. The lens removes the mark
/// and the key before the provider reads the call.
pub const NOTED_MARK: &str = "_with_tool_list";

/// The input key that the lens adds to a noted call.
///
/// It holds the names of the catalog tools that the request also shows in
/// the tool list. So the meta tool tells the model to call each one by its
/// own name.
pub const IN_TOOL_LIST: &str = "in_tool_list";

/// `id` with [`NOTED_MARK`].
#[must_use]
pub fn noted(id: &str) -> String {
    format!("{id}{NOTED_MARK}")
}

/// The id of the model when `id` has [`NOTED_MARK`], else `None`.
#[must_use]
pub fn unnoted(id: &str) -> Option<&str> {
    id.strip_suffix(NOTED_MARK)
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
    fn a_peel_needs_two_exact_layers() {
        assert!(peels(true, true, true, false, false));
        assert!(peels(true, true, false, true, true));
        assert!(!peels(false, true, true, true, true));
        assert!(!peels(true, false, true, true, true));
    }

    #[test]
    fn a_peel_never_changes_the_named_tool_or_a_real_input() {
        assert!(!peels(true, true, false, false, true));
        assert!(!peels(true, true, false, true, false));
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
        // A stored history holds this mark, so it never changes.
        assert_eq!(
            marked("toolu_1", Wrapping::Once),
            "toolu_1_via_execute_tool"
        );
        assert_eq!(unmarked("toolu_1"), None);
        for wrapping in Wrapping::ALL {
            assert_eq!(
                unmarked(&marked("toolu_1", wrapping)),
                Some(("toolu_1", wrapping))
            );
            assert_eq!(unmarked(wrapping.mark()), None);
            assert!(is_tool_name(wrapping.mark()));
        }
    }

    #[test]
    fn a_note_goes_on_and_comes_off_and_is_not_an_unwrap() {
        assert_eq!(noted("toolu_1"), "toolu_1_with_tool_list");
        assert_eq!(unnoted(&noted("toolu_1")), Some("toolu_1"));
        assert_eq!(unnoted("toolu_1"), None);
        assert_eq!(unnoted(NOTED_MARK), None);
        assert_eq!(unnoted(&marked("toolu_1", Wrapping::Once)), None);
        assert_eq!(unmarked(&noted("toolu_1")), None);
        assert!(is_tool_name(NOTED_MARK));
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
        fn a_mark_round_trips(id in "[A-Za-z0-9_-]{1,40}", which in 0usize..3) {
            let wrapping = Wrapping::ALL[which];
            let mark = marked(&id, wrapping);
            prop_assert_eq!(unmarked(&mark), Some((id.as_str(), wrapping)));
        }
    }

    const ITEMS: [(&str, &str); 4] = [
        ("gmail_send", "Send a message from the mailbox."),
        ("calendar_list", "List the events of a day."),
        ("web_fetch", "Read a page of the web."),
        ("send_sms", "Text a phone."),
    ];

    #[test]
    fn the_meaning_adds_a_tool_that_no_word_matches() {
        // "email" is in no name and no description: the words find nothing.
        assert_eq!(
            rank("email someone", ITEMS.iter().copied()),
            Vec::<usize>::new()
        );
        assert_eq!(fuse("email someone", &ITEMS, &[0, 3]), vec![0, 3]);
    }

    #[test]
    fn a_named_tool_comes_before_a_closer_meaning() {
        // The meaning puts `gmail_send` first, but `send_sms` holds the
        // word in its name, and so does `gmail_send`. Both named, so the
        // one in both lists wins. A tool that is not named comes after.
        assert_eq!(fuse("send", &ITEMS, &[2, 0]), vec![0, 3, 2]);
        assert_eq!(fuse("sms", &ITEMS, &[0, 1, 3]), vec![3, 0, 1]);
    }

    #[test]
    fn with_no_word_or_no_meaning_the_words_rank_alone() {
        let all = rank("", ITEMS.iter().copied());
        assert_eq!(fuse("", &ITEMS, &[3, 2]), all);
        assert_eq!(
            fuse("send", &ITEMS, &[]),
            rank("send", ITEMS.iter().copied())
        );
        // A position past the items is not an item.
        assert_eq!(
            fuse("send", &ITEMS, &[9]),
            rank("send", ITEMS.iter().copied())
        );
    }

    #[test]
    fn only_the_first_meaning_hits_count() {
        let many: Vec<(String, String)> = (0..30)
            .map(|n| (format!("tool_{n}"), format!("does thing {n}")))
            .collect();
        let items: Vec<(&str, &str)> = many
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str()))
            .collect();
        let meaning: Vec<usize> = (0..30).rev().collect();
        let found = fuse("zzz", &items, &meaning);
        assert_eq!(found.len(), MEANING_HITS);
        assert_eq!(found[0], 29);
    }

    #[test]
    fn a_name_holds_each_word() {
        assert!(named("gmail send", "gmail_send"));
        assert!(named("GMAIL", "gmail_send"));
        assert!(!named("gmail sms", "gmail_send"));
        assert!(!named("", "gmail_send"));
    }

    #[test]
    fn the_fused_score_rewards_both_lists_and_the_name() {
        assert_eq!(fused(10, false, 0, false, 0, false), 0);
        assert_eq!(fused(10, true, 0, false, 0, false), 11);
        assert_eq!(fused(10, true, 0, true, 0, false), 22);
        assert_eq!(fused(10, true, 9, false, 0, false), 2);
        assert_eq!(fused(10, true, 20, false, 0, false), 1);
        assert_eq!(fused(10, true, 9, false, 0, true), 25);
        assert_eq!(fused(MAX_FUSED, true, 0, true, 0, true), 4 * MAX_FUSED + 5);
    }

    fn rankings() -> impl Strategy<Value = (Vec<(String, String)>, String, Vec<usize>)> {
        (
            prop::collection::vec(("[a-c_]{1,6}", "[a-c ]{0,12}"), 0..8),
            "[a-c ]{0,6}",
            prop::collection::vec(0usize..10, 0..14),
        )
    }

    proptest! {
        #[test]
        fn a_fused_score_is_above_zero_only_for_a_match(
            total in 0u64..1_000,
            in_words: bool,
            word_at in 0u64..2_000,
            in_meaning: bool,
            meaning_at in 0u64..2_000,
            is_named: bool,
        ) {
            let score = fused(total, in_words, word_at, in_meaning, meaning_at, is_named);
            prop_assert_eq!(score > 0, in_words || in_meaning || is_named);
            prop_assert_eq!(score > 2 * total + 2, is_named);
        }

        #[test]
        fn fuse_lists_each_match_once_with_each_named_item_first(
            (owned, query, meaning) in rankings()
        ) {
            let items: Vec<(&str, &str)> = owned
                .iter()
                .map(|(name, text)| (name.as_str(), text.as_str()))
                .collect();
            let found = fuse(&query, &items, &meaning);
            let mut seen = std::collections::BTreeSet::new();
            prop_assert!(found.iter().all(|index| seen.insert(*index)), "no repeat");
            let by_words = rank(&query, items.iter().copied());
            prop_assert!(by_words.iter().all(|index| seen.contains(index)), "each word match");
            if has_words(&query) {
                let mut counted = Vec::new();
                for index in &meaning {
                    if counted.len() < MEANING_HITS
                        && *index < items.len()
                        && !counted.contains(index)
                    {
                        counted.push(*index);
                    }
                }
                prop_assert!(counted.iter().all(|index| seen.contains(index)), "each meaning hit");
                prop_assert_eq!(seen.len(), by_words.len() + counted.iter().filter(|i| !by_words.contains(i)).count());
                let first_unnamed = found
                    .iter()
                    .position(|index| !named(&query, items[*index].0))
                    .unwrap_or(found.len());
                prop_assert!(
                    found[first_unnamed..].iter().all(|index| !named(&query, items[*index].0)),
                    "each named item comes first"
                );
            } else {
                prop_assert_eq!(found, by_words);
            }
        }
    }
}
