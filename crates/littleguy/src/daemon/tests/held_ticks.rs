//! A hook that waits for a tick for a bounded time (ADR
//! `a-long-tick-answers-early`). Each test plays the job loop itself, so a
//! tick lasts exactly as long as the test says.

use super::*;

const HOLD: Duration = Duration::from_secs(240);

/// The reply of the next job, which must be a tick.
async fn next_tick(jobs: &mut Jobs) -> watch::Sender<Option<Ticked>> {
    match jobs.rx.recv().await.expect("a job").job {
        Job::Tick { reply } => reply,
        other => panic!("not a tick: {}", other.kind()),
    }
}

fn ended(next_wake_ms: i64) -> Ticked {
    Ticked {
        worked: true,
        status: HookStatus {
            next_wake_ms: Some(next_wake_ms),
            ..HookStatus::default()
        },
    }
}

#[tokio::test(start_paused = true)]
async fn a_long_tick_answers_early_and_the_next_call_joins_it() {
    let (handle, mut jobs) = jobs(UID);
    let before = jiff::Timestamp::now().as_millisecond();
    let Held::Working { age, status } = handle.hold_tick(HOLD).await.unwrap() else {
        panic!("the tick did not end");
    };
    assert!(age >= HOLD, "{age:?}");
    // The caller asks again at once.
    assert!(status.next_wake_ms.is_some_and(|next| next >= before));
    let reply = next_tick(&mut jobs).await;
    let Held::Working { age, .. } = handle.hold_tick(HOLD).await.unwrap() else {
        panic!("the tick did not end");
    };
    assert!(
        age >= HOLD * 2,
        "the age is that of the first call: {age:?}"
    );
    assert!(jobs.rx.try_recv().is_err(), "a second tick was queued");
    // A third call waits on the same tick, and learns how it ended.
    let third = handle.clone();
    let third = tokio::spawn(async move { third.hold_tick(HOLD).await });
    tokio::time::sleep(Duration::from_secs(1)).await;
    reply.send(Some(ended(7))).unwrap();
    assert_eq!(third.await.unwrap().unwrap(), Held::Done(ended(7)));
}

#[tokio::test(start_paused = true)]
async fn a_tick_that_ended_with_no_caller_does_not_answer_a_later_call() {
    let (handle, mut jobs) = jobs(UID);
    handle.hold_tick(HOLD).await.unwrap();
    // The value lands although no caller waits.
    next_tick(&mut jobs).await.send_replace(Some(ended(7)));
    let later = handle.clone();
    let later = tokio::spawn(async move { later.hold_tick(HOLD).await });
    next_tick(&mut jobs).await.send(Some(ended(8))).unwrap();
    assert_eq!(later.await.unwrap().unwrap(), Held::Done(ended(8)));
}

#[tokio::test(start_paused = true)]
async fn a_tick_that_the_loop_drops_is_an_error_and_not_work() {
    let (handle, mut jobs) = jobs(UID);
    let caller = handle.clone();
    let caller = tokio::spawn(async move { caller.hold_tick(HOLD).await });
    drop(next_tick(&mut jobs).await);
    assert!(caller.await.unwrap().is_err());
    drop(jobs);
    assert!(handle.hold_tick(HOLD).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_full_job_queue_is_not_work_and_holds_no_caller_past_its_bound() {
    let (handle, mut jobs) = jobs(UID);
    let mut open = Vec::new();
    while let Ok(tick) = tokio::time::timeout(Duration::from_secs(1), handle.send_tick()).await {
        open.push(tick.unwrap());
    }
    // However often the caller asks, a hung loop is never work.
    for _ in 0..2 {
        assert_eq!(handle.hold_tick(HOLD).await.unwrap(), Held::NotQueued);
    }
    // The calls that left queued nothing.
    for _ in &open {
        next_tick(&mut jobs).await;
    }
    assert!(jobs.rx.try_recv().is_err());
}
