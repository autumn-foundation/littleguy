//! The build sweep kernel (ADR `old-builds-leave-the-disk`): which Rust
//! build folders a sweep removes.
//!
//! A coding assistant builds Rust in its project checkouts, and each
//! `target` folder grows without bound. A sweep looks at each build folder
//! and each cargo cache. It removes a build that nobody used for a while.
//! When the disk runs low, it also removes the builds that are least
//! recently used, until the free space reaches a goal.
//!
//! - [`share`] is a percent of the disk, in bytes.
//! - [`short_of`] is how many bytes the disk lacks, or 0 when it has room.
//! - [`pick`] decides one folder.
//!
//! `formal/verus/src/build_sweep.rs` proves that a sweep never picks a
//! busy folder, and that it picks a fresh folder only when the disk is
//! short or the owner asked for every idle build. The bodies between the
//! mirror markers match the proof.

/// What a sweep does with one folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// The folder stays.
    Keep,
    /// Nobody used the folder for the stale time, so it goes.
    Stale,
    /// The disk is short of space, so the folder goes.
    Short,
    /// The owner asked to remove each idle build, so the folder goes.
    Asked,
}

impl Pick {
    /// The wire name of the reason.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Stale => "stale",
            Self::Short => "short",
            Self::Asked => "asked",
        }
    }
}

/// `percent` of `total` bytes, from a hundredth of the disk rounded down.
/// A percent of 100 or more is the whole disk. The result never passes
/// `total`.
#[must_use]
pub const fn share(total: u64, percent: u64) -> u64 {
    // mirror-begin share
    if percent >= 100 {
        total
    } else {
        total / 100 * percent
    }
    // mirror-end share
}

/// The bytes that a disk of `total` bytes with `free` bytes free lacks.
/// The disk lacks space when less than `low` percent is free. It then
/// lacks what it takes to reach `goal` percent. With room, it lacks 0.
#[must_use]
#[expect(
    clippy::implicit_saturating_sub,
    reason = "the branch is the Verus mirror, which proves the subtraction"
)]
pub const fn short_of(total: u64, free: u64, low: u64, goal: u64) -> u64 {
    // mirror-begin short_of
    let floor = share(total, low);
    let target = share(total, goal);
    if free >= floor {
        0
    } else if target > free {
        target - free
    } else {
        0
    }
    // mirror-end short_of
}

/// What a sweep does with one folder.
///
/// - `busy` is true while a build holds the folder, or might.
/// - `idle_ms` is the time since the last use of the folder.
/// - `stale_ms` is the idle time after which a folder goes.
/// - `short` is how many bytes the disk still lacks.
/// - `asked` is true when the owner asked to remove each idle build.
#[must_use]
pub const fn pick(busy: bool, idle_ms: u64, stale_ms: u64, short: u64, asked: bool) -> Pick {
    // mirror-begin pick
    if busy {
        Pick::Keep
    } else if idle_ms >= stale_ms {
        Pick::Stale
    } else if short > 0 {
        Pick::Short
    } else if asked {
        Pick::Asked
    } else {
        Pick::Keep
    }
    // mirror-end pick
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn a_share_is_a_percent_of_the_disk() {
        assert_eq!(share(100 * GIB, 15), 15 * GIB);
        assert_eq!(share(100 * GIB, 0), 0);
        assert_eq!(
            share(100 * GIB, 250),
            100 * GIB,
            "a percent past 100 counts as 100"
        );
        assert_eq!(share(u64::MAX, 100), u64::MAX);
        assert_eq!(share(u64::MAX, 99), u64::MAX / 100 * 99);
        assert_eq!(share(99, 50), 0, "a tiny disk rounds down");
    }

    #[test]
    fn a_disk_with_room_lacks_nothing() {
        assert_eq!(short_of(100 * GIB, 15 * GIB, 15, 25), 0);
        assert_eq!(short_of(100 * GIB, 60 * GIB, 15, 25), 0);
    }

    #[test]
    fn a_low_disk_lacks_what_reaches_the_goal() {
        assert_eq!(short_of(100 * GIB, 10 * GIB, 15, 25), 15 * GIB);
        assert_eq!(short_of(100 * GIB, 0, 15, 25), 25 * GIB);
    }

    #[test]
    fn a_goal_below_the_floor_lacks_nothing() {
        assert_eq!(short_of(100 * GIB, 10 * GIB, 15, 5), 0);
    }

    #[test]
    fn a_busy_folder_always_stays() {
        assert_eq!(pick(true, u64::MAX, 0, GIB, true), Pick::Keep);
    }

    #[test]
    fn an_old_folder_goes_as_stale() {
        assert_eq!(pick(false, 8, 7, 0, false), Pick::Stale);
        assert_eq!(pick(false, 7, 7, 0, false), Pick::Stale);
    }

    #[test]
    fn a_fresh_folder_goes_only_when_the_disk_is_short_or_the_owner_asks() {
        assert_eq!(pick(false, 1, 7, 0, false), Pick::Keep);
        assert_eq!(pick(false, 1, 7, 5, false), Pick::Short);
        assert_eq!(pick(false, 1, 7, 0, true), Pick::Asked);
    }

    #[test]
    fn each_pick_has_a_wire_name() {
        let names: Vec<&str> = [Pick::Keep, Pick::Stale, Pick::Short, Pick::Asked]
            .iter()
            .map(|pick| pick.as_str())
            .collect();
        assert_eq!(names, ["keep", "stale", "short", "asked"]);
    }
}
