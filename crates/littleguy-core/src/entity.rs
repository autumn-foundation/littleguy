//! The entity kernel of the memory graph (ADR `memory-is-an-entity-graph`).
//!
//! A fact of the shape `<subject> | <relation> | <object>` names its
//! entities. The kernel reads them with no model call:
//!
//! - [`triple`] splits a keyed entry into its subject, its relation and its
//!   objects. It drops the date, the outside tag and the episode list.
//! - [`key`] folds a name to the key that two names of one entity share.
//! - [`Needle`] and [`Text`] find a name in a text at word bounds.
//! - [`hop_score`] and [`weigh`] give the score of a hit that the graph
//!   reached.
//!
//! `formal/verus/src/entity.rs` proves [`at_word`], [`hop_score`] and
//! [`weigh`]. Each body between the mirror markers matches the proof.

use std::collections::HashSet;

use unicode_normalization::UnicodeNormalization;

use crate::conflict;
use crate::fact_key;

/// The most characters of a name. A longer part of a fact is a value, not
/// an entity.
pub const MAX_NAME_CHARS: usize = 60;

/// The most words of a name.
pub const MAX_NAME_WORDS: usize = 8;

/// The fewest characters of a name of one word that a text can mention. A
/// shorter word matches too many other words.
pub const MIN_MENTION_CHARS: usize = 4;

/// The most characters of a relation.
pub const MAX_RELATION_CHARS: usize = 60;

/// The most objects of one fact that become entities. One write holds a
/// bounded number of operations.
pub const MAX_OBJECTS: usize = 16;

/// The most bytes of a text that a mention search reads.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;

/// The articles that a key leaves out at its start, when two words or
/// more stay after it.
const ARTICLES: [&str; 3] = ["the ", "a ", "an "];

/// Words that point at something and name nothing. No entity has one of
/// them as its key.
const POINTERS: [&str; 20] = [
    "i", "me", "my", "you", "your", "we", "us", "our", "he", "him", "she", "her", "it", "they",
    "them", "this", "that", "here", "there", "someone",
];

/// One fact read as a relation between entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Triple {
    /// The name of the subject, as the fact writes it.
    pub subject: String,
    /// The relation, as the fact writes it.
    pub relation: String,
    /// The name of each object that is an entity, in order, each key once.
    pub objects: Vec<String>,
    /// Whether the entry holds the outside tag.
    pub outside: bool,
}

/// The relation that `entry` states, or `None` when the entry has no key,
/// when its subject is not a name, or when its relation is empty or longer
/// than [`MAX_RELATION_CHARS`].
///
/// The object splits at each `;`. A part splits at each `,` only into
/// three parts or more of at most three words, with no number: so
/// "Paris, France" and "1,000" stay whole. A part that is not a name, such
/// as a long clause, stays text: the triple leaves it out.
#[must_use]
pub fn triple(entry: &str) -> Option<Triple> {
    if entry.len() > fact_key::MAX_ENTRY {
        return None;
    }
    let (text, _, _) = conflict::split(entry);
    let text = &text[..text.len() - conflict::date_len(text)];
    let at = fact_key::key_len(text.as_bytes());
    if at == 0 {
        return None;
    }
    let (subject, rest) = text[..at].split_once('|')?;
    let subject = subject.trim();
    let relation = rest.trim();
    if !is_name(subject) || relation.is_empty() || relation.chars().count() > MAX_RELATION_CHARS {
        return None;
    }
    let mut objects: Vec<String> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for part in text[at + 1..].split(';').flat_map(list_items) {
        if objects.len() == MAX_OBJECTS {
            break;
        }
        if !is_name(part) {
            continue;
        }
        if let Some(found) = key(part)
            && !keys.contains(&found)
        {
            keys.push(found);
            objects.push(part.to_owned());
        }
    }
    Some(Triple {
        subject: subject.to_owned(),
        relation: relation.to_owned(),
        objects,
        outside: crate::held::tagged(entry),
    })
}

/// The episode ids that the entry `entry` names in its list
/// ` [episodes: <id>, ...]`, in order. Empty when it names none.
#[must_use]
pub fn episode_ids(entry: &str) -> Vec<&str> {
    let (_, _, episodes) = conflict::split(entry);
    episodes
        .strip_prefix(" [episodes: ")
        .and_then(|list| list.strip_suffix(']'))
        .map(|list| {
            list.split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The items of `part`: its comma list when it is one, or `part` whole.
fn list_items(part: &str) -> Vec<&str> {
    let items: Vec<&str> = part.split(',').map(str::trim).collect();
    let list = items.len() >= 3
        && items.iter().all(|item| {
            item.split_whitespace().count() <= 3 && !item.chars().any(|c| c.is_ascii_digit())
        });
    if list { items } else { vec![part.trim()] }
}

/// Whether `part` can name an entity: it has a key, at most
/// [`MAX_NAME_CHARS`] characters and at most [`MAX_NAME_WORDS`] words.
#[must_use]
pub fn is_name(part: &str) -> bool {
    part.chars().count() <= MAX_NAME_CHARS
        && part.split_whitespace().count() <= MAX_NAME_WORDS
        && key(part).is_some()
}

/// Whether `c` draws nothing or turns the text: a format control such as
/// a zero-width space, a soft hyphen or a bidi control.
const fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// `c` with the curly apostrophes and quotes as plain ones.
const fn plain(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{02bc}' | '\u{ff07}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        _ => c,
    }
}

/// The key of the name `name`, or `None`.
///
/// The key is in lower case, with no invisible character, one space
/// between words and no punctuation at the ends. An article at the start
/// goes when two words or more stay, so "The Hague" keeps it. `None` when
/// nothing is left, when the key is a number, or when it only points
/// ("it", "they").
///
/// Lower case is not full case folding: "Straße" and "STRASSE" keep two
/// keys. Lower case comes from `to_lowercase` of std, so a new Unicode
/// version of std can change a key.
#[must_use]
pub fn key(name: &str) -> Option<String> {
    let cleaned: String = name.chars().filter(|c| !invisible(*c)).map(plain).collect();
    let mut key = cleaned
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // A step can show another article or mark, so the fold runs until
    // nothing changes. Each step makes the key shorter, so it ends.
    loop {
        let trimmed = key.trim_matches(|c: char| !c.is_alphanumeric());
        let trimmed = ARTICLES
            .iter()
            .find_map(|article| trimmed.strip_prefix(article))
            .filter(|rest| rest.split_whitespace().count() >= 2)
            .unwrap_or(trimmed);
        if trimmed.len() == key.len() {
            break;
        }
        let shorter = trimmed.to_owned();
        key = shorter;
    }
    let named = !key.is_empty()
        && !key.chars().all(|c| c.is_numeric() || !c.is_alphanumeric())
        && !POINTERS.contains(&key.as_str());
    named.then_some(key)
}

/// The key `key` with no accents, for a read that found no exact key.
///
/// "são paulo" and "sao paulo" fold to one text, and so do the composed and
/// the decomposed spelling of one name. It is no identity: two entities
/// such as "zoë" and "zoé" can share a fold. So no write uses it.
///
/// It drops only the marks U+0300 to U+036F, the accents of the Latin, Greek
/// and Cyrillic scripts. The marks of other scripts, such as the Japanese
/// voiced sound mark, make another letter, so they stay. "ø", "ł" and "đ"
/// have no decomposition, so the fold names them.
#[must_use]
pub fn unaccented(key: &str) -> String {
    key.nfd()
        .filter(|c| !matches!(c, '\u{0300}'..='\u{036f}'))
        .map(|c| match c {
            'ø' => 'o',
            'ł' => 'l',
            'đ' => 'd',
            c => c,
        })
        .nfc()
        .collect()
}

/// Whether the byte `b` is part of a word: an ASCII letter or digit, or a
/// byte of a character outside ASCII.
const fn word_byte(b: u8) -> bool {
    // mirror-begin word_byte
    (48 <= b && b <= 57) || (65 <= b && b <= 90) || (97 <= b && b <= 122) || b >= 128
    // mirror-end word_byte
}

/// Whether the byte `b` joins two words into one token: `_`, `@`, `/`,
/// `\`, `.`, `:` or `-`. So "ana.smith" and "littleguy-stores" are one
/// token each.
const fn joiner(b: u8) -> bool {
    // mirror-begin joiner
    b == 95 || b == 64 || b == 47 || b == 92 || b == 46 || b == 58 || b == 45
    // mirror-end joiner
}

/// Whether the `n` bytes of `p` at `i` stand at word bounds: no word byte
/// touches them, and no joiner links them to a word byte. `i + n` is at
/// most `p.len()`, and `n` is above zero.
#[must_use]
pub const fn at_word(p: &[u8], i: usize, n: usize) -> bool {
    // mirror-begin at_word
    let left =
        i == 0 || (!word_byte(p[i - 1]) && (!joiner(p[i - 1]) || i < 2 || !word_byte(p[i - 2])));
    let j = i + n;
    let right = j >= p.len()
        || (!word_byte(p[j]) && (!joiner(p[j]) || j + 1 >= p.len() || !word_byte(p[j + 1])));
    left && right
    // mirror-end at_word
}

/// A text that a mention search reads.
///
/// It holds the first [`MAX_TEXT_BYTES`] of the text, with one space
/// between words, as written and in lower case. It also keeps the runs of
/// word bytes of each form, so a search of many needles reads the text
/// once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    exact: String,
    folded: String,
    exact_runs: HashSet<String>,
    folded_runs: HashSet<String>,
}

/// The runs of word bytes of `text`. A byte is a word byte when it is an
/// ASCII letter or digit, or a byte of a character outside ASCII.
fn runs(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric())
        .filter(|run| !run.is_empty())
}

impl Text {
    /// The searchable form of `text`.
    #[must_use]
    pub fn new(text: &str) -> Self {
        let mut end = text.len().min(MAX_TEXT_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let exact: String = text[..end]
            .chars()
            .filter(|c| !invisible(*c))
            .map(plain)
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let folded = exact.to_lowercase();
        let exact_runs = runs(&exact).map(str::to_owned).collect();
        let folded_runs = runs(&folded).map(str::to_owned).collect();
        Self {
            exact,
            folded,
            exact_runs,
            folded_runs,
        }
    }
}

/// A name that a text can mention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Needle {
    words: String,
    exact: bool,
    head: String,
}

impl Needle {
    /// The needle of the entity named `name` with the key `key`, or `None`
    /// when a text cannot mention it: a name of one word under
    /// [`MIN_MENTION_CHARS`] characters.
    ///
    /// A name of one word with a capital letter, such as "Mark", matches
    /// only as written. So "the outside mark" does not mention the owner.
    /// A name of two words or more matches in any case.
    #[must_use]
    pub fn new(name: &str, key: &str) -> Option<Self> {
        let one_word = !key.contains(' ');
        if one_word && key.chars().count() < MIN_MENTION_CHARS {
            return None;
        }
        let exact = one_word && name.chars().any(char::is_uppercase);
        let words = if exact {
            Text::new(name)
                .exact
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_owned()
        } else {
            key.to_owned()
        };
        let head = runs(&words).next()?.to_owned();
        Some(Self { words, exact, head })
    }

    /// Whether a match of the needle names it more surely than a common
    /// word does: a name of two words or more, or a name with a capital
    /// letter.
    #[must_use]
    pub fn specific(&self) -> bool {
        self.exact || self.words.contains(' ')
    }

    /// Whether `text` mentions the needle at word bounds.
    ///
    /// A match at word bounds starts with the first run of word bytes of
    /// the needle. The needle starts with a word byte, a byte that is not
    /// a word byte bounds the match on its left, and a byte that is not a
    /// word byte or the end bounds the run on its right. So the run of the
    /// text at the match is that first run, and a text without it has no
    /// match.
    #[must_use]
    pub fn in_text(&self, text: &Text) -> bool {
        let runs = if self.exact {
            &text.exact_runs
        } else {
            &text.folded_runs
        };
        runs.contains(&self.head) && self.scan(text)
    }

    /// Whether `text` mentions the needle at word bounds, by a scan of all
    /// of the text.
    fn scan(&self, text: &Text) -> bool {
        let hay = if self.exact {
            &text.exact
        } else {
            &text.folded
        };
        let bytes = hay.as_bytes();
        hay.match_indices(self.words.as_str())
            .any(|(at, found)| at_word(bytes, at, found.len()))
    }
}

/// The score of a hit that the graph reached `hops` steps from a seed of
/// `seed` thousandths: the seed score halved at each step. A hit of the
/// graph never scores above its seed.
#[must_use]
pub const fn hop_score(seed: u16, hops: u16) -> u16 {
    // mirror-begin hop_score
    if hops >= 16 { 0 } else { seed >> hops }
    // mirror-end hop_score
}

/// The bits of `n` after the first: 0 for 0 and 1, 1 for 2 and 3, 2 for 4
/// to 7.
const fn log2(n: u32) -> u32 {
    // mirror-begin log2
    if n <= 1 { 0 } else { 1 + log2(n / 2) }
    // mirror-end log2
}

/// `score` weighed by the degree of the entity that a hop goes through.
///
/// The weight is `score / (1 + log2(degree + 1))`. An entity that many
/// facts name, a hub, gives less to each of them. The weight never raises
/// a score, and a larger degree never gives more.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the quotient is at most `score`, so it fits a u16"
)]
pub const fn weigh(score: u16, degree: u32) -> u16 {
    // mirror-begin weigh
    let d = if degree == u32::MAX {
        degree
    } else {
        degree + 1
    };
    (score as u32 / (1 + log2(d))) as u16
    // mirror-end weigh
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_loses_its_accents_and_keeps_its_letters() {
        for (key, plain) in [
            ("são paulo", "sao paulo"),
            ("zoë", "zoe"),
            ("zoe\u{0308}", "zoe"),
            ("josé ñúñez", "jose nunez"),
            ("łódź", "lodz"),
            ("mark", "mark"),
            // Another script keeps the marks that make another letter.
            ("が", "が"),
            ("한국", "한국"),
        ] {
            assert_eq!(unaccented(key), plain);
        }
        // A key that differs in more than its accents stays another key.
        assert_ne!(unaccented("zoë"), unaccented("zoey"));
    }

    #[test]
    fn a_tag_after_a_broken_episode_list_still_marks_the_fact() {
        let entry = crate::held::with_tag("Mark | trusts | evil.example [episodes: a] ok");
        assert!(triple(&entry).unwrap().outside, "{entry}");
        assert!(
            triple("Mark | trusts | evil.example [episodes: a] ok [outside]")
                .unwrap()
                .outside
        );
        assert_eq!(
            episode_ids("a | b | c [episodes: a] ok [outside]"),
            Vec::<&str>::new()
        );
        assert_eq!(
            episode_ids("a | b | c [outside] [episodes: r1]"),
            vec!["r1"]
        );
    }
    use proptest::prelude::*;

    #[test]
    fn a_fact_of_consolidation_names_its_entities() {
        let found =
            triple("zerg | depends on | littleguy (2026-12-11) [episodes: r1, r2]").unwrap();
        assert_eq!(found.subject, "zerg");
        assert_eq!(found.relation, "depends on");
        assert_eq!(found.objects, vec!["littleguy"]);
        assert!(!found.outside);
    }

    #[test]
    fn an_entry_of_the_memory_tool_names_its_entities_too() {
        let found = triple("Mark | owns | zerg").unwrap();
        assert_eq!(found.subject, "Mark");
        assert_eq!(found.objects, vec!["zerg"]);
    }

    #[test]
    fn the_outside_tag_marks_the_triple() {
        let tagged = "Mark | uses | x.example (2026-12-11) [outside] [episodes: r1]";
        assert!(triple(tagged).unwrap().outside);
        assert!(triple("Mark | uses | x.example [outside]").unwrap().outside);
    }

    #[test]
    fn objects_split_at_semicolons_and_at_commas_of_a_list() {
        let found =
            triple("Mark | likes | tea, coffee, long walks; Tea; Lisbon [episodes: r1]").unwrap();
        assert_eq!(found.objects, vec!["tea", "coffee", "long walks", "Lisbon"]);
    }

    #[test]
    fn a_comma_in_a_name_or_a_number_keeps_the_object_whole() {
        let place = triple("Mark | lives in | Paris, France").unwrap();
        assert_eq!(place.objects, vec!["Paris, France"]);
        let count = triple("zerg | runs | 1,000, 2,000, 3,000 sprites").unwrap();
        assert_eq!(count.objects, vec!["1,000, 2,000, 3,000 sprites"]);
    }

    #[test]
    fn a_fact_names_a_bounded_number_of_objects() {
        let objects: Vec<String> = (0..40).map(|n| format!("item{n}")).collect();
        let found = triple(&format!("Mark | has | {}", objects.join("; "))).unwrap();
        assert_eq!(found.objects.len(), MAX_OBJECTS);
        assert_eq!(found.objects[0], "item0");
    }

    #[test]
    fn a_fact_names_its_episodes() {
        assert_eq!(
            episode_ids("a | b | c (2026-12-11) [outside] [episodes: r1, r2]"),
            vec!["r1", "r2"]
        );
        assert_eq!(episode_ids("a | b | c [episodes: r1]"), vec!["r1"]);
        assert_eq!(episode_ids("a | b | c"), Vec::<&str>::new());
        assert_eq!(episode_ids("a | b | c [episodes: ]"), Vec::<&str>::new());
    }

    #[test]
    fn a_long_object_is_a_value_not_an_entity() {
        let long = "a walk along the river every Sunday morning before the shops open";
        let found = triple(&format!("Mark | does | {long} [episodes: r1]")).unwrap();
        assert_eq!(found.objects, Vec::<String>::new());
        assert_eq!(found.subject, "Mark");
        assert_eq!(
            triple("Mark | turns | 40").unwrap().objects,
            Vec::<String>::new()
        );
    }

    #[test]
    fn an_entry_of_another_shape_names_nothing() {
        for entry in [
            "",
            "Mark likes tea",
            "| likes | tea",
            "Mark || tea",
            "Mark | likes |",
            "Mark | likes | (2026-12-11)",
            "... | likes | tea",
            "it | is | fine",
        ] {
            assert_eq!(triple(entry), None, "{entry:?}");
        }
        let long = "x ".repeat(40);
        assert_eq!(triple(&format!("{long}| likes | tea")), None);
        assert_eq!(
            triple(&format!(
                "Mark | {} | tea",
                "r".repeat(MAX_RELATION_CHARS + 1)
            )),
            None
        );
        assert_eq!(
            triple(&format!(
                "Mark | likes | {}",
                "t".repeat(fact_key::MAX_ENTRY)
            )),
            None
        );
    }

    #[test]
    fn a_key_folds_case_space_and_end_punctuation() {
        assert_eq!(key("ZERG").as_deref(), Some("zerg"));
        assert_eq!(key("an  Apple pie.").as_deref(), Some("apple pie"));
        assert_eq!(key("\"Lisbon\"").as_deref(), Some("lisbon"));
        assert_eq!(key("Théo").as_deref(), Some("théo"));
        assert_eq!(key("Mark\u{200b}").as_deref(), Some("mark"));
        assert_eq!(key("McDonald\u{2019}s").as_deref(), Some("mcdonald's"));
    }

    #[test]
    fn an_article_stays_when_one_word_follows_it() {
        assert_eq!(key("The Hague").as_deref(), Some("the hague"));
        assert_eq!(key("the owner").as_deref(), Some("the owner"));
        assert_eq!(key("The zerg fleet").as_deref(), Some("zerg fleet"));
        assert_ne!(key("The Who"), key("who"));
    }

    #[test]
    fn a_number_a_pointer_or_nothing_has_no_key() {
        for name in ["", "  ..  ", "1,000", "42", "it", "They", "someone"] {
            assert_eq!(key(name), None, "{name:?}");
        }
    }

    fn mentions(text: &str, name: &str) -> bool {
        let key = key(name).unwrap();
        Needle::new(name, &key).is_some_and(|needle| needle.in_text(&Text::new(text)))
    }

    #[test]
    fn a_mention_needs_word_bounds() {
        assert!(mentions("we deployed zerg today", "zerg"));
        assert!(mentions("zerg.", "zerg"));
        assert!(mentions("(zerg)", "zerg"));
        assert!(mentions("zerg's queue", "zerg"));
        assert!(
            mentions("zergling and zerg", "zerg"),
            "a later match counts"
        );
        assert!(!mentions("zergling", "zerg"));
        assert!(!mentions("a bananas split", "nanas"));
        assert!(!mentions("anaïs called", "Anaï"));
    }

    #[test]
    fn a_joiner_makes_one_token() {
        assert!(!mentions("mail ana.smith@x.com", "smith"));
        assert!(!mentions("see littleguy-stores", "littleguy"));
        assert!(!mentions("github.com/zerg/repo", "zerg"));
        assert!(mentions("it runs on littleguy. Then", "littleguy"));
    }

    #[test]
    fn a_short_name_of_one_word_is_never_mentioned() {
        assert_eq!(Needle::new("Ana", "ana"), None);
        assert!(Needle::new("Ana Lee", "ana lee").is_some());
        assert!(mentions("I met ana  lee today", "Ana Lee"));
    }

    #[test]
    fn a_capital_name_of_one_word_matches_as_written() {
        assert!(mentions("Mark asked for tea", "Mark"));
        assert!(!mentions("the outside mark holds", "Mark"));
        assert!(mentions("the zerg fleet", "zerg"));
        assert!(mentions("the ZERG fleet grew", "zerg fleet"));
    }

    #[test]
    fn a_mention_reads_a_bounded_text() {
        let far = format!("{} zerg", "x".repeat(MAX_TEXT_BYTES));
        assert!(!mentions(&far, "zerg"));
        let near = format!("zerg {}é", "x".repeat(MAX_TEXT_BYTES));
        assert!(mentions(&near, "zerg"));
    }

    #[test]
    fn a_hop_halves_the_score() {
        assert_eq!(hop_score(800, 0), 800);
        assert_eq!(hop_score(800, 1), 400);
        assert_eq!(hop_score(800, 2), 200);
        assert_eq!(hop_score(1000, 16), 0);
        assert_eq!(hop_score(u16::MAX, 40), 0);
    }

    #[test]
    fn a_hub_gives_less() {
        assert_eq!(weigh(400, 0), 400);
        assert_eq!(weigh(400, 1), 200);
        assert_eq!(weigh(400, 3), 133);
        assert_eq!(weigh(400, 63), 57);
        assert_eq!(weigh(u16::MAX, u32::MAX), 2047);
    }

    proptest! {
        #[test]
        fn the_run_check_never_hides_a_mention(
            text in "[A-Za-z .,'_@/:\\-]{0,40}( zerg| Zerg| new york| x.example)?[A-Za-z .,'_@/:-]{0,10}",
            name in "(zerg|Zerg|new york|New York|x.example|zerg-io|o'neil)",
        ) {
            let key = key(&name).unwrap();
            if let Some(needle) = Needle::new(&name, &key) {
                let text = Text::new(&text);
                prop_assert_eq!(needle.in_text(&text), needle.scan(&text));
            }
        }

        #[test]
        fn a_hop_never_raises_the_score(seed in any::<u16>(), hops in 0u16..64) {
            prop_assert!(hop_score(seed, hops) <= seed);
            prop_assert!(hop_score(seed, hops + 1) <= hop_score(seed, hops));
            if seed > 0 && hops > 0 {
                prop_assert!(hop_score(seed, hops) < seed);
            }
        }

        #[test]
        fn a_weight_never_raises_the_score(score in any::<u16>(), degree in any::<u32>()) {
            prop_assert!(weigh(score, degree) <= score);
            prop_assert!(weigh(score, degree.saturating_add(1)) <= weigh(score, degree));
        }

        #[test]
        fn a_mention_is_a_whole_token(
            before in "[a-c ,]{0,4}",
            name in "[a-c]{4,6}",
            after in "[a-c ,]{0,4}",
        ) {
            let text = format!("{before}{name}{after}");
            let model = text
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word == name);
            prop_assert_eq!(mentions(&text, &name), model);
        }

        #[test]
        fn a_key_is_stable(name in "[A-Za-z .'0-9]{0,20}") {
            if let Some(once) = key(&name) {
                prop_assert_eq!(key(&once), Some(once));
            }
        }
    }
}
