//! The sources kernel (ADR `the-owner-sees-what-the-assistant-reads`):
//! whether the pages that `web_fetch` read call for a browser.
//!
//! Each function mirrors `littleguy-core/src/sources.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The fewest pages of a window that give a verdict.
pub const MIN_PAGES: u64 = 20;

/// One page in this many is the share of thin pages that ADR 0063 names
/// for a browser: 5%.
pub const THIN_PART: u64 = 20;

/// What the thin pages of a window call for.
#[derive(PartialEq, Eq)]
pub enum Verdict {
    TooFew,
    Enough,
    Browser,
}

// mirror: crates/littleguy-core/src/sources.rs verdict
pub fn verdict(pages: u64, thin: u64) -> (r: Verdict)
    ensures
        // A window under the floor gives no verdict.
        (r == Verdict::TooFew) <==> pages < MIN_PAGES,
        // A browser is due exactly when more than one page in twenty of
        // a full window came back thin.
        (r == Verdict::Browser) <==> (pages >= MIN_PAGES && thin * THIN_PART > pages),
        (r == Verdict::Enough) <==> (pages >= MIN_PAGES && thin * THIN_PART <= pages),
        // A window with no thin page never calls for a browser.
        thin == 0 ==> r != Verdict::Browser,
{
    proof {
        assert((thin > pages / THIN_PART) <==> (thin * THIN_PART > pages)) by (nonlinear_arith);
    }
    // mirror-begin verdict
    if pages < MIN_PAGES {
        Verdict::TooFew
    } else if thin > pages / THIN_PART {
        Verdict::Browser
    } else {
        Verdict::Enough
    }
    // mirror-end verdict
}

// mirror: crates/littleguy-core/src/sources.rs mostly_thin
pub fn mostly_thin(pages: u64, thin: u64) -> (r: bool)
    ensures
        // A host is mostly thin exactly when more than half of its pages
        // came back thin.
        r <==> thin * 2 > pages,
        // A host with no thin page is never mostly thin.
        thin == 0 ==> !r,
{
    proof {
        assert((thin > pages / 2) <==> (thin * 2 > pages)) by (nonlinear_arith);
    }
    // mirror-begin mostly_thin
    thin > pages / 2
    // mirror-end mostly_thin
}

} // verus!
