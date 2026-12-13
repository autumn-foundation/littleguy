//! The find box of the History page (ADR
//! `the-owner-finds-a-past-conversation`).
//!
//! `/history?find=words` lists the turns of the owner that hold the words,
//! newest first, in place of the conversations. Each row shows a snippet
//! with the hit marked, and links to its conversation. The box is a plain
//! GET form, so a find has its own URL, and the back button returns to it.

use autumn_web::prelude::*;

use super::{Answer, Request, ask, note, when};
use crate::web::Owner;

/// The find box. It holds `words` after a find.
pub(super) fn find_box(words: Option<&str>) -> Markup {
    html! {
        form.find action="/history" method="get" role="search" {
            input type="search" name="find" value=[words]
                placeholder="Find words that you wrote"
                aria-label="Find words that you wrote" maxlength="200";
            " "
            button type="submit" { "Find" }
        }
    }
}

/// The turns that hold `words`, as the page lists them.
pub(super) async fn found(web: &Owner, words: &str) -> Markup {
    let answer = ask(
        web,
        Request::FindPast {
            words: words.to_owned(),
        },
    )
    .await;
    html! {
        p.note { a href="/history" { "← All conversations" } }
        @match &answer {
            Answer::FoundPast { phrase, hits, more } => {
                @if hits.is_empty() {
                    p.empty { "No turn that you wrote holds “" (phrase) "”." }
                } @else {
                    ul.conversations.found {
                        @for hit in hits {
                            @let href = if hit.live { String::from("/") } else { format!("/history/{}", hit.conversation) };
                            @let snippet = &hit.snippet;
                            li {
                                a href=(href) {
                                    span.title {
                                        @if snippet.cut_before { "…" }
                                        (snippet.before) mark { (snippet.hit) } (snippet.after)
                                        @if snippet.cut_after { "…" }
                                    }
                                    span.meta {
                                        (when(hit.at_ms))
                                        @if hit.live { " · " strong { "now" } }
                                    }
                                }
                            }
                        }
                    }
                    @if *more {
                        p.muted.more { "Older turns hold it too. The newest " (hits.len()) " show." }
                    }
                }
            }
            other => (note(other)),
        }
    }
}
