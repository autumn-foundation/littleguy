//! The local owner's Sign in with `ChatGPT` session.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use autumn_harvest_agent::{AgentError, ErrorKind};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use reqwest::{RequestBuilder, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::http::{credential_client, read_body};

const ISSUER: &str = "https://auth.openai.com";
const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const RESOURCE: &str = "https://api.openai.com/v1";
const REGISTER: &str = "dynamic_agent_client";
const PLAN: &str = "chatgpt.tokens.use.direct";
const OAUTH_TIMEOUT: Duration = Duration::from_secs(25);
const RECORD_LIMIT: u64 = 128 * 1024;

/// The variable that holds the token of a relay, such as zerg. The relay
/// holds the plan grant of the owner and adds it to each call, so `lg`
/// sends this token and never a `ChatGPT` credential.
pub const RELAY_TOKEN_VAR: &str = "LG_CHATGPT_PLAN_TOKEN";

/// The `kind` of a grant that [`Session::hand_off`] writes.
pub const GRANT_KIND: &str = "littleguy.chatgpt-plan.grant";

/// The `version` of a grant that [`Session::hand_off`] writes. A reader
/// refuses a version it does not know.
pub const GRANT_VERSION: u32 = 1;

/// One owner-scoped credential directory.
#[derive(Debug)]
pub struct Session(PathBuf);

/// Where a plan call gets its access.
pub enum Grant {
    /// The session of the local owner. `lg` refreshes it.
    Local(Session),
    /// A relay that holds the grant and adds it to each call. `lg` never
    /// refreshes it.
    Relay {
        /// The base of the Responses API on the relay, such as
        /// `https://zerg.example.com/llm/chatgpt-plan/v1`.
        base: String,
        /// The token of the relay.
        token: String,
    },
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(session) => f.debug_tuple("Local").field(session).finish(),
            // The token never reaches a log.
            Self::Relay { base, .. } => f
                .debug_struct("Relay")
                .field("base", base)
                .finish_non_exhaustive(),
        }
    }
}

impl From<Session> for Grant {
    fn from(session: Session) -> Self {
        Self::Local(session)
    }
}

impl Grant {
    /// A grant that a relay at `base` holds, reached with `token`.
    ///
    /// # Errors
    ///
    /// An error if `base` or `token` is blank, or `base` is not an HTTP URL.
    pub fn relay(base: &str, token: &str) -> Result<Self, AgentError> {
        let base = base.trim().trim_end_matches('/');
        let token = token.trim();
        let parsed =
            Url::parse(base).map_err(|_| config("the ChatGPT plan relay URL is not valid"))?;
        if !matches!(parsed.scheme(), "https" | "http") {
            return Err(config("the ChatGPT plan relay URL is not an HTTP URL"));
        }
        if token.is_empty() {
            return Err(config("the ChatGPT plan relay needs a token"));
        }
        Ok(Self::Relay {
            base: base.to_owned(),
            token: token.to_owned(),
        })
    }

    /// Check that the grant can serve a call without contacting anyone.
    ///
    /// # Errors
    ///
    /// An error if the local owner has not connected their plan.
    pub fn require_connection(&self) -> Result<(), AgentError> {
        match self {
            Self::Local(session) => session.require_connection(),
            Self::Relay { .. } => Ok(()),
        }
    }

    /// The base of the Responses API and the bearer token of one call.
    pub(super) async fn access(&self) -> Result<(String, String), AgentError> {
        match self {
            Self::Local(session) => Ok((RESOURCE.to_owned(), session.access_token().await?)),
            Self::Relay { base, token } => Ok((base.clone(), token.clone())),
        }
    }
}

/// The grant as [`Session::hand_off`] writes it. Zerg reads this shape.
#[derive(Serialize)]
struct Export<'a> {
    kind: &'static str,
    version: u32,
    client_id: &'a str,
    subject: &'a str,
    access_token: &'a str,
    refresh_token: &'a str,
    scopes: &'a str,
    expires_at: u64,
}

#[derive(Serialize, Deserialize)]
struct Record {
    client_id: String,
    subject: String,
    access_token: String,
    refresh_token: String,
    scopes: String,
    expires_at: u64,
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    scope: Option<String>,
    token_type: String,
    expires_in: u64,
}

#[derive(Deserialize)]
struct Identity {
    sub: String,
    iat: u64,
    nonce: String,
}

fn config(message: &'static str) -> AgentError {
    AgentError::new(ErrorKind::Config, message)
}

fn auth(message: &'static str) -> AgentError {
    AgentError::new(ErrorKind::Authentication, message)
}

fn bad_storage() -> AgentError {
    config("cannot read or write the private Littleguy ChatGPT session")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The lock of the session folder. The drop unlocks the file: a close alone
/// does not, while a child between its fork and its exec has a copy of it.
struct SessionLock(File);

impl Drop for SessionLock {
    fn drop(&mut self) {
        // The close that follows ends the lock too, once no copy is open.
        let _ = self.0.unlock();
    }
}

impl Session {
    /// Find the local session under the OS user's configuration directory.
    ///
    /// # Errors
    ///
    /// An error if there is no usable configuration directory.
    pub fn local() -> Result<Self, AgentError> {
        let folder = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        // On Windows, the config of a user lives in their roaming profile.
        let root = folder("XDG_CONFIG_HOME")
            .or_else(|| folder("APPDATA").filter(|_| cfg!(windows)))
            .or_else(|| folder("HOME").map(|home| home.join(".config")))
            .filter(|path| path.is_absolute())
            .ok_or_else(|| config("ChatGPT plan needs an absolute configuration directory"))?;
        Ok(Self(root.join("littleguy").join("chatgpt-plan")))
    }

    /// Check that a local plan grant exists without contacting OpenAI.
    ///
    /// # Errors
    ///
    /// An error if the owner has not connected their plan.
    pub fn require_connection(&self) -> Result<(), AgentError> {
        self.connected_record()?.check_plan()
    }

    fn connected_record(&self) -> Result<Record, AgentError> {
        self.read()?
            .ok_or_else(|| auth("run lg chatgpt-login before selecting the ChatGPT plan model"))
    }

    fn lock(&self) -> Result<SessionLock, AgentError> {
        let mut folder = fs::DirBuilder::new();
        folder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder.create(&self.0).map_err(|_| bad_storage())?;
        self.check_directory()?;
        let path = self.0.join("session.lock");
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let lock = options.open(path).map_err(|_| bad_storage())?;
        let meta = lock.metadata().map_err(|_| bad_storage())?;
        if !meta.is_file() || !private(&meta) {
            return Err(bad_storage());
        }
        lock.try_lock().map_err(|_| {
            config("another Littleguy process is signing in or refreshing the ChatGPT session")
        })?;
        Ok(SessionLock(lock))
    }

    fn check_directory(&self) -> Result<bool, AgentError> {
        match fs::symlink_metadata(&self.0) {
            Ok(dir) if dir.is_dir() && private(&dir) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            _ => Err(bad_storage()),
        }
    }

    fn read(&self) -> Result<Option<Record>, AgentError> {
        if !self.check_directory()? {
            return Ok(None);
        }
        read_private(&self.0.join("session.json"))?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| bad_storage()))
            .transpose()
    }

    fn write(&self, record: &Record) -> Result<(), AgentError> {
        let bytes = serde_json::to_vec(record).map_err(|_| bad_storage())?;
        write_private(&self.0, "session.json", &bytes)
    }

    /// Hands the grant of this session to `write` as one line of JSON, then
    /// forgets it on this host.
    ///
    /// A refresh rotates the refresh token, so two holders of one grant
    /// break each other at the first refresh. After a hand-off only the
    /// receiver, such as zerg, refreshes the grant. The host ID stays, so
    /// a later sign-in here keeps the same client registration.
    ///
    /// # Errors
    ///
    /// An error if the owner has not connected their plan, the plan scope
    /// is missing, or `write` fails. The session stays when `write` fails.
    pub fn hand_off(
        &self,
        write: impl FnOnce(&str) -> std::io::Result<()>,
    ) -> Result<(), AgentError> {
        let _lock = self.lock()?;
        let record = self.connected_record()?;
        record.check_plan()?;
        let text = serde_json::to_string(&Export {
            kind: GRANT_KIND,
            version: GRANT_VERSION,
            client_id: &record.client_id,
            subject: &record.subject,
            access_token: &record.access_token,
            refresh_token: &record.refresh_token,
            scopes: &record.scopes,
            expires_at: record.expires_at,
        })
        .map_err(|_| bad_storage())?;
        write(&text)
            .map_err(|_| config("the ChatGPT grant was not written; it stays on this host"))?;
        self.forget()
    }

    /// Removes the session file, so this host holds no grant.
    fn forget(&self) -> Result<(), AgentError> {
        match fs::remove_file(self.0.join("session.json")) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(bad_storage()),
        }
        sync_folder(&self.0)
    }

    fn host(&self) -> Result<String, AgentError> {
        if let Some(bytes) = read_private(&self.0.join("host-id"))? {
            return String::from_utf8(bytes).map_err(|_| bad_storage());
        }
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| config("cannot generate a ChatGPT host ID"))?;
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let host = format!("urn:uuid:{}", uuid::Uuid::from_bytes(bytes));
        write_private(&self.0, "host-id", host.as_bytes())?;
        Ok(host)
    }

    pub(super) async fn access_token(&self) -> Result<String, AgentError> {
        let record = self
            .read()?
            .ok_or_else(|| auth("run lg chatgpt-login before selecting the ChatGPT plan model"))?;
        record.check_plan()?;
        if record.expires_at > now().saturating_add(60) {
            return Ok(record.access_token);
        }
        let _lock = self.lock()?;
        let mut record = self
            .read()?
            .ok_or_else(|| auth("run lg chatgpt-login to reconnect"))?;
        record.check_plan()?;
        if record.expires_at <= now().saturating_add(60) {
            let tokens = token_request(&[
                ("grant_type", "refresh_token"),
                ("client_id", &record.client_id),
                ("refresh_token", &record.refresh_token),
                ("resource", RESOURCE),
            ])
            .await?;
            record.replace(tokens)?;
            self.write(&record)?;
            record.check_plan()?;
        }
        Ok(record.access_token)
    }
}

impl Record {
    fn check_plan(&self) -> Result<(), AgentError> {
        if self
            .scopes
            .split_ascii_whitespace()
            .any(|scope| scope == PLAN)
        {
            Ok(())
        } else {
            Err(auth(
                "ChatGPT plan usage was not granted; reconnect in ChatGPT settings",
            ))
        }
    }

    fn replace(&mut self, tokens: Tokens) -> Result<(), AgentError> {
        if !tokens.token_type.eq_ignore_ascii_case("Bearer")
            || tokens.access_token.is_empty()
            || tokens.expires_in == 0
        {
            return Err(auth("OpenAI did not return a usable ChatGPT session"));
        }
        self.access_token = tokens.access_token;
        if let Some(refresh_token) = tokens.refresh_token.filter(|token| !token.is_empty()) {
            self.refresh_token = refresh_token;
        }
        if let Some(scopes) = tokens.scope {
            self.scopes = scopes;
        }
        self.expires_at = now().saturating_add(tokens.expires_in);
        Ok(())
    }
}

/// Syncs the names in `folder`, so a rename or a removal there lasts.
#[cfg(unix)]
fn sync_folder(folder: &Path) -> Result<(), AgentError> {
    File::open(folder)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| bad_storage())
}

/// Windows opens no folder as a file. NTFS keeps its names in its own
/// journal.
#[cfg(windows)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the Unix side can fail, and both share one signature"
)]
const fn sync_folder(_folder: &Path) -> Result<(), AgentError> {
    Ok(())
}

/// Windows has no modes. The session is in the profile of the user, which
/// other users cannot open.
#[cfg(windows)]
const fn private(_meta: &fs::Metadata) -> bool {
    true
}

#[cfg(unix)]
fn private(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    // The six low mode bits grant access to the group or other users.
    meta.uid() == rustix::process::geteuid().as_raw() && meta.mode().trailing_zeros() >= 6
}

fn read_private(path: &Path) -> Result<Option<Vec<u8>>, AgentError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(bad_storage()),
    };
    if !meta.is_file() || !private(&meta) || meta.len() > RECORD_LIMIT {
        return Err(bad_storage());
    }
    let file = File::open(path).map_err(|_| bad_storage())?;
    let mut bytes = Vec::new();
    file.take(RECORD_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| bad_storage())?;
    if bytes.len() as u64 > RECORD_LIMIT {
        return Err(bad_storage());
    }
    Ok(Some(bytes))
}

fn write_private(folder: &Path, name: &str, bytes: &[u8]) -> Result<(), AgentError> {
    let mut temp = tempfile::NamedTempFile::new_in(folder).map_err(|_| bad_storage())?;
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|_| bad_storage())?;
    temp.persist(folder.join(name)).map_err(|_| bad_storage())?;
    sync_folder(folder)
}

fn random() -> Result<String, AgentError> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| config("cannot generate ChatGPT OAuth randomness"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

async fn json_request<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, AgentError> {
    let response = request.timeout(OAUTH_TIMEOUT).send().await.map_err(|_| {
        AgentError::new(
            ErrorKind::Transport,
            "the ChatGPT session endpoint did not respond",
        )
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(AgentError::new(
            crate::http::error_kind(status.as_u16()),
            format!(
                "the ChatGPT session endpoint declined the request (HTTP {status}); check access or sign in again"
            ),
        ));
    }
    let text = read_body(response).await?;
    serde_json::from_str(&text)
        .map_err(|_| auth("OpenAI returned an invalid ChatGPT session response"))
}

async fn token_request(fields: &[(&str, &str)]) -> Result<Tokens, AgentError> {
    let body = form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields.iter().copied())
        .finish();
    json_request(
        credential_client()?
            .post(TOKEN_URL)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body),
    )
    .await
}

async fn identity(raw: &str, client_id: &str, nonce: &str) -> Result<Identity, AgentError> {
    let invalid = || auth("OpenAI did not return a valid ChatGPT identity");
    let header = decode_header(raw).map_err(|_| invalid())?;
    let kid = header
        .kid
        .filter(|kid| !kid.is_empty())
        .ok_or_else(invalid)?;
    if header.alg != Algorithm::RS256 {
        return Err(invalid());
    }
    let keys: JwkSet =
        json_request(credential_client()?.get(format!("{ISSUER}/.well-known/jwks.json"))).await?;
    let key = DecodingKey::from_jwk(keys.find(&kid).ok_or_else(invalid)?).map_err(|_| invalid())?;
    let mut validation = Validation::new(Algorithm::RS256);
    validation.leeway = 5;
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[client_id]);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    let claims = decode::<Identity>(raw, &key, &validation)
        .map_err(|_| invalid())?
        .claims;
    if claims.sub.trim().is_empty() || claims.nonce != nonce || claims.iat > now().saturating_add(5)
    {
        return Err(invalid());
    }
    Ok(claims)
}

fn callback(
    target: &str,
    redirect: &Url,
    state: &str,
) -> Option<Result<(String, Option<String>), AgentError>> {
    if !target.starts_with('/') || target.starts_with("//") {
        return None;
    }
    let url = redirect.join(target).ok()?;
    if url.path() != redirect.path() || url.origin() != redirect.origin() {
        return None;
    }
    let one = |key: &str| {
        let mut parts = url.query_pairs().filter(|(name, _)| name == key);
        let value = parts.next()?.1.into_owned();
        (parts.next().is_none() && !value.is_empty()).then_some(value)
    };
    if one("state").as_deref() != Some(state) {
        return None;
    }
    if one("error").is_some() {
        return Some(Err(auth("ChatGPT sign-in was declined")));
    }
    Some(
        one("code")
            .map(|code| (code, one("client_id")))
            .ok_or_else(|| auth("ChatGPT did not return an authorization code")),
    )
}

async fn receive(
    listener: &TcpListener,
    redirect: &Url,
    state: &str,
) -> Result<(String, Option<String>), AgentError> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|_| config("cannot read the ChatGPT callback"))?;
        let result = tokio::time::timeout(Duration::from_secs(2), async {
            let mut line = Vec::new();
            let mut byte = [0_u8; 1];
            while line.len() < 8192 && stream.read_exact(&mut byte).await.is_ok() {
                if byte[0] == b'\n' {
                    break;
                }
                line.push(byte[0]);
            }
            let mut parts = std::str::from_utf8(&line).ok()?.split_ascii_whitespace();
            if parts.next()? != "GET" {
                return None;
            }
            callback(parts.next()?, redirect, state)
        })
        .await
        .ok()
        .flatten();
        let (status, body) = if result.as_ref().is_some_and(Result::is_ok) {
            (
                "200 OK",
                "Return to your Littleguy terminal to finish sign-in.",
            )
        } else {
            ("400 Bad Request", "No valid Littleguy sign-in callback.")
        };
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ =
            tokio::time::timeout(Duration::from_secs(2), stream.write_all(reply.as_bytes())).await;
        if let Some(result) = result {
            return result;
        }
    }
}

/// Connect the local owner after consent in their browser.
///
/// # Errors
///
/// An error if storage, the callback, identity, or plan consent fails.
pub async fn login(session: &Session, show: impl FnOnce(&Url)) -> Result<(), AgentError> {
    let _lock = session.lock()?;
    let previous = session.read()?;
    let host = session.host()?;
    let registered = previous
        .as_ref()
        .map_or(REGISTER, |record| record.client_id.as_str());
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|_| config("cannot open a loopback ChatGPT callback"))?;
    let address = listener
        .local_addr()
        .map_err(|_| config("cannot read the ChatGPT callback address"))?;
    let redirect = Url::parse(&format!("http://{address}/auth/callback"))
        .map_err(|_| config("cannot build the ChatGPT callback address"))?;
    let state = random()?;
    let nonce = random()?;
    let verifier = random()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut url = Url::parse(&format!("{ISSUER}/api/accounts/authorize"))
        .map_err(|_| config("cannot build the ChatGPT sign-in URL"))?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", registered),
        ("response_type", "code"),
        ("redirect_uri", redirect.as_str()),
        (
            "scope",
            "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
        ),
        ("resource", RESOURCE),
        ("state", &state),
        ("nonce", &nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("ext_agent_host_id", &host),
    ]);
    if registered == REGISTER {
        url.query_pairs_mut()
            .append_pair("agent_name_hint", "Littleguy");
    }
    show(&url);
    let (code, issued) = tokio::time::timeout(
        Duration::from_secs(300),
        receive(&listener, &redirect, &state),
    )
    .await
    .map_err(|_| auth("ChatGPT sign-in expired"))??;
    let client_id = match (registered, issued) {
        (REGISTER, Some(issued)) if issued.starts_with("oaiapp_") => issued,
        (REGISTER, _) => return Err(auth("ChatGPT did not issue a client registration")),
        (saved, Some(issued)) if issued != saved => {
            return Err(auth("ChatGPT changed the client registration"));
        }
        (saved, _) => saved.to_owned(),
    };
    let tokens = token_request(&[
        ("grant_type", "authorization_code"),
        ("client_id", &client_id),
        ("code", &code),
        ("code_verifier", &verifier),
        ("redirect_uri", redirect.as_str()),
        ("resource", RESOURCE),
    ])
    .await?;
    let identity = identity(
        tokens
            .id_token
            .as_deref()
            .ok_or_else(|| auth("ChatGPT identity is missing"))?,
        &client_id,
        &nonce,
    )
    .await?;
    if previous.is_some_and(|record| record.subject != identity.sub) {
        return Err(auth(
            "sign in with the ChatGPT account already connected to this Littleguy",
        ));
    }
    let mut record = Record {
        client_id,
        subject: identity.sub,
        access_token: String::new(),
        refresh_token: String::new(),
        scopes: String::new(),
        expires_at: 0,
    };
    record.replace(tokens)?;
    record.check_plan()?;
    if record.refresh_token.is_empty() {
        return Err(auth("ChatGPT did not grant a renewable session"));
    }
    session.write(&record)
}

#[derive(Deserialize)]
struct ModelList {
    models: Vec<Model>,
}

#[derive(Deserialize)]
struct Model {
    slug: String,
    visibility: String,
}

/// List model slugs available to the signed-in account.
///
/// # Errors
///
/// An error if the plan is unavailable or the model list cannot be read.
pub async fn models(grant: &Grant) -> Result<Vec<String>, AgentError> {
    let (base, token) = grant.access().await?;
    let list: ModelList = json_request(
        credential_client()?
            .get(format!("{base}/models"))
            .bearer_auth(token),
    )
    .await?;
    Ok(list
        .models
        .into_iter()
        .filter(|model| model.visibility == "list")
        .map(|model| model.slug)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn private_storage_serializes_updates_and_refuses_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let session = Session(temp.path().join("session"));
        let lock = session.lock().unwrap();
        assert!(session.lock().is_err());
        let first = session.host().unwrap();
        drop(lock);
        assert!(session.lock().is_ok());
        assert_eq!(first, session.host().unwrap());
        let path = session.0.join("host-id");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/dev/null", path).unwrap();
        assert!(session.host().is_err());
    }

    #[test]
    fn callback_requires_matching_origin_path_and_single_state() {
        let url = Url::parse("http://127.0.0.1:123/auth/callback").unwrap();
        assert!(
            callback(
                "//outside.example/auth/callback?state=ok&code=c",
                &url,
                "ok"
            )
            .is_none()
        );
        assert!(callback("/auth/callback?state=ok&state=no&code=c", &url, "ok").is_none());
        assert!(callback("/wrong?state=ok&code=c", &url, "ok").is_none());
        let (code, client) = callback(
            "/auth/callback?state=ok&code=c&client_id=oaiapp_test",
            &url,
            "ok",
        )
        .unwrap()
        .unwrap();
        assert_eq!(code, "c");
        assert_eq!(client.as_deref(), Some("oaiapp_test"));
    }

    #[test]
    fn refresh_replaces_rotating_token_and_cannot_restore_removed_scope() {
        let mut record = Record {
            client_id: "client".into(),
            subject: "sub".into(),
            access_token: "old".into(),
            refresh_token: "old-refresh".into(),
            scopes: PLAN.into(),
            expires_at: 0,
        };
        record
            .replace(Tokens {
                access_token: "new".into(),
                refresh_token: Some("new-refresh".into()),
                id_token: None,
                scope: Some("profile".into()),
                token_type: "Bearer".into(),
                expires_in: 3600,
            })
            .unwrap();
        assert_eq!(record.refresh_token, "new-refresh");
        assert!(record.check_plan().is_err());
    }

    /// The copy stands for the one that a child has between its fork and
    /// its exec.
    #[test]
    fn a_dropped_session_lock_is_free_while_a_copy_of_its_file_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session(dir.path().join("session"));
        let lock = session.lock().unwrap();
        let _copy = lock.0.try_clone().unwrap();
        assert!(session.lock().is_err(), "it is held");
        drop(lock);
        session.lock().unwrap();
    }

    fn connected(dir: &Path, scopes: &str) -> Session {
        let session = Session(dir.join("session"));
        let _lock = session.lock().unwrap();
        session
            .write(&Record {
                client_id: "oaiapp_fixture".into(),
                subject: "sub".into(),
                access_token: "access-fixture".into(),
                refresh_token: "refresh-fixture".into(),
                scopes: scopes.into(),
                expires_at: 1_900_000_000,
            })
            .unwrap();
        session
    }

    #[test]
    fn a_hand_off_writes_the_grant_and_forgets_it_here() {
        let temp = tempfile::tempdir().unwrap();
        let session = connected(temp.path(), &format!("openid {PLAN}"));
        let host = session.host().unwrap();
        let mut written = String::new();
        session
            .hand_off(|text| {
                written = text.to_owned();
                Ok(())
            })
            .unwrap();
        let grant: serde_json::Value = serde_json::from_str(&written).unwrap();
        assert_eq!(grant["kind"], GRANT_KIND);
        assert_eq!(grant["version"], GRANT_VERSION);
        assert_eq!(grant["client_id"], "oaiapp_fixture");
        assert_eq!(grant["refresh_token"], "refresh-fixture");
        assert_eq!(grant["access_token"], "access-fixture");
        assert_eq!(grant["scopes"], format!("openid {PLAN}"));
        assert_eq!(grant["expires_at"], 1_900_000_000_u64);
        assert!(!written.contains('\n'));
        // The grant is gone, so nothing on this host refreshes it again.
        assert!(session.require_connection().is_err());
        assert!(session.hand_off(|_| Ok(())).is_err());
        // The host ID stays for a later sign-in.
        assert_eq!(session.host().unwrap(), host);
    }

    #[test]
    fn a_failed_hand_off_keeps_the_session() {
        let temp = tempfile::tempdir().unwrap();
        let session = connected(temp.path(), PLAN);
        let error = session
            .hand_off(|_| Err(std::io::Error::other("closed")))
            .unwrap_err();
        assert!(error.to_string().contains("stays on this host"));
        assert!(session.require_connection().is_ok());
    }

    #[test]
    fn a_hand_off_needs_the_plan_scope() {
        let temp = tempfile::tempdir().unwrap();
        let session = connected(temp.path(), "openid profile");
        let mut called = false;
        assert!(
            session
                .hand_off(|_| {
                    called = true;
                    Ok(())
                })
                .is_err()
        );
        assert!(!called);
        assert!(session.read().unwrap().is_some());
    }

    #[test]
    fn a_relay_grant_needs_a_url_and_a_token_and_hides_the_token() {
        let grant =
            Grant::relay(" https://zerg.example.com/llm/chatgpt-plan/v1/ ", " t0k ").unwrap();
        let Grant::Relay { base, token } = &grant else {
            panic!("not a relay");
        };
        assert_eq!(base, "https://zerg.example.com/llm/chatgpt-plan/v1");
        assert_eq!(token, "t0k");
        assert!(grant.require_connection().is_ok());
        assert!(!format!("{grant:?}").contains("t0k"));
        for (base, token) in [
            ("", "t"),
            ("not a url", "t"),
            ("ftp://zerg.example.com/v1", "t"),
            ("https://zerg.example.com/v1", " "),
        ] {
            assert!(Grant::relay(base, token).is_err(), "{base:?} {token:?}");
        }
    }

    #[tokio::test]
    async fn a_relay_grant_lends_its_token_to_each_call() {
        let grant = Grant::relay("http://127.0.0.1:9/v1", "relay-token").unwrap();
        assert_eq!(
            grant.access().await.unwrap(),
            ("http://127.0.0.1:9/v1".to_owned(), "relay-token".to_owned())
        );
    }
}
