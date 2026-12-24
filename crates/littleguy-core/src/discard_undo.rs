//! The undo kernel of a remote write that a delete takes back (ADR
//! `a-draft-and-an-event-take-back-their-own-write`).
//!
//! `mail_draft` and `calendar_create` make one thing at Google: a draft or
//! an event. Their undo token holds `Inverse::Discard`, the target and the
//! version that the write left: the message id of the draft, or the etag
//! of the event. The undo reads the target first, then deletes it only
//! while it is live and still at that version. [`read`] sorts each answer
//! of Google by its HTTP status, and [`step`] picks what the undo does.
//! No fence guards the delete, because neither API offers a version check
//! that the delete can carry. So a change between the read and the delete
//! is lost, and the class of each tool stays `Residue`.

/// What one answer of Google says about the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// A 2xx answer: the target is there, or the delete landed.
    Found,
    /// A 404 or a 410: the target is gone.
    Gone,
    /// A 401: the owner must connect the account again.
    Unauthorized,
    /// Any other status: the undo stops with an error and changes nothing.
    Failed,
}

/// The answer of an HTTP `status`.
#[must_use]
pub const fn read(status: u16) -> Answer {
    // mirror-begin read
    if status >= 200 && status < 300 {
        Answer::Found
    } else if status == 404 || status == 410 {
        Answer::Gone
    } else if status == 401 {
        Answer::Unauthorized
    } else {
        Answer::Failed
    }
    // mirror-end read
}

/// What one undo does after its read found the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The target is gone or cancelled. The undo deletes nothing.
    AlreadyRestored,
    /// The target is live at the version that the write left. The undo
    /// deletes it.
    Delete,
    /// The owner or another writer changed the target. The undo deletes
    /// nothing.
    Conflict,
}

/// The step of an undo whose read found the target. `live` is false for
/// a cancelled event. `same` holds when the version now is the version
/// that the write left.
#[must_use]
pub const fn step(live: bool, same: bool) -> Step {
    // mirror-begin step
    if !live {
        Step::AlreadyRestored
    } else if same {
        Step::Delete
    } else {
        Step::Conflict
    }
    // mirror-end step
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_status_reads_as_one_answer() {
        assert_eq!(read(200), Answer::Found);
        assert_eq!(read(204), Answer::Found);
        assert_eq!(read(299), Answer::Found);
        assert_eq!(read(404), Answer::Gone);
        assert_eq!(read(410), Answer::Gone);
        assert_eq!(read(401), Answer::Unauthorized);
        assert_eq!(read(199), Answer::Failed);
        assert_eq!(read(300), Answer::Failed);
        assert_eq!(read(403), Answer::Failed);
        assert_eq!(read(500), Answer::Failed);
    }

    #[test]
    fn an_undo_deletes_only_a_live_target_at_its_own_version() {
        assert_eq!(step(true, true), Step::Delete);
        assert_eq!(step(true, false), Step::Conflict);
        assert_eq!(step(false, true), Step::AlreadyRestored);
        assert_eq!(step(false, false), Step::AlreadyRestored);
    }

    proptest::proptest! {
        #[test]
        fn a_2xx_is_never_gone_and_only_a_2xx_is_found(status in 0_u16..1000) {
            let answer = read(status);
            proptest::prop_assert_eq!(answer == Answer::Found, (200..300).contains(&status));
        }
    }
}
