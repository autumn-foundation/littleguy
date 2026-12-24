use littleguy_core::{ChannelId, MessageId, SenderId};

use super::*;

fn inbound(channel: &str, text: &str) -> Inbound {
    Inbound {
        channel: ChannelId::new(channel).unwrap(),
        sender: SenderId::new("someone").unwrap(),
        message_id: MessageId::new("m-1").unwrap(),
        text: text.to_owned(),
    }
}

#[test]
fn the_named_run_and_its_children_take_the_ask() {
    let goals = Goals::default();
    goals.expect(Some(String::from("1:s2")), String::from("find tea"));
    goals.note("1:s1", false);
    assert_eq!(goals.of("1:s1").unwrap(), UNKNOWN, "another run");
    goals.note("1:s2", false);
    goals.note("1:s2:helper", true);
    for run in ["1:s2", "1:s2:helper"] {
        assert_eq!(goals.of(run).unwrap(), "find tea", "{run}");
    }
    assert_eq!(goals.of("1:s20"), None);
    goals.expect(Some(String::from("1:s3")), String::from("find milk"));
    goals.note("1:s2", false);
    assert_eq!(goals.of("1:s2").unwrap(), "find tea", "a goal stays");
}

#[test]
fn a_tick_never_takes_the_ask() {
    let goals = Goals::default();
    goals.note("1:s0", true);
    assert_eq!(goals.of("1:s0").unwrap(), TIMER);
    goals.set_tick(String::from("heartbeat"));
    goals.expect(Some(String::from("1:s1")), String::from("find tea"));
    goals.note("1:s1", true);
    assert_eq!(goals.of("1:s1").unwrap(), "heartbeat", "the named run");
    goals.expect(None, String::from("find milk"));
    goals.note("1:s2", true);
    goals.note("1:s3", false);
    goals.note("1:s4", false);
    assert_eq!(goals.of("1:s2").unwrap(), "heartbeat");
    assert_eq!(goals.of("1:s3").unwrap(), "find milk");
    assert_eq!(goals.of("1:s4").unwrap(), UNKNOWN, "the first mode ended");
}

#[test]
fn the_first_mode_ends_with_its_op() {
    let goals = Goals::default();
    goals.expect(None, String::from("find tea"));
    goals.end();
    goals.note("1:s0", false);
    assert_eq!(goals.of("1:s0").unwrap(), UNKNOWN);
    goals.expect(Some(String::from("1:s1")), String::from("find milk"));
    goals.end();
    goals.note("1:s1", false);
    assert_eq!(goals.of("1:s1").unwrap(), "find milk", "a later try");
}

#[test]
fn a_kept_goal_comes_back_and_replaces_none() {
    let goals = Goals::default();
    goals.restore("1:s1", String::from("find tea"));
    goals.restore("1:s1", String::from("find milk"));
    goals.note("1:s1", true);
    assert_eq!(goals.of("1:s1").unwrap(), "find tea");
}

#[test]
fn the_oldest_goal_goes_first() {
    let goals = Goals::default();
    goals.note("1:s0", true);
    goals.note("1:s1", true);
    for n in 2..=MAX_WATCHED_RUNS {
        goals.note("1:s0", true);
        goals.note(&format!("1:s{n}"), true);
    }
    assert!(goals.of("1:s0").is_some(), "a run in use stays");
    assert_eq!(goals.of("1:s1"), None);
}

#[test]
fn the_ask_is_the_words_of_the_owner_on_one_line() {
    assert_eq!(ask_of(&inbound("cli", "find\n tea")), "find tea");
    assert_eq!(ask_of(&inbound("cli", " \n")), "a message with no text");
    let long = ask_of(&inbound("cli", &"word ".repeat(400)));
    assert!(long.chars().count() <= MAX_GOAL_CHARS);
    assert!(long.ends_with('…'));
}

#[test]
fn the_words_of_a_colleague_stay_out() {
    let from = littleguy_core::colleague::ColleagueId::new("agent:scout.2").unwrap();
    let text = littleguy_core::colleague::framed(&from, "secret words");
    assert_eq!(
        ask_of(&inbound("cli", &text)),
        "a message from the colleague agent:scout.2"
    );
}

#[cfg(feature = "camel")]
#[test]
fn the_body_of_a_camel_message_stays_out() {
    let mail = inbound(crate::camel::CAMEL_CHANNEL, "secret words");
    assert_eq!(ask_of(&mail), "a message from someone");
}

#[cfg(feature = "acp")]
#[test]
fn the_line_of_the_editor_stays_out() {
    let folder = crate::protocol::EditorFolder {
        cwd: String::from("/home/me/secret"),
        read: true,
        write: true,
        terminal: false,
        cancels: false,
    };
    let text = crate::editor::framed("fix it", Some(&folder));
    assert_eq!(ask_of(&inbound("cli", &text)), "fix it");
}

#[cfg(feature = "followups")]
#[test]
fn a_followup_names_its_wakes() {
    assert_eq!(followup(&[]), "follow-up");
    assert_eq!(followup(&[3]), "follow-up on wake 3");
    assert_eq!(followup(&[3, 5]), "follow-up on wakes 3, 5");
}

/// An op whose model call failed waits for its next try.
#[test]
fn an_op_that_waits_past_its_drive_keeps_its_goal() {
    let goals = Goals::default();
    goals.expect(None, String::from("find tea"));
    goals.settle("1", 0, 0);
    // The next message comes before the next try. The state still names
    // the run of the first op.
    goals.expect(Some(String::from("1:s0")), String::from("find milk"));
    goals.settle("1", 0, 0);
    goals.note("1:s0", false);
    goals.note("1:s1", false);
    assert_eq!(goals.of("1:s0").unwrap(), "find tea");
    assert_eq!(goals.of("1:s1").unwrap(), "find milk");
    goals.expect(None, String::from("find jam"));
    goals.settle("1", 3, 1);
    goals.note("1:s3", false);
    assert_eq!(goals.of("1:s3").unwrap(), UNKNOWN, "the op ended");
}

/// The state of a new assistant has no life until its first op ends.
#[test]
fn an_op_of_a_new_assistant_keeps_its_goal() {
    let goals = Goals::default();
    goals.expect(None, String::from("find tea"));
    goals.settle("", 0, 0);
    goals.expect(Some(String::from(":s0")), String::from("find milk"));
    goals.settle("", 0, 0);
    goals.note("1:s0", false);
    goals.note("1:s0:helper", true);
    assert_eq!(goals.of("1:s0").unwrap(), "find tea");
    assert_eq!(goals.of("1:s0:helper").unwrap(), "find tea");
    // The next op ends, so the names get the life. Another life has none.
    goals.expect(Some(String::from("1:s2")), String::from("find jam"));
    goals.settle("1", 1, 1);
    goals.note("2:s1", false);
    goals.note("1:s1", false);
    assert_eq!(goals.of("2:s1").unwrap(), UNKNOWN);
    assert_eq!(goals.of("1:s1").unwrap(), "find milk");
}

#[cfg(feature = "camel")]
#[test]
fn each_run_of_a_camel_batch_names_its_senders() {
    let sender = |id: &str| SenderId::new(id).unwrap();
    let goals = Goals::default();
    goals.expect(Some(String::from("1:s1")), String::from("find tea"));
    goals.expect_batch(vec![sender("mail"), sender("inbox"), sender("inbox")]);
    goals.note("1:s1", false);
    goals.note("1:s2", true);
    goals.note("1:s3", false);
    assert_eq!(goals.of("1:s1").unwrap(), "find tea", "a later try");
    assert_eq!(goals.of("1:s2").unwrap(), TIMER);
    let both = "messages from inbox, mail";
    assert_eq!(goals.of("1:s3").unwrap(), both);
    // One run ended, one waits after its first call, and one is next.
    goals.settle("1", 3, 1);
    goals.expect(Some(String::from("1:s4")), String::from("find milk"));
    goals.settle("1", 3, 0);
    for run in ["1:s4", "1:s5", "1:s6"] {
        goals.note(run, false);
    }
    assert_eq!(goals.of("1:s4").unwrap(), both);
    assert_eq!(goals.of("1:s5").unwrap(), "find milk");
    assert_eq!(goals.of("1:s6").unwrap(), UNKNOWN);
    goals.expect_batch(vec![sender("mail")]);
    goals.settle("1", 8, 1);
    goals.note("1:s8", false);
    assert_eq!(goals.of("1:s8").unwrap(), UNKNOWN, "the batch ended");
}
