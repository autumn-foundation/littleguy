//! The shape kernel of a folder that the config names (ADR
//! `folders-the-config-names`).
//!
//! Each function mirrors `littleguy-core/src/folder_path.rs`. The bodies
//! between the mirror markers must match the Rust source token for token.

use vstd::prelude::*;

verus! {

/// The shape of a folder path.
pub enum FolderShape {
    /// No bytes.
    Empty,
    /// `~` or `~/rest`: the home folder of the owner.
    Home,
    /// `~user...`: the home folder of another user.
    OtherHome,
    /// Starts with `/`.
    Absolute,
    /// Any other path.
    Relative,
}

/// `~`.
pub open spec fn tilde(b: u8) -> bool {
    b == 126
}

/// `/`.
pub open spec fn slash(b: u8) -> bool {
    b == 47
}

/// `~` alone, or `~` and then `/`.
pub open spec fn home(p: Seq<u8>) -> bool {
    p.len() >= 1 && tilde(p[0]) && (p.len() == 1 || slash(p[1]))
}

/// `~` and then a byte that is not `/`.
pub open spec fn other_home(p: Seq<u8>) -> bool {
    p.len() >= 2 && tilde(p[0]) && !slash(p[1])
}

/// Starts with `/`.
pub open spec fn absolute(p: Seq<u8>) -> bool {
    p.len() >= 1 && slash(p[0])
}

/// Starts with a byte that is not `~` and not `/`.
pub open spec fn relative(p: Seq<u8>) -> bool {
    p.len() >= 1 && !tilde(p[0]) && !slash(p[0])
}

// mirror: crates/littleguy-core/src/folder_path.rs folder_shape
pub fn folder_shape(p: &[u8]) -> (r: FolderShape)
    ensures
        // The kernel is exactly the plain reading of each shape.
        (r is Empty) <==> p@.len() == 0,
        (r is Home) <==> home(p@),
        (r is OtherHome) <==> other_home(p@),
        (r is Absolute) <==> absolute(p@),
        (r is Relative) <==> relative(p@),
        // So a relative path never names a folder `~` beside the config,
        (r is Relative) ==> !tilde(p@[0]),
        // and never leaves the config folder for the root.
        (r is Relative) ==> !slash(p@[0]),
{
    // mirror-begin folder_shape
    if p.is_empty() {
        return FolderShape::Empty;
    }
    if p[0] == 126 {
        if p.len() == 1 || p[1] == 47 {
            return FolderShape::Home;
        }
        return FolderShape::OtherHome;
    }
    if p[0] == 47 {
        FolderShape::Absolute
    } else {
        FolderShape::Relative
    }
    // mirror-end folder_shape
}

/// Each path has exactly one shape.
pub proof fn one_shape(p: Seq<u8>)
    ensures
        (p.len() == 0) || home(p) || other_home(p) || absolute(p) || relative(p),
        !(home(p) && other_home(p)),
        !(home(p) && absolute(p)),
        !(home(p) && relative(p)),
        !(other_home(p) && absolute(p)),
        !(other_home(p) && relative(p)),
        !(absolute(p) && relative(p)),
{
}

} // verus!
