//! A static linter for agent prompts (ADR `lg-lint`).
//!
//! It reads a [`PromptBundle`]: the parts of one model request, in the
//! order that the provider gets them, with the skills and the tools. It
//! calls no model, opens no socket and needs milliseconds. It finds the
//! bugs that a program can prove or count. It says nothing about how well
//! a prompt works: only an eval with and without the change can.
//!
//! - [`lint`] checks one bundle.
//! - [`compare`] checks two renders of one prompt, and finds what breaks
//!   the provider cache.
//! - [`lint_text`] checks one text alone, such as a charter in an editor.
//!   No rule there needs the rest of the bundle.
//!
//! There is no score, and no rewrite. Each [`Rule`] names its evidence.

mod allow;
pub mod bundle;
pub mod diagnostic;
mod prose;
pub mod rule;
mod rules;

pub use bundle::{Kind, PromptBundle, Role, Segment, Stability, Tool, Trust};
pub use diagnostic::{Diagnostic, Severity, Span};
pub use rule::Rule;

/// Checks one bundle. The findings come in the order of the bundle, then
/// by place.
#[must_use]
pub fn lint(bundle: &PromptBundle) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    rules::cache::order(bundle, &mut found);
    rules::security::check(bundle, &mut found);
    for segment in bundle.segments.iter().chain(&bundle.skills) {
        let mut of_text = Vec::new();
        rules::structure::check(segment, &mut of_text);
        rules::tools::references(segment, &bundle.tools, &mut of_text);
        of_text.sort_by_key(|finding| finding.span.start);
        found.append(&mut of_text);
    }
    rules::tools::schemas(&bundle.tools, &mut found);
    allow::filter(bundle, found)
}

/// Checks one text alone, as part `kind`.
#[must_use]
pub fn lint_text(kind: Kind, origin: &str, text: &str) -> Vec<Diagnostic> {
    lint(&PromptBundle::of_text(kind, origin, text))
}

/// Checks two renders of one prompt, such as two messages of one
/// conversation. The static parts and the tools must be the same bytes in
/// both, or the provider cache misses from the first change on.
#[must_use]
pub fn compare(first: &PromptBundle, second: &PromptBundle) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    rules::cache::drift(first, second, &mut found);
    allow::filter(second, found)
}
