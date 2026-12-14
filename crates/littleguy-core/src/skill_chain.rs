//! The chain check of the kept library (ADR
//! `a-skill-is-vetted-for-its-use`, step 4).
//!
//! Each skill or script can pass its vet alone and still form a risky
//! chain with another. Risk is a property of a path, not of a node. A node
//! feeds another when its sensitive operations produce what the other
//! consumes: a secret read, then a send out or a run, or a download, then
//! a run. A send out stands for a download too, since the rules cannot
//! tell the direction of a network call.
//!
//! [`chains`] lists each path of two or three kept items that starts at a
//! secret read or a download and ends at a send out or a run. The check
//! never blocks a kept item. It only shows the path to the owner.

/// The sensitive operations of one kept item that a chain reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Node {
    /// It reads a secret.
    pub reads_secret: bool,
    /// It sends data out, or downloads.
    pub sends_out: bool,
    /// It runs code.
    pub runs_code: bool,
}

/// Whether a node with `from_secret` and `from_sends` feeds a node with
/// `to_sends` and `to_runs`: a secret read feeds a send out or a run, and
/// a download feeds a run.
#[must_use]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the kernel takes plain bools, so the Verus proof mirrors it as it is"
)]
pub const fn feeds(from_secret: bool, from_sends: bool, to_sends: bool, to_runs: bool) -> bool {
    // mirror-begin feeds
    (from_secret && (to_sends || to_runs)) || (from_sends && to_runs)
    // mirror-end feeds
}

/// Whether `from` feeds `to`, for two different nodes.
#[must_use]
pub const fn node_feeds(from: Node, to: Node) -> bool {
    feeds(
        from.reads_secret,
        from.sends_out,
        to.sends_out,
        to.runs_code,
    )
}

/// Whether the path `a`, `b`, `c` is a chain of three: three different
/// nodes, where `a` feeds `b` and `b` feeds `c`.
#[must_use]
pub const fn chain_of_three(a: usize, b: usize, c: usize, feeds_ab: bool, feeds_bc: bool) -> bool {
    // mirror-begin chain_of_three
    a != b && b != c && a != c && feeds_ab && feeds_bc
    // mirror-end chain_of_three
}

/// Each chain of two or three nodes of `nodes`, by index, at most `max`.
/// The pairs come first, then the paths of three, each in index order, so
/// the list is the same for the same library.
#[must_use]
pub fn chains(nodes: &[Node], max: usize) -> Vec<Vec<usize>> {
    // The links of each node, in index order. A node that reads no secret
    // and sends nothing out feeds no node, so it costs no scan. The paths
    // of three then walk only the links, never every triple.
    let feeds: Vec<Vec<usize>> = nodes
        .iter()
        .enumerate()
        .map(|(a, &from)| {
            if !(from.reads_secret || from.sends_out) {
                return Vec::new();
            }
            (0..nodes.len())
                .filter(|&b| a != b && node_feeds(from, nodes[b]))
                .collect()
        })
        .collect();
    let mut found = Vec::new();
    for (a, links) in feeds.iter().enumerate() {
        for &b in links {
            if found.len() >= max {
                return found;
            }
            found.push(vec![a, b]);
        }
    }
    for (a, links) in feeds.iter().enumerate() {
        for &b in links {
            for &c in &feeds[b] {
                if found.len() >= max {
                    return found;
                }
                if chain_of_three(a, b, c, true, true) {
                    found.push(vec![a, b, c]);
                }
            }
        }
    }
    found
}

/// The kind of operation by which `from` feeds `to`: `reads_secret` or
/// `sends_out`, then the kind that `to` consumes it with: `sends_out` or
/// `runs_code`. A secret read wins over a download.
#[must_use]
pub const fn link(from: Node, to: Node) -> (&'static str, &'static str) {
    if from.reads_secret && to.sends_out {
        ("reads_secret", "sends_out")
    } else if from.reads_secret && to.runs_code {
        ("reads_secret", "runs_code")
    } else {
        ("sends_out", "runs_code")
    }
}

#[cfg(test)]
mod tests;
