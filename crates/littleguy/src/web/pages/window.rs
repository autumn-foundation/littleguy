//! The window of a page: how many days or hours it shows.

use serde::{Deserialize as _, Deserializer};

/// Reads the count of a window, such as `days` in `?days=28`. A value
/// that is no count, such as an empty one, gives `None`, so the daemon
/// applies the default window. The page then shows the window that it
/// used, and keeps its bar. An error would show the owner one plain line
/// with no way back (issue #415).
pub(super) fn or_default<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(String::deserialize(deserializer)?.trim().parse().ok())
}
