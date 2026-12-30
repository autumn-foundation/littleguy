//! The San Mateo grant that each provider call goes through (ADR
//! `calls-through-a-grant`).
//!
//! [`Callers`] holds the grant of the owner, and a child of it that only
//! reads. A run that no person watches gets the child, so San Mateo refuses
//! a write there also when a gate of lg fails. San Mateo writes each call to
//! the call log of its grant.
//!
//! In the local mode, lg mints the grant itself ([`LocalGrant`]) and
//! keeps its token sealed in the San Mateo store. In the remote mode, zerg
//! mints it, and lg only narrows it.

use std::sync::Arc;

use autumn_harvest_agent::{AgentError, AuthorizationRequest};
use littleguy_core::grant_reach::Reach;
use littleguy_core::provider_path;
use littleguy_core::refusal::{refused, unsure};
use littleguy_stores::san_mateo::SanMateoStore;
use san_mateo::caller::{GrantCaller, ProviderCaller, needs_connection};
use san_mateo::service::{GrantCreated, GrantSpec, NarrowSpec};
use san_mateo::store::{GrantIntegration, GrantRow};
use san_mateo::{Error, KeyRing, ProxyRequest, ProxyResponse, SanMateo, Secret, policy};
use tokio::sync::Mutex;

use super::{ENVIRONMENT, missing};

/// The name of the grant that lg mints.
pub const GRANT_NAME: &str = "lg";

/// The name of the child that only reads.
const READ_NAME: &str = "lg reads";

/// One day, in milliseconds.
const DAY_MS: u64 = 24 * 60 * 60 * 1_000;

/// The life of the grant that lg mints. San Mateo allows 366 days at most.
const GRANT_LIFE_MS: u64 = 365 * DAY_MS;

/// lg mints a new grant at a start when the old one has less life left.
const RENEW_BEFORE_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

/// The life of the child that only reads. A new one costs one call, so a
/// short life keeps few live tokens.
const READ_LIFE_MS: u64 = 7 * DAY_MS;

/// Binds the sealed token to its use.
fn token_aad() -> Vec<u8> {
    san_mateo::crypto::aad(&["littleguy/grant/v1", ENVIRONMENT])
}

/// The grant list of `keys`, all with `write`.
fn listed(keys: &[String], write: bool) -> Vec<GrantIntegration> {
    keys.iter()
        .map(|key| GrantIntegration {
            key: key.clone(),
            write,
        })
        .collect()
}

/// Whether `error` says that the grant of the caller works no longer. San
/// Mateo checks the grant first, so such a call never reached the provider.
const fn ended(error: &Error) -> bool {
    matches!(
        error,
        Error::GrantRefused(policy::GRANT_REVOKED | policy::GRANT_EXPIRED)
            | Error::UnknownGrant(_)
            | Error::Unauthorized(_)
    )
}

/// The grant of the local mode: how to find it, and how to mint it.
pub struct LocalGrant {
    /// The San Mateo of the daemon.
    pub san: SanMateo,
    /// The store that keeps the sealed token.
    pub store: SanMateoStore,
    /// The ring that seals the token.
    pub keys: KeyRing,
    /// The end user of the grant.
    pub owner: String,
    /// The integrations of the config.
    pub integrations: Vec<String>,
    /// Whether the grant refuses a call with no purpose.
    pub require_purpose: bool,
}

impl LocalGrant {
    /// The kept grant when it still fits, or a new one.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails, or San Mateo refuses the
    /// grant.
    async fn caller(&self) -> Result<Arc<dyn ProviderCaller>, Error> {
        let token = match self.kept().await? {
            Some(token) => token,
            None => self.mint().await?,
        };
        Ok(Arc::new(GrantCaller::new(self.san.clone(), token)))
    }

    /// The token of the kept grant, when it opens and its grant still
    /// fits the config. A token that another key sealed, or whose lookup
    /// hash changed with the ring, does not fit.
    async fn kept(&self) -> Result<Option<Secret>, Error> {
        let Some(sealed) = self.store.kept_grant().await? else {
            return Ok(None);
        };
        let Some(token) = self
            .keys
            .open(&sealed, &token_aad())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
        else {
            return Ok(None);
        };
        match self.san.grant_by_token(&token).await {
            Ok(row) if self.fits(&row) => Ok(Some(Secret::new(token))),
            Ok(_) | Err(Error::Unauthorized(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether `row` is live, has the owner, and lists each integration of
    /// the config and no other. It must require a purpose when the config
    /// says so.
    fn fits(&self, row: &GrantRow) -> bool {
        let mut has: Vec<&str> = row.integrations.iter().map(|i| i.key.as_str()).collect();
        let mut wants: Vec<&str> = self.integrations.iter().map(String::as_str).collect();
        has.sort_unstable();
        wants.sort_unstable();
        let left = row.expires_at.timestamp_millis() - jiff::Timestamp::now().as_millisecond();
        row.revoked_at.is_none()
            && row.end_user_id == self.owner
            && has == wants
            && row.require_purpose == self.require_purpose
            && row.integrations.iter().all(|i| i.write)
            && left > RENEW_BEFORE_MS
    }

    /// Revokes each older grant of lg, mints a new one and keeps its token
    /// sealed. A crash before the keep leaves a grant whose token no one
    /// holds. The next mint revokes it.
    async fn mint(&self) -> Result<Secret, Error> {
        for old in self.san.list_grants(ENVIRONMENT).await? {
            if old.parent_id.is_none() && old.display_name == GRANT_NAME && old.revoked_at.is_none()
            {
                self.san.revoke_grant(ENVIRONMENT, old.id).await?;
            }
        }
        let made = create(
            &self.san,
            &self.owner,
            &self.integrations,
            self.require_purpose,
        )
        .await?;
        let sealed = self
            .keys
            .seal(made.token.expose().as_bytes(), &token_aad())?;
        self.store.keep_grant(sealed).await?;
        tracing::info!(grant = %made.grant.id, "lg minted its San Mateo grant");
        Ok(made.token)
    }
}

/// A fresh grant of `san` for `owner` over `keys`, all with write.
async fn create(
    san: &SanMateo,
    owner: &str,
    keys: &[String],
    require_purpose: bool,
) -> Result<GrantCreated, Error> {
    let spec = GrantSpec {
        display_name: String::from(GRANT_NAME),
        end_user_id: owner.to_owned(),
        integrations: listed(keys, true),
        expires_in_ms: GRANT_LIFE_MS,
        max_uses: None,
        require_purpose,
    };
    san.create_grant(ENVIRONMENT, spec).await
}

/// The two grants, as the callers of the tools hold them.
struct Held {
    /// The grant of the owner.
    full: Arc<dyn ProviderCaller>,
    /// The child that only reads, once a run needed it.
    read: Option<Arc<dyn ProviderCaller>>,
}

/// Sends each provider call through a grant.
pub struct Callers {
    held: Mutex<Held>,
    keys: Vec<String>,
    /// How to mint the grant again. `None` when a remote mints it.
    local: Option<LocalGrant>,
}

impl std::fmt::Debug for Callers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Callers")
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

impl Callers {
    /// The callers on the grant that lg mints or kept.
    ///
    /// # Errors
    ///
    /// Returns an error when the store fails, or San Mateo refuses the
    /// grant.
    pub async fn local(grant: LocalGrant) -> Result<Self, Error> {
        Ok(Self {
            held: Mutex::new(Held {
                full: grant.caller().await?,
                read: None,
            }),
            keys: grant.integrations.clone(),
            local: Some(grant),
        })
    }

    /// The callers on the grant of `full`, which another San Mateo made,
    /// for the integrations `keys`.
    #[must_use]
    pub fn remote(full: Arc<dyn ProviderCaller>, keys: Vec<String>) -> Self {
        Self {
            held: Mutex::new(Held { full, read: None }),
            keys,
            local: None,
        }
    }

    /// The callers on a new grant of `san`, a San Mateo in memory that ends
    /// with the process.
    ///
    /// # Errors
    ///
    /// Returns an error when San Mateo refuses the grant.
    pub async fn in_memory(san: SanMateo, owner: &str, keys: Vec<String>) -> Result<Self, Error> {
        let made = create(&san, owner, &keys, false).await?;
        Ok(Self::remote(
            Arc::new(GrantCaller::new(san, made.token)),
            keys,
        ))
    }

    /// Mints the grant again, when lg is the one that mints it.
    async fn renew(&self, held: &mut Held) -> Result<bool, Error> {
        let Some(local) = &self.local else {
            return Ok(false);
        };
        held.full = local.caller().await?;
        held.read = None;
        Ok(true)
    }

    /// Narrows the grant of the owner to a child that only reads.
    async fn narrowed(&self, held: &mut Held) -> Result<Arc<dyn ProviderCaller>, Error> {
        let spec = || NarrowSpec {
            display_name: String::from(READ_NAME),
            integrations: Some(listed(&self.keys, false)),
            expires_in_ms: Some(READ_LIFE_MS),
            max_uses: None,
            // A child of a grant that requires a purpose requires one too.
            require_purpose: false,
        };
        let child = match held.full.narrow(spec()).await {
            Err(error) if ended(&error) && self.renew(held).await? => {
                held.full.narrow(spec()).await?
            }
            other => other?,
        };
        held.read = Some(Arc::clone(&child));
        Ok(child)
    }

    /// The caller for `reach`. It narrows on the first call of a run that
    /// only reads.
    async fn caller(&self, reach: Reach) -> Result<Arc<dyn ProviderCaller>, Error> {
        let mut held = self.held.lock().await;
        match reach {
            Reach::Full => Ok(Arc::clone(&held.full)),
            Reach::Read => match &held.read {
                Some(child) => Ok(Arc::clone(child)),
                None => self.narrowed(&mut held).await,
            },
        }
    }

    /// A caller for `reach` in place of `old`, whose grant ended. `None`
    /// when lg cannot make one: only the remote gives a new grant of the
    /// owner.
    async fn replacement(
        &self,
        reach: Reach,
        old: &Arc<dyn ProviderCaller>,
    ) -> Result<Option<Arc<dyn ProviderCaller>>, Error> {
        let mut held = self.held.lock().await;
        let current = match reach {
            Reach::Full => Some(&held.full),
            Reach::Read => held.read.as_ref(),
        };
        // Another call can have made the new caller already.
        if let Some(current) = current
            && !Arc::ptr_eq(current, old)
        {
            return Ok(Some(Arc::clone(current)));
        }
        let next = match reach {
            Reach::Full => self.renew(&mut held).await?.then(|| Arc::clone(&held.full)),
            Reach::Read => Some(self.narrowed(&mut held).await?),
        };
        drop(held);
        Ok(next)
    }

    /// Sends `request` to `integration` through the grant for `reach`.
    /// `what` names the account in the text when none is connected, and
    /// `place` names the provider when the call does not reach it. The call
    /// carries the purpose of the tool call that runs (ADR
    /// `a-provider-call-says-why`).
    ///
    /// With no connection, the call asks for one (ADR
    /// `a-call-waits-for-a-connect`). An attended run then waits for the
    /// owner, and a run that cannot wait reads the reason. The request
    /// holds no link, because the request goes into the history.
    ///
    /// The path goes after a base URL that names `integration`. So a path
    /// that a URL parser reads as a path above that base is refused here, for
    /// each caller, before a grant sees it.
    ///
    /// # Errors
    ///
    /// Returns a refusal for a path that leaves its integration and for a
    /// grant that refuses the call, `authorization_required` with no
    /// connection, and a tool error for each other failure.
    pub async fn send(
        &self,
        reach: Reach,
        integration: &str,
        mut request: ProxyRequest,
        what: &str,
        place: &str,
    ) -> Result<ProxyResponse, AgentError> {
        let why = |error: &Error| format!("the call did not reach {place}: {error}");
        if !provider_path::stays(&request.endpoint) {
            return Err(refused(format!(
                "the call did not go to {place}: its path has a . or .. segment, a space or \
                 a control character, so it could leave {place}"
            )));
        }
        request.purpose = crate::purpose::current();
        let mut caller = self.caller(reach).await.map_err(|e| refused(why(&e)))?;
        let mut answer = caller.call(integration, request.clone()).await;
        if let Err(error) = &answer
            && ended(error)
            && let Some(next) = self
                .replacement(reach, &caller)
                .await
                .map_err(|e| refused(why(&e)))?
        {
            caller = next;
            answer = caller.call(integration, request).await;
        }
        let error = match answer {
            Ok(answer) => return Ok(answer),
            Err(error) => error,
        };
        if needs_connection(&error)
            && caller
                .connect_link(integration)
                .await
                .is_ok_and(|link| link.is_some())
        {
            return Err(AgentError::authorization_required(
                AuthorizationRequest::new(integration).reason(missing(integration, what)),
            ));
        }
        // San Mateo checks the grant before it sends the call. Any other
        // error can come after the provider took it.
        Err(
            if ended(&error) || matches!(error, Error::GrantRefused(_)) {
                refused(why(&error))
            } else {
                unsure(why(&error))
            },
        )
    }
}
