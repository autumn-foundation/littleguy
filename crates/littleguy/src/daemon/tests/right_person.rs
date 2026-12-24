//! A chat answer goes to the person who asked for it, and to no one else,
//! end to end on the daemon with a fake Discord.

use littleguy_channels::testing::{FakeDiscord, dm_event};

use super::*;

/// The colleague 43 can make a send fail: Discord refuses a direct message
/// to a user who blocked the bot. The next connect reads the message again,
/// and its op is a duplicate. By then the owner wrote something private.
/// The colleague gets the answer to the message of their own.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_comes_again_never_gets_the_answer_to_the_owner() {
    let fake = FakeDiscord::start().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("lg.sock");
    let uid = rustix::process::getuid().as_raw();
    let mut config = config();
    config.discord.allowed.push(discord_sender("43").unwrap());
    let daemon = Daemon::open(
        &dir.path().join("lg.db"),
        &config,
        Arc::new(MemoryModel::default()),
        uid,
        true,
    )
    .unwrap();
    let listener = bind(&socket).await.unwrap();
    let link = DiscordLink {
        rest: DiscordRest::new(fake.api_base.clone(), "token"),
        token: String::from("token"),
        gateway_url: fake.gateway_url.clone(),
    };
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let stop = async {
        let _ = stop_rx.await;
    };
    let script = async {
        assert!(fake.wait_for(10, |f| !f.identifies().is_empty()).await);
        fake.push_dm("7001", "dm43", "43", "hello");
        assert!(fake.wait_for(10, |f| f.sent().len() == 1).await);

        // The colleague blocks the bot, so the reply does not go out.
        fake.fail_sends(1_000);
        fake.push_dm("7002", "dm43", "43", "ping");
        // The job loop runs one job at a time. So the owner waits for the op
        // of the colleague, and then has a private answer.
        let mut asked = false;
        for _ in 0..200 {
            let history = crate::client::send(&socket, &Request::History)
                .await
                .unwrap();
            asked = format!("{history:?}").contains("ok: ping");
            if asked {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(asked, "the op of the colleague ran");
        let private = crate::client::send(&socket, &request("o-1", "PRIVATE-SENTINEL"))
            .await
            .unwrap();
        assert_eq!(reply_text(&private), "ok: PRIVATE-SENTINEL");

        // The colleague takes the block away, and the gateway reconnects.
        fake.fail_sends(0);
        fake.add_history(dm_event("7002", "dm43", "43", "ping"));
        fake.drop_connection();
        assert!(fake.wait_for(10, |f| f.sent().len() == 2).await);
        stop_tx.send(()).unwrap();
    };
    let (served, ()) = tokio::join!(
        run(
            daemon,
            listener,
            Links::with_discord(link),
            None,
            jobs(uid).1,
            stop
        ),
        script
    );
    served.unwrap();
    let sent: Vec<(String, String)> = fake
        .sent()
        .into_iter()
        .map(|sent| (sent.channel_id, sent.content))
        .collect();
    let to_43 = |text: &str| (String::from("dm43"), String::from(text));
    assert_eq!(sent, [to_43("ok: hello"), to_43("ok: ping")]);
}
