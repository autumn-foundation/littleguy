//! The slot ownership store of a fleet on zerg (ADR 0052).
//!
//! A Sprite shares no database with another host. So the ownership table
//! of autumn-web lives in zerg, the control plane of the fleet, and this
//! store calls it over HTTPS. The fleet token of this Sprite goes in
//! `Authorization`. zerg serves a Sprite only while its tenant points at
//! it, so a Sprite that a move left behind can claim and renew nothing.
//!
//! Each call is one `POST` of JSON. zerg answers with the decision of the
//! ownership table: a grant, a held range, a lost range or a release.

use std::time::Duration;

use autumn_web::db::fleet_ownership::{
    Grant, OwnerId, OwnershipError, OwnershipRow, SlotOwnershipStore, SlotRange,
};
use autumn_web::http_client::Client;
use autumn_web::lock::FencingToken;
use serde::Deserialize;
use serde_json::{Value, json};

/// A boxed future, as the store trait takes it.
type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// How long one call to zerg may take. The fleet renews well inside the
/// lease, so a slow call only waits for the next renewal.
const CALL_TIMEOUT: Duration = Duration::from_secs(20);

/// The ownership store of one fleet on zerg.
pub struct ZergOwnership {
    client: Client,
    url: String,
    token: String,
}

impl std::fmt::Debug for ZergOwnership {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZergOwnership")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// A range on the wire.
type WireRange = [u16; 2];

#[derive(Debug, Clone, Copy, Deserialize)]
struct WireGrant {
    range: WireRange,
    epoch: u64,
    lease_expires_ms: i64,
    fresh: bool,
}

#[derive(Debug, Deserialize)]
struct WireHeld {
    range: WireRange,
    owner: String,
    lease_expires_ms: i64,
}

#[derive(Debug, Deserialize)]
struct WireLost {
    range: WireRange,
}

#[derive(Debug, Deserialize)]
struct WireRow {
    range: WireRange,
    owner: String,
    epoch: u64,
    lease_expires_ms: i64,
}

/// One answer of zerg.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Granted(WireGrant),
    Held(WireHeld),
    Lost(WireLost),
    Released(bool),
    Rows(Vec<WireRow>),
}

fn store_error(text: impl std::fmt::Display) -> OwnershipError {
    OwnershipError::Store(text.to_string())
}

fn range_of(range: WireRange) -> Result<SlotRange, OwnershipError> {
    SlotRange::new(range[0], range[1])
}

fn token_of(epoch: u64) -> Result<FencingToken, OwnershipError> {
    i64::try_from(epoch)
        .ok()
        .and_then(|epoch| FencingToken::try_from(epoch).ok())
        .ok_or_else(|| store_error(format!("zerg sent the epoch {epoch}")))
}

fn grant_of(grant: WireGrant) -> Result<Grant, OwnershipError> {
    Ok(Grant {
        range: range_of(grant.range)?,
        epoch: token_of(grant.epoch)?,
        lease_expires_ms: grant.lease_expires_ms,
        fresh: grant.fresh,
    })
}

/// The answer of a claim or a renewal.
fn decided(answer: Answer) -> Result<Grant, OwnershipError> {
    match answer {
        Answer::Granted(grant) => grant_of(grant),
        Answer::Held(held) => Err(OwnershipError::Held {
            range: range_of(held.range)?,
            owner: held.owner,
            lease_expires_ms: held.lease_expires_ms,
        }),
        Answer::Lost(lost) => Err(OwnershipError::Lost {
            range: range_of(lost.range)?,
        }),
        Answer::Released(_) | Answer::Rows(_) => Err(store_error("zerg answered another call")),
    }
}

impl ZergOwnership {
    /// The store at `url`, called with the fleet `token`.
    #[must_use]
    pub fn new(url: String, token: String) -> Self {
        Self {
            client: Client::with_timeout(CALL_TIMEOUT),
            url,
            token,
        }
    }

    /// Sends `call`, and reads the answer. Any status but 200 is a store
    /// error, so the fleet keeps its local lease and tries again.
    async fn send(&self, call: Value) -> Result<Answer, OwnershipError> {
        let response = self
            .client
            .post(&self.url)
            .header("authorization", format!("Bearer {}", self.token))
            .json(&call)
            .send()
            .await
            .map_err(store_error)?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text();
            let reason: String = text.trim().chars().take(200).collect();
            return Err(store_error(format!("zerg answered {status}: {reason}")));
        }
        response.json::<Answer>().map_err(store_error)
    }
}

/// A duration in milliseconds, saturating.
fn millis(ttl: Duration) -> i64 {
    i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX)
}

impl SlotOwnershipStore for ZergOwnership {
    fn claim<'a>(
        &'a self,
        range: SlotRange,
        owner: &'a OwnerId,
        ttl: Duration,
        floor: u64,
    ) -> BoxFuture<'a, Result<Grant, OwnershipError>> {
        Box::pin(async move {
            let call = json!({
                "op": "claim",
                "range": [range.start(), range.end()],
                "owner": owner.as_str(),
                "ttl_ms": millis(ttl),
                "floor": floor,
            });
            decided(self.send(call).await?)
        })
    }

    fn renew<'a>(
        &'a self,
        range: SlotRange,
        owner: &'a OwnerId,
        epoch: FencingToken,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<Grant, OwnershipError>> {
        Box::pin(async move {
            let call = json!({
                "op": "renew",
                "range": [range.start(), range.end()],
                "owner": owner.as_str(),
                "epoch": epoch.get(),
                "ttl_ms": millis(ttl),
            });
            decided(self.send(call).await?)
        })
    }

    fn release<'a>(
        &'a self,
        range: SlotRange,
        owner: &'a OwnerId,
        epoch: FencingToken,
    ) -> BoxFuture<'a, Result<bool, OwnershipError>> {
        Box::pin(async move {
            let call = json!({
                "op": "release",
                "range": [range.start(), range.end()],
                "owner": owner.as_str(),
                "epoch": epoch.get(),
            });
            match self.send(call).await? {
                Answer::Released(released) => Ok(released),
                _ => Err(store_error("zerg answered another call")),
            }
        })
    }

    fn rows(&self) -> BoxFuture<'_, Result<Vec<OwnershipRow>, OwnershipError>> {
        Box::pin(async move {
            match self.send(json!({"op": "rows"})).await? {
                Answer::Rows(rows) => rows
                    .into_iter()
                    .map(|row| {
                        Ok(OwnershipRow {
                            range: range_of(row.range)?,
                            owner: OwnerId::new(row.owner)?,
                            epoch: token_of(row.epoch)?,
                            lease_expires_ms: row.lease_expires_ms,
                        })
                    })
                    .collect(),
                _ => Err(store_error("zerg answered another call")),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(text: &str) -> Answer {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn each_answer_of_zerg_reads_as_the_table_decides() {
        let grant = decided(answer(
            r#"{"granted":{"range":[0,16383],"epoch":3,"lease_expires_ms":9,"fresh":true}}"#,
        ))
        .unwrap();
        assert_eq!(grant.range, SlotRange::ALL);
        assert_eq!(grant.epoch.get(), 3);
        assert!(grant.fresh);
        let held = decided(answer(
            r#"{"held":{"range":[0,16383],"owner":"lg-old","lease_expires_ms":9}}"#,
        ));
        assert!(matches!(held, Err(OwnershipError::Held { ref owner, .. }) if owner == "lg-old"));
        let lost = decided(answer(r#"{"lost":{"range":[0,16383]}}"#));
        assert!(matches!(lost, Err(OwnershipError::Lost { .. })));
        assert!(matches!(
            decided(answer(r#"{"released":true}"#)),
            Err(OwnershipError::Store(_))
        ));
        assert!(matches!(
            decided(answer(
                r#"{"granted":{"range":[0,16383],"epoch":0,"lease_expires_ms":9,"fresh":true}}"#
            )),
            Err(OwnershipError::Store(_))
        ));
        assert!(matches!(
            decided(answer(
                r#"{"granted":{"range":[5,4],"epoch":1,"lease_expires_ms":9,"fresh":true}}"#
            )),
            Err(OwnershipError::InvalidRange(_))
        ));
    }

    #[test]
    fn the_store_hides_its_token() {
        let store = ZergOwnership::new(
            String::from("https://zerg/fleet/ownership"),
            String::from("secret"),
        );
        let shown = format!("{store:?}");
        assert!(!shown.contains("secret"), "{shown}");
    }
}
