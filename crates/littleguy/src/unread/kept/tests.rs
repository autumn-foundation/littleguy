use proptest::prelude::*;

use super::*;
use crate::unread::{mark_of, resume};

fn turn(from: Speaker, text: &str) -> Turn {
    Turn {
        from,
        text: String::from(text),
    }
}

/// Applies `plan` to `kept`, as the store does. A new row gets the next id.
fn apply(kept: &mut Vec<KeptNews>, plan: NewsPlan) {
    kept.retain(|row| !plan.drop.contains(&row.id));
    let next = kept.iter().map(|row| row.id + 1).max().unwrap_or(1);
    for (id, (anchor, text)) in (next..).zip(plan.keep) {
        kept.push(KeptNews { id, anchor, text });
    }
}

/// Runs the plan of the loop on `kept`.
fn kept_after(spine: &Spine, mark: Option<&SeenMark>, kept: &mut Vec<KeptNews>) {
    let plan = keep(spine, mark, kept);
    apply(kept, plan);
}

/// One message of a model thread.
#[derive(Debug, Clone)]
enum Line {
    Tick(String),
    Said(Turn),
}

/// The spine of `lines`, as the daemon builds it.
fn spine_of(lines: &[Line]) -> Spine {
    let mut spine = Spine::default();
    for line in lines {
        match line {
            Line::Tick(text) => spine.tick(text),
            Line::Said(said) => spine.turn(said.clone()),
        }
    }
    spine
}

/// `n` ticks in a row, each with the news `text`. Each tick prompt has its
/// own clock line.
fn ticks(n: usize, text: &str) -> Vec<Line> {
    (0..n)
        .flat_map(|at| {
            [
                Line::Tick(format!("heartbeat at {at}")),
                Line::Said(turn(Speaker::Unprompted, text)),
            ]
        })
        .collect()
}

/// The texts of `rows`.
fn texts<'a>(rows: &[&'a KeptNews]) -> Vec<&'a str> {
    rows.iter().map(|row| row.text.as_str()).collect()
}

#[test]
fn the_loop_keeps_each_unread_news_turn_once() {
    let mut lines = vec![
        Line::Said(turn(Speaker::Person, "hi")),
        Line::Said(turn(Speaker::Assistant, "hello")),
    ];
    lines.extend(ticks(1, "Goal 1 shipped."));
    let spine = spine_of(&lines);
    let mark = mark_of(&spine.turns[..2]);
    let mut kept = Vec::new();
    kept_after(&spine, Some(&mark), &mut kept);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].text, "Goal 1 shipped.");
    assert_eq!(kept[0].anchor, spine.anchor(4));
    // A second look keeps nothing new.
    assert_eq!(keep(&spine, Some(&mark), &kept), NewsPlan::default());
}

#[test]
fn news_that_leaves_the_window_still_counts_and_shows() {
    let mut lines = ticks(1, "Goal 1 shipped.");
    lines.push(Line::Said(turn(Speaker::Person, "a")));
    lines.push(Line::Said(turn(Speaker::Assistant, "b")));
    lines.extend(ticks(1, "Idea 2 waits."));
    let mut kept = Vec::new();
    kept_after(&spine_of(&lines), None, &mut kept);
    assert_eq!(count(&spine_of(&lines), None, &kept), 2);
    // The window drops the first tick and its news.
    let window = spine_of(&lines[2..]);
    assert_eq!(count(&window, None, &kept), 2);
    assert_eq!(texts(&left(&window, &kept)), ["Goal 1 shipped."]);
}

/// The duplicate texts that the review found: news "x" four times. Each
/// row once found the same turn, so the count fell.
#[test]
fn repeated_news_keeps_each_turn() {
    let lines = ticks(4, "x");
    let mut kept = Vec::new();
    kept_after(&spine_of(&lines), None, &mut kept);
    assert_eq!(kept.len(), 4);
    // Two ticks leave the window.
    let window = spine_of(&lines[4..]);
    assert_eq!(count(&window, None, &kept), 4);
    assert_eq!(left(&window, &kept).len(), 2);
    // A fifth "x" comes. The loop keeps it, though its text is not new.
    let mut more = lines[4..].to_vec();
    more.extend(ticks(5, "x").split_off(8));
    let window = spine_of(&more);
    kept_after(&window, None, &mut kept);
    assert_eq!(kept.len(), 5);
    assert_eq!(count(&window, None, &kept), 5);
}

#[test]
fn rows_never_share_a_turn_without_a_clock() {
    // With `clock = false`, each tick prompt is the same. The rows still
    // find one turn each, newest first.
    let lines: Vec<Line> = (0..3)
        .flat_map(|_| {
            [
                Line::Tick(String::from("beat")),
                Line::Said(turn(Speaker::Unprompted, "x")),
            ]
        })
        .collect();
    let mut kept = Vec::new();
    kept_after(&spine_of(&lines), None, &mut kept);
    let window = spine_of(&lines[2..]);
    assert_eq!(points(&window, &kept), [0, 2, 4]);
    assert_eq!(count(&window, None, &kept), 3);
}

#[test]
fn a_new_conversation_leaves_each_kept_row_out_of_the_window() {
    let mut kept = Vec::new();
    kept_after(&spine_of(&ticks(1, "news")), None, &mut kept);
    let empty = Spine::default();
    assert_eq!(left(&empty, &kept).len(), 1);
    assert_eq!(count(&empty, Some(&SeenMark::default()), &kept), 1);
}

#[test]
fn the_loop_drops_a_row_that_the_mark_covers() {
    let lines = ticks(2, "x");
    let spine = spine_of(&lines);
    let mut kept = Vec::new();
    kept_after(&spine, None, &mut kept);
    // The owner saw the first news turn.
    let mark = mark_of(&spine.turns[..1]);
    let plan = keep(&spine, Some(&mark), &kept);
    assert_eq!(plan.drop, [kept[0].id]);
    assert_eq!(plan.keep, []);
}

#[test]
fn rows_follow_the_thread_when_an_older_mark_comes_back() {
    let lines = ticks(3, "x");
    let spine = spine_of(&lines);
    let mut kept = Vec::new();
    kept_after(&spine, Some(&mark_of(&spine.turns[..2])), &mut kept);
    assert_eq!(kept.len(), 1);
    // An older tab marks less. The loop keeps the second turn again, and
    // the row of the third turn goes after it.
    kept_after(&spine, Some(&mark_of(&spine.turns[..1])), &mut kept);
    let ends: Vec<u64> = kept.iter().map(|row| row.anchor.turns).collect();
    assert_eq!(ends, [4, 6]);
    assert_eq!(points(&spine, &kept), [4, 6]);
}

#[test]
fn a_mark_drops_the_rows_that_the_page_showed_and_keeps_none() {
    let lines = ticks(3, "x");
    let mut kept = Vec::new();
    kept_after(&spine_of(&lines), None, &mut kept);
    let window = spine_of(&lines[2..]);
    let mark = mark_of(&window.turns);
    let plan = seen(&window, &mark, &kept, kept[0].id);
    assert_eq!(plan.keep, []);
    assert_eq!(plan.drop, [kept[0].id, kept[1].id, kept[2].id]);
    // A row after `shown` that left the window stays: the page did not
    // show it.
    let plan = seen(&window, &mark, &kept, 0);
    assert_eq!(plan.drop, [kept[1].id, kept[2].id]);
}

#[test]
fn a_mark_keeps_a_row_after_it() {
    let lines = ticks(3, "x");
    let spine = spine_of(&lines);
    let mut kept = Vec::new();
    kept_after(&spine, None, &mut kept);
    let plan = seen(&spine, &mark_of(&spine.turns[..1]), &kept, 0);
    assert_eq!(plan.drop, [kept[0].id]);
}

#[test]
fn a_mark_with_no_thread_drops_only_what_the_page_showed() {
    let mut kept = Vec::new();
    kept_after(&spine_of(&ticks(3, "x")), None, &mut kept);
    let empty = Spine::default();
    let mark = SeenMark::default();
    assert_eq!(seen(&empty, &mark, &kept, 0).drop, Vec::<u64>::new());
    assert_eq!(
        seen(&empty, &mark, &kept, kept[1].id).drop,
        [kept[0].id, kept[1].id]
    );
}

/// One step of the life of a thread.
#[derive(Debug, Clone)]
enum Step {
    /// A tick with news of text `0..3`.
    News(u8),
    /// A person turn and its answer, of text `0..3`.
    Talk(u8),
    /// The window drops this many messages from the front, and always a
    /// whole tick or exchange.
    Drop(usize),
    /// The owner writes, then looks at the chat. The words of the owner
    /// are new, so the seen mark finds its point. With repeated news only,
    /// the seen mark of ADR 0052 can hide news. That limit is not the kept
    /// news.
    Look,
    /// A new conversation.
    Reset,
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (0u8..3).prop_map(Step::News),
        2 => (0u8..3).prop_map(Step::Talk),
        2 => (1usize..6).prop_map(Step::Drop),
        1 => Just(Step::Look),
        1 => Just(Step::Reset),
    ]
}

proptest! {
    /// The issue that this module fixes: a window drop or a new
    /// conversation never changes the unread count, and a look shows each
    /// unread news turn once. News texts repeat. Each tick prompt has its
    /// own clock line, as with the default `clock = true`.
    #[test]
    fn news_counts_until_the_owner_looks(steps in proptest::collection::vec(step(), 0..40)) {
        let mut window: Vec<Line> = Vec::new();
        let mut mark: Option<SeenMark> = None;
        let mut kept: Vec<KeptNews> = Vec::new();
        let mut unread = 0u64;
        let mut beat = 0u32;
        let mut said = 0u32;
        for each in steps {
            match each {
                Step::News(text) => {
                    beat += 1;
                    window.push(Line::Tick(format!("beat {beat}")));
                    window.push(Line::Said(turn(Speaker::Unprompted, &format!("n{text}"))));
                    unread += 1;
                }
                Step::Talk(text) => {
                    window.push(Line::Said(turn(Speaker::Person, &format!("p{text}"))));
                    window.push(Line::Said(turn(Speaker::Assistant, &format!("a{text}"))));
                }
                Step::Drop(n) => {
                    // The engine cuts before a tick prompt or a person.
                    let mut cut = n.min(window.len());
                    while cut < window.len()
                        && !matches!(&window[cut], Line::Tick(_))
                        && !matches!(&window[cut], Line::Said(said) if said.from == Speaker::Person)
                    {
                        cut += 1;
                    }
                    window.drain(..cut);
                }
                Step::Look => {
                    said += 1;
                    window.push(Line::Said(turn(Speaker::Person, &format!("look {said}"))));
                    window.push(Line::Said(turn(Speaker::Assistant, &format!("seen {said}"))));
                    let spine = spine_of(&window);
                    let earlier = left(&spine, &kept).len();
                    let fresh = spine.turns[resume(&spine.turns, mark.as_ref())..]
                        .iter()
                        .filter(|said| said.from == Speaker::Unprompted)
                        .count();
                    prop_assert_eq!(u64::try_from(earlier + fresh).unwrap(), unread);
                    let now = mark_of(&spine.turns);
                    let shown = kept.iter().map(|row| row.id).max().unwrap_or(0);
                    let plan = seen(&spine, &now, &kept, shown);
                    apply(&mut kept, plan);
                    mark = Some(now);
                    unread = 0;
                    prop_assert_eq!(&kept, &Vec::<KeptNews>::new());
                }
                Step::Reset => {
                    window.clear();
                    mark = Some(SeenMark::default());
                }
            }
            // The loop keeps the news after each op.
            let spine = spine_of(&window);
            kept_after(&spine, mark.as_ref(), &mut kept);
            prop_assert_eq!(count(&spine, mark.as_ref(), &kept), unread);
            // The spine finds the mark as a hash of each turn does.
            prop_assert_eq!(
                spine.resume(mark.as_ref()),
                resume(&spine.turns, mark.as_ref())
            );
            prop_assert_eq!(
                count(&spine, mark.as_ref(), &[]),
                crate::unread::count(&spine.turns, mark.as_ref())
            );
        }
    }
}
