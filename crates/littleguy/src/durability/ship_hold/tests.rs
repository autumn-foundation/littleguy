use serde_json::json;

use super::*;

#[tokio::test]
async fn a_failed_ship_holds_at_once_until_a_ship_works() {
    let start = Instant::now();
    let mut hold = ShipHold::default();
    hold.note(false, start);
    assert!(!hold.holds(), "a ship that works holds nothing");
    hold.note(true, start);
    assert!(hold.holds(), "the retry needs the Sprite awake");
    hold.note(true, start + RETRY);
    assert!(hold.holds());
    hold.note(false, start + RETRY * 2);
    assert!(!hold.holds());
}

#[tokio::test]
async fn an_outage_lets_go_at_the_cap_and_each_wake_holds_again() {
    let mut now = Instant::now();
    let mut hold = ShipHold::default();
    hold.note(true, now);
    for _ in 0..23 {
        now += RETRY;
        hold.note(true, now);
        assert!(hold.holds(), "the hold stays under its cap");
    }
    now += RETRY;
    hold.note(true, now);
    assert!(
        !hold.holds(),
        "two minutes of failures let the Sprite pause"
    );
    now += RETRY;
    hold.note(true, now);
    assert!(!hold.holds(), "an awake Sprite does not hold again");
    now += Duration::from_secs(600);
    hold.note(true, now);
    assert!(hold.holds(), "the next wake holds again");
}

/// The owner can set an interval of an hour. The hold must not last for it.
#[tokio::test]
async fn a_long_interval_retries_soon_under_the_hold_only() {
    let hour = Duration::from_secs(3600);
    let mut now = Instant::now();
    let mut hold = ShipHold::default();
    assert_eq!(hold.wait(hour), hour);
    hold.note(true, now);
    let mut waited = Duration::ZERO;
    while hold.holds() {
        let wait = hold.wait(hour);
        waited += wait;
        now += wait;
        hold.note(true, now);
    }
    assert_eq!(waited, Duration::from_secs(120));
    assert_eq!(hold.wait(hour), hour, "past the cap, the interval is back");
    assert_eq!(hold.wait(LOOK), LOOK);
}

/// A request to a replica that does not answer runs into its timeout, so
/// two failures can be over a minute apart on an awake Sprite.
#[tokio::test]
async fn slow_failures_reach_the_cap() {
    let start = Instant::now();
    let mut hold = ShipHold::default();
    hold.note(true, start);
    hold.note(true, start + Duration::from_secs(90));
    assert!(hold.holds());
    hold.note(true, start + Duration::from_secs(180));
    assert!(!hold.holds());
}

#[test]
fn the_details_of_a_fleet_tell_a_failed_ship() {
    let details = |value: Value| -> HashMap<String, Value> {
        serde_json::from_value(value).expect("an object")
    };
    assert!(!failing(&details(json!({}))));
    assert!(!failing(&details(
        json!({"failing": 0, "generations": {"failing": 0}})
    )));
    assert!(failing(&details(json!({"failing": 1}))));
    assert!(failing(&details(
        json!({"failing": 0, "generations": {"failing": 1}})
    )));
}

/// The agent `harvest` on 2027-01-01: a ship hung through six short wakes,
/// so 12 KB waited for 110 minutes and no ship counted as failed.
#[test]
fn a_write_that_waits_with_no_failed_ship_is_behind() {
    let details = |pending: u64, lag: u64| -> HashMap<String, Value> {
        serde_json::from_value(json!({
            "databases": 1, "failing": 0, "pending_bytes": pending, "worst_lag_seconds": lag,
        }))
        .expect("an object")
    };
    assert!(!failing(&details(12_360, 3_726)));
    assert!(behind(&details(12_360, 3_726)));
    assert!(!behind(&details(12_360, 5)), "the next ship is on its way");
    assert!(
        !behind(&details(0, 3_726)),
        "an idle file waits for nothing"
    );
    assert!(!behind(&details(32, 3_726)), "a WAL header is no write");
    assert!(!behind(&HashMap::new()));
}
