//! The news that leaves the window before the owner looks (ADR
//! `news-outlives-the-window`).
//!
//! The loop keeps each unread news turn as a row outside the window. The
//! anchor of a row is a seen mark over the [`Spine`]: the count of
//! messages up to and including its turn, and the prints of the last few.
//! The spine holds each tick prompt too. A tick prompt has a clock line, so
//! two news turns with the same text still get different anchors.
//!
//! [`points`] finds the rows again with the proved kernel, from the newest
//! row to the oldest. Each row must end before the row after it, so two
//! rows never find the same turn. A row with no point left the window.

use littleguy_core::unread::{TAIL, resume_at};
use littleguy_stores::seen::NewsPlan;

use super::{news_from, print, resume_in};
use crate::protocol::{KeptNews, SeenMark, Speaker, Turn};

/// The thread as the loop reads it: the text turns, and the print of each
/// text message, tick prompts too.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spine {
    /// The text turns, oldest first.
    pub turns: Vec<Turn>,
    /// The print of each text message, oldest first.
    prints: Vec<u64>,
    /// For each turn, the count of messages up to and including it.
    ends: Vec<usize>,
}

impl Spine {
    /// Adds a tick prompt with the text `text`. It is not a turn.
    pub fn tick(&mut self, text: &str) {
        self.prints
            .push(crate::fnv::fnv1a(&format!("tick\n{text}")));
    }

    /// Adds the turn `turn`.
    pub fn turn(&mut self, turn: Turn) {
        self.prints.push(print(&turn));
        self.ends.push(self.prints.len());
        self.turns.push(turn);
    }

    /// The anchor of the message that ends at `end`.
    fn anchor(&self, end: usize) -> SeenMark {
        SeenMark {
            turns: u64::try_from(end).unwrap_or(u64::MAX),
            tail: self.prints[end.saturating_sub(TAIL)..end].to_vec(),
        }
    }

    /// The index of the first turn after `mark`, as [`super::resume`]
    /// finds it. The spine holds the print of each turn, so it hashes none
    /// again.
    fn resume(&self, mark: Option<&SeenMark>) -> usize {
        let prints: Vec<u64> = self.ends.iter().map(|end| self.prints[end - 1]).collect();
        resume_in(&prints, mark)
    }

    /// The count of messages up to and including the last turn that `mark`
    /// covers.
    fn seen_end(&self, mark: Option<&SeenMark>) -> usize {
        self.resume(mark)
            .checked_sub(1)
            .map_or(0, |last| self.ends[last])
    }
}

/// The point of each row of `kept` in `spine`: the count of messages up to
/// and including its turn, or 0 when the turn left the window.
///
/// The rows go from the newest to the oldest. Each row looks only before
/// the point of the newer row. So two rows never find the same turn, also
/// when the news texts repeat.
#[must_use]
pub fn points(spine: &Spine, kept: &[KeptNews]) -> Vec<usize> {
    let mut points = vec![0; kept.len()];
    let mut limit = spine.prints.len();
    for (at, row) in kept.iter().enumerate().rev() {
        // A count past `usize` names no message. The limit applies then.
        let seen = usize::try_from(row.anchor.turns).map_or(limit, |seen| seen.min(limit));
        // An anchor from the store can be long. Only the last prints count.
        let tail = &row.anchor.tail[row.anchor.tail.len().saturating_sub(TAIL)..];
        let point = resume_at(&spine.prints, seen, tail);
        if point > 0 {
            points[at] = point;
            limit = point - 1;
        }
    }
    points
}

/// The rows of `kept` that left the window of `spine`, oldest first.
#[must_use]
pub fn left<'a>(spine: &Spine, kept: &'a [KeptNews]) -> Vec<&'a KeptNews> {
    kept.iter()
        .zip(points(spine, kept))
        .filter(|(_, point)| *point == 0)
        .map(|(row, _)| row)
        .collect()
}

/// How many news turns come after `mark`: those in the window, and the
/// rows of `kept` that left it.
#[must_use]
pub fn count(spine: &Spine, mark: Option<&SeenMark>, kept: &[KeptNews]) -> u64 {
    let gone = u64::try_from(left(spine, kept).len()).unwrap_or(u64::MAX);
    news_from(&spine.turns, spine.resume(mark)).saturating_add(gone)
}

/// The ids of the rows of `kept` at `points` that `mark` covers: their
/// turn is in the window, at or before the seen point.
fn covered(
    spine: &Spine,
    mark: Option<&SeenMark>,
    kept: &[KeptNews],
    points: &[usize],
) -> Vec<u64> {
    let seen = spine.seen_end(mark);
    kept.iter()
        .zip(points)
        .filter(|(_, point)| (1..=seen).contains(*point))
        .map(|(row, _)| row.id)
        .collect()
}

/// The plan of the loop after an op: keep each news turn after `mark` that
/// no row holds, and drop each row that `mark` covers.
///
/// The ids of the rows follow the thread, because [`points`] needs that
/// order. A new row can come before a row in the window, for example
/// after an older tab marks less. Then that row goes, and comes again
/// after the new row.
#[must_use]
pub fn keep(spine: &Spine, mark: Option<&SeenMark>, kept: &[KeptNews]) -> NewsPlan {
    let points = points(spine, kept);
    let mut drop = covered(spine, mark, kept, &points);
    let fresh: Vec<usize> = (spine.resume(mark)..spine.turns.len())
        .filter(|at| spine.turns[*at].from == Speaker::Unprompted)
        .map(|at| spine.ends[at])
        .filter(|end| !points.contains(end))
        .collect();
    let Some(first) = fresh.first().copied() else {
        return NewsPlan {
            keep: Vec::new(),
            drop,
        };
    };
    // The rows after the first new turn go, and come again in order.
    let mut ends = fresh;
    let mut texts: Vec<(usize, String)> = Vec::new();
    for (row, point) in kept.iter().zip(&points) {
        if *point > first && !drop.contains(&row.id) {
            drop.push(row.id);
            ends.push(*point);
            texts.push((*point, row.text.clone()));
        }
    }
    ends.sort_unstable();
    let keep = ends
        .into_iter()
        .map(|end| {
            let text = texts
                .iter()
                .find(|(point, _)| *point == end)
                .map_or_else(|| text_at(spine, end), |(_, text)| text.clone());
            (spine.anchor(end), text)
        })
        .collect();
    NewsPlan { keep, drop }
}

/// The text of the turn that ends at `end`.
fn text_at(spine: &Spine, end: usize) -> String {
    spine
        .ends
        .iter()
        .position(|each| *each == end)
        .map(|at| spine.turns[at].text.clone())
        .unwrap_or_default()
}

/// The plan of a mark: drop each row up to `shown`, and each row that
/// `mark` covers. It keeps no row, because a page can read an older thread
/// than the loop.
#[must_use]
pub fn seen(spine: &Spine, mark: &SeenMark, kept: &[KeptNews], shown: u64) -> NewsPlan {
    let covered = covered(spine, Some(mark), kept, &points(spine, kept));
    let drop = kept
        .iter()
        .map(|row| row.id)
        .filter(|id| *id <= shown || covered.contains(id))
        .collect();
    NewsPlan {
        keep: Vec::new(),
        drop,
    }
}

#[cfg(test)]
mod tests;
