//! A stranger who writes again and again never keeps the owner from the
//! assistant, end to end on the daemon with a fake Slack.

use littleguy_channels::testing::slack::{APP_TOKEN, BOT_TOKEN, FakeSlack};

use super::*;

/// The messages that the stranger sends in a burst.
const BURST: usize = 60;

/// U666 is in the workspace of the owner and has no pair. Slack takes one
/// post a second in one channel, so each reply to U666 after the first one
/// waits. One loop sends every reply, so the owner U1 waits behind them.
#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_a_stranger_does_not_hold_the_answer_to_the_owner() {
    let fake = FakeSlack::start().await.unwrap();
    fake.limit_channels();
    let dir = tempfile::tempdir().unwrap();
    let uid = crate::system::uid();
    let mut config = config();
    config
        .slack
        .allowed
        .push(SenderId::new("slack:U1").unwrap());
    let extras = Extras {
        slack: true,
        ..Extras::default()
    };
    let daemon = Daemon::open_with(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(OfflineModel::new()),
        uid,
        false,
        extras,
    )
    .unwrap();
    let listener = bind(&dir.path().join("lg.sock")).await.unwrap();
    let links = Links::with_slack(SlackLink::Socket(SlackApi::new(
        fake.api_base.clone(),
        BOT_TOKEN,
        APP_TOKEN,
    )));
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    let to = |channel: &'static str| {
        move |f: &FakeSlack| f.posted().iter().filter(|p| p.channel == channel).count()
    };
    let script = async {
        assert!(fake.wait_for(10, |f| f.connects() == 1).await);
        for n in 0..BURST {
            fake.push_dm(&format!("5001.{n:06}"), "D666", "U666", "hi");
        }
        fake.push_dm("5002.000000", "D1", "U1", "hello");
        let answered = fake.wait_for(15, |f| to("D1")(f) == 1).await;
        let replies = to("D666")(&fake);
        stop_tx.send(()).unwrap();
        (answered, replies)
    };
    let (served, (answered, replies)) = tokio::join!(
        run(daemon, listener, links, None, jobs(uid).1, stop),
        script
    );
    served.unwrap();
    assert!(
        answered,
        "the owner has no answer after 15 s: {replies} replies went to the stranger first"
    );
    assert_eq!(replies, 1, "the stranger got the code once");
}
