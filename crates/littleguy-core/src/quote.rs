//! The verbatim quote of a research row (ADR `a-finding-quotes-its-source`).
//!
//! A source run answers with one claim, then one quote from the source on
//! lines that start with `> `. The quote must occur in what the run read.
//! The check is a copy check only. It says that the source holds the
//! words. It never says that the words support the claim: a judge checks
//! that apart, because a verbatim quote often supports only part of a
//! claim (arXiv 2609.15964).

/// The words that a source run writes when the source does not answer.
pub const NOT_IN_SOURCE: &str = "not in the source";

/// The most characters of a quote. The engine keeps 512 bytes of a row,
/// so a claim and a quote of this size fit.
pub const MAX_QUOTE_CHARS: usize = 240;

/// The most bytes of a whole answer, claim and quote together.
///
/// The engine keeps 512 bytes of a row. A longer answer reaches the store cut, so the
/// judge would grade other words than the ones that passed this check.
pub const MAX_ANSWER_BYTES: usize = 512;

/// The fewest words of a quote. A shorter quote occurs in almost any text,
/// so it proves no copy.
pub const MIN_QUOTE_WORDS: usize = 3;

/// One answer of a source run, split into its claim and its quote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quoted {
    /// The answer without its quote lines, trimmed.
    pub claim: String,
    /// The quote: the text of each `> ` line, joined by a space. `None`
    /// when the answer has no quote line.
    pub quote: Option<String>,
}

/// Splits `answer` into its claim and its quote.
#[must_use]
pub fn split(answer: &str) -> Quoted {
    let mut claim = Vec::new();
    let mut quote = Vec::new();
    for line in answer.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix('>') {
            let rest = rest.trim();
            if !rest.is_empty() {
                quote.push(rest);
            }
        } else {
            claim.push(line);
        }
    }
    let quote = quote.join(" ");
    let quote = unquoted(&quote).trim().to_owned();
    Quoted {
        claim: claim.join("\n").trim().to_owned(),
        quote: (!quote.is_empty()).then_some(quote),
    }
}

/// `text` without one pair of quotation marks around it.
fn unquoted(text: &str) -> &str {
    let text = text.trim();
    for (open, close) in [('"', '"'), ('\u{201c}', '\u{201d}'), ('\'', '\'')] {
        if let Some(inner) = text
            .strip_prefix(open)
            .and_then(|rest| rest.strip_suffix(close))
        {
            return inner;
        }
    }
    text
}

/// `text` folded for the copy check.
///
/// Each typographic quotation mark and dash becomes its plain form, each
/// run of white space becomes one space, and the ends lose their white
/// space. Nothing else changes, so the case and the words must match.
#[must_use]
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        let c = match c {
            '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{2032}' => '\'',
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{2033}' => '"',
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            '\u{a0}' => ' ',
            c => c,
        };
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(c);
    }
    out
}

/// Whether `answer` says that the source does not answer.
#[must_use]
pub fn says_not_in_source(answer: &str) -> bool {
    answer
        .trim()
        .strip_suffix('.')
        .unwrap_or_else(|| answer.trim())
        .trim_end()
        .eq_ignore_ascii_case(NOT_IN_SOURCE)
}

/// Why a quote fails the copy check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The answer has no quote line and does not say "not in the source".
    NoQuote,
    /// The quote has fewer than [`MIN_QUOTE_WORDS`] words.
    TooShort,
    /// The quote has more than [`MAX_QUOTE_CHARS`] characters.
    TooLong,
    /// No text that the run read holds the quote.
    NotInSources,
    /// The whole answer has more than [`MAX_ANSWER_BYTES`] bytes.
    AnswerTooLong,
}

impl Refusal {
    /// The reason, as a scorer gives it.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::NoQuote => "the answer has no `> ` quote line from the source",
            Self::TooShort => "the quote has fewer than 3 words",
            Self::TooLong => "the quote is longer than 240 characters",
            Self::NotInSources => "the quote does not occur in what the run read",
            Self::AnswerTooLong => "the answer is longer than 512 bytes",
        }
    }
}

/// Whether `quote` occurs in one of `sources`, after [`fold`].
#[must_use]
pub fn occurs(quote: &str, sources: &[&str]) -> bool {
    let quote = fold(quote);
    !quote.is_empty() && sources.iter().any(|source| fold(source).contains(&quote))
}

/// `words` as a quote of `message`, folded, when the message holds them. A
/// quote under [`MIN_QUOTE_WORDS`] shows no copy, except when it is the
/// whole message, such as "Too long".
#[must_use]
pub fn said(message: &str, words: &str) -> Option<String> {
    let words = fold(words);
    let long = words.split_whitespace().count() >= MIN_QUOTE_WORDS;
    let whole = !words.is_empty() && words == fold(message);
    ((long || whole) && words.chars().count() <= MAX_QUOTE_CHARS && occurs(&words, &[message]))
        .then_some(words)
}

/// The copy check of one answer against the texts that its run read.
///
/// # Errors
///
/// Returns why the answer fails: an answer over the byte budget, no quote,
/// a quote of the wrong size, or a quote that no source holds.
pub fn check(answer: &str, sources: &[&str]) -> Result<(), Refusal> {
    if answer.trim().len() > MAX_ANSWER_BYTES {
        return Err(Refusal::AnswerTooLong);
    }
    let quoted = split(answer);
    let Some(quote) = quoted.quote else {
        return if says_not_in_source(answer) {
            Ok(())
        } else {
            Err(Refusal::NoQuote)
        };
    };
    if quote.split_whitespace().count() < MIN_QUOTE_WORDS {
        return Err(Refusal::TooShort);
    }
    if quote.chars().count() > MAX_QUOTE_CHARS {
        return Err(Refusal::TooLong);
    }
    if occurs(&quote, sources) {
        Ok(())
    } else {
        Err(Refusal::NotInSources)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const PAGE: &str = "The Kestrel bridge opened in 1932.\n  It carries   two lanes \u{2014} and a \u{201c}footpath\u{201d}.";

    #[test]
    fn an_answer_splits_into_its_claim_and_its_quote() {
        let quoted = split("The bridge opened in 1932.\n> The Kestrel bridge opened in 1932.");
        assert_eq!(quoted.claim, "The bridge opened in 1932.");
        assert_eq!(
            quoted.quote.as_deref(),
            Some("The Kestrel bridge opened in 1932.")
        );
        let wrapped = split("Two lanes.\n> \"It carries two\n> lanes\"");
        assert_eq!(wrapped.quote.as_deref(), Some("It carries two lanes"));
        assert_eq!(split("No quote here.").quote, None);
    }

    #[test]
    fn a_quote_in_the_source_passes_with_other_white_space_and_marks() {
        assert_eq!(
            check(
                "It has two lanes.\n> It carries two lanes - and a \"footpath\".",
                &[PAGE]
            ),
            Ok(())
        );
    }

    #[test]
    fn a_quote_that_occurs_nowhere_fails() {
        assert_eq!(
            check("It has four lanes.\n> It carries four lanes", &[PAGE]),
            Err(Refusal::NotInSources)
        );
        assert_eq!(
            check("It has two lanes.\n> it carries two lanes", &[PAGE]),
            Err(Refusal::NotInSources),
            "the case must match"
        );
    }

    #[test]
    fn not_in_the_source_passes_with_no_quote() {
        assert_eq!(check("Not in the source.", &[PAGE]), Ok(()));
        assert_eq!(check("  not IN THE source  ", &[PAGE]), Ok(()));
        assert_eq!(check("It opened in 1932.", &[PAGE]), Err(Refusal::NoQuote));
        assert_eq!(
            check("It opened in 1931. Not in the source.", &[PAGE]),
            Err(Refusal::NoQuote)
        );
        assert_eq!(
            check("Not in the source; the bridge opened in 1931.", &[PAGE]),
            Err(Refusal::NoQuote)
        );
    }

    #[test]
    fn a_quote_of_the_wrong_size_fails() {
        assert_eq!(
            check("It opened.\n> bridge opened", &[PAGE]),
            Err(Refusal::TooShort)
        );
        let long = "word ".repeat(60);
        assert_eq!(
            check(&format!("Long.\n> {long}"), &[long.as_str()]),
            Err(Refusal::TooLong)
        );
    }

    #[test]
    fn a_claim_and_the_longest_quote_fit_a_row() {
        let claim = "c".repeat(240);
        let quote = "q".repeat(MAX_QUOTE_CHARS);
        assert!(format!("label: {claim}\n> {quote}").len() <= 512);
    }

    proptest! {
        /// Each run of words of a source, as a quote, passes the copy
        /// check, however its white space folds.
        #[test]
        fn each_span_of_a_source_passes(
            words in prop::collection::vec("[A-Za-z0-9]{1,8}", 3..30),
            start in 0usize..10,
            len in 3usize..10,
        ) {
            let source = words.join("  \n ");
            let start = start.min(words.len() - 3);
            let end = (start + len).min(words.len());
            prop_assume!(end - start >= MIN_QUOTE_WORDS);
            let quote = words[start..end].join(" ");
            prop_assume!(quote.chars().count() <= MAX_QUOTE_CHARS);
            let answer = format!("Claim.\n> {quote}");
            prop_assert_eq!(check(&answer, &[source.as_str()]), Ok(()));
        }

        /// Fold is idempotent.
        #[test]
        fn fold_is_idempotent(text in ".{0,80}") {
            let once = fold(&text);
            prop_assert_eq!(fold(&once), once);
        }
    }

    /// A quote within the character bound can still overflow the row in
    /// bytes, so the whole answer has a byte bound too.
    #[test]
    fn a_multibyte_answer_over_the_row_is_refused() {
        let phrase = "\u{6f6e}\u{6c50}\u{5728}\u{4e2d}\u{5348}\u{5230}\u{6765}\u{4e86}";
        let source = vec![phrase; 20].join(" ");
        let quote: String = source.chars().take(MAX_QUOTE_CHARS).collect();
        let quote = quote.trim().to_owned();
        assert!(quote.chars().count() <= MAX_QUOTE_CHARS);
        let answer = format!("The tide comes at noon.\n> {quote}");
        assert!(answer.len() > MAX_ANSWER_BYTES);
        assert_eq!(check(&answer, &[&source]), Err(Refusal::AnswerTooLong));
        let short: String = source.chars().take(60).collect();
        let fits = format!("The tide comes at noon.\n> {}", short.trim());
        assert_eq!(check(&fits, &[&source]), Ok(()));
    }
}
