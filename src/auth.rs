//! Sign-in through the Stellar Security Portal.
//!
//! The IDE is an OpenID Connect client of the portal (authorization code with PKCE), in a
//! backend-for-frontend design: the portal's tokens stay on this server, and the browser only
//! holds a random session id in an `HttpOnly` cookie.
//!
//! 1. `GET /auth/login?with=google|discord` keeps a PKCE verifier and a `state` here (and the
//!    state in a short cookie, so the sign-in must finish in the browser that started it), then
//!    sends the browser to the portal's `/api/v1/connect/authorize`.
//!    With `&then=popup` (a page in the portal's frame, which Google won't show inside a frame,
//!    opens the sign-in in a window of its own) a second short cookie says so.
//! 2. The portal (with Google or Discord) sends it back to `/auth/callback?code=...&state=...`.
//!    This server trades the code for tokens at the portal's `/api/v1/connect/token`, asks the
//!    portal who that is (`GET /api/v1/user/0`: the login id, the name, whether it is enabled),
//!    and starts a session. Then it sends the browser to the IDE, or for a popup to
//!    `/signed-in.html`, which tells the page in the frame and closes (frontend/js/signed-in.js).
//! 3. Every 15 minutes of use the server refreshes its tokens and asks the portal again. A login
//!    the portal disabled or removed, or a refresh it refuses, ends the session. The portal only
//!    refreshes tokens that haven't run out yet, so an hour without use ends it too; an open page
//!    asks now and then. When the portal can't be reached, the session goes on for at most an
//!    hour after the last answer.
//!
//! Sign-in is on when `PORTAL_URL` is set, and then builds, tests, Scout runs, the AI assistant
//! and the MCP bridge need it (`AuthState::require`). The editor, the examples, the contract
//! explorer and everything that stays in the browser work without it. The IDE offers Google and
//! Discord only.
//!
//! With `PORTAL_AUTO_SIGN_IN=on`, somebody who is signed in to the portal is signed in here without
//! a click. The IDE's page (frontend/js/portal-sign-in.js) has a hidden page of the portal
//! (`PORTAL_PAGE`) ask the portal for a one-time code:
//! 1. `POST /auth/portal/start` keeps a verifier and a `state` here, the state in a short cookie
//!    too, and gives the page the state and the verifier's challenge.
//! 2. `POST /auth/portal/finish` with the state and the code: this server trades the code and the
//!    verifier at the portal's `/api/v1/connect/ide-identity` for who that is, and starts a session
//!    or confirms the one there is. No portal token is involved.
//!
//! Such a session follows the portal's: the page renews it the same way every 15 minutes and ends
//! it when the person signs out of the portal, and it ends an hour after it was last confirmed.
//!
//! Sessions live in memory (the namespace has no volume), so a restart signs everyone out.
//! Only the login id, the name and whether the portal says the login is an admin's (for the
//! usage page, routes/admin_stats.rs) are kept, never the email address.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use actix_web::{
    cookie::{time::Duration as CookieAge, Cookie, SameSite},
    get, post, web, HttpRequest, HttpResponse,
};
use base64::Engine;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::stats::{self, Event, Outcome};

pub const SESSION_COOKIE: &str = "__Host-soropg_session";
const LOGIN_COOKIE: &str = "__Host-soropg_login";
/// Set while a sign-in started in a popup is under way (`/auth/login?then=popup`).
const POPUP_COOKIE: &str = "__Host-soropg_login_popup";
/// Where a sign-in in a popup ends.
const POPUP_PAGE: &str = "/signed-in.html";

/// What a request that needs sign-in gets without it.
pub const SIGN_IN_REQUIRED: &str =
    "Sign in with Google or Discord to build, test, run Scout and use the AI assistant.";

/// How often a session is checked with the portal while it is used.
const RECHECK_SECS: u64 = 15 * 60;
/// How soon a check the portal didn't answer is tried again.
const RETRY_SECS: u64 = 60;
/// How long a session goes on without an answer from the portal.
const PORTAL_DOWN_GRACE_SECS: u64 = 60 * 60;
/// A check that started this long ago counts as abandoned (its request went away).
const CHECK_STALE_SECS: u64 = 60;
/// Sessions end after this long unused, and after `MAX_AGE_SECS` in any case.
const IDLE_SECS: u64 = 7 * 24 * 60 * 60;
const MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;
const MAX_SESSIONS: usize = 20_000;
/// A sign-in must come back from the portal within this time.
const LOGIN_TTL_SECS: u64 = 5 * 60;
const MAX_PENDING_LOGINS: usize = 20_000;
/// Sign-ins one connection address (for IPv6, one /48 network) may have under way, so it can't
/// use up all of the above.
const MAX_PENDING_LOGINS_PER_ADDRESS: usize = 15;
/// An access token this close to running out counts as run out.
const EXPIRY_MARGIN_SECS: u64 = 60;

/// What a signed-in user's client key starts with; a connection address never does.
pub const USER_KEY_PREFIX: &str = "user:";

/// The portal's page that tells the IDE who is signed in there. The only one, besides the view
/// counter, that the IDE's policy lets it frame (csp.rs).
pub const PORTAL_PAGE: &str = "/ide-signin.html";
/// This IDE's name in the portal's one-time codes.
const PORTAL_AUDIENCE: &str = "stellar-ide";
/// A sign-in from the portal takes a second or two, so it has a minute.
const PORTAL_LOGIN_TTL_SECS: u64 = 60;
/// Each one has a cookie of its own, `<this><the start of its state>`, so two tabs don't disturb
/// each other.
const PORTAL_LOGIN_COOKIE: &str = "__Host-soropg_portal_";
/// How long a session that follows the portal's goes on without being confirmed.
const PORTAL_SESSION_SECS: u64 = 60 * 60;

const PROVIDERS: [&str; 2] = ["google", "discord"];

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Where the portal is and how this IDE is known to it, from the environment.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthConfig {
    /// The portal's address, like `https://stellarsecurityportal.com` (`PORTAL_URL`).
    pub portal: String,
    /// The portal's client id (`PORTAL_CLIENT_ID`, default `SorobanSecurityPortal`).
    pub client_id: String,
    /// This IDE's own address, for the redirect back (`IDE_PUBLIC_URL`).
    pub public_url: String,
    /// The egress proxy (`PORTAL_EGRESS_PROXY`, its Service's `name` or `name:port`): connections
    /// to the portal go to it, and it passes them on by their TLS server name.
    pub egress_proxy: Option<String>,
    /// Sign in whoever is signed in to the portal (`PORTAL_AUTO_SIGN_IN`, `on` or `off`).
    pub auto_sign_in: bool,
}

impl AuthConfig {
    /// None when `PORTAL_URL` isn't set (sign-in off). A value that doesn't fit is an error, so
    /// the server doesn't start half set up.
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let value = |name: &str| get(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let Some(portal) = value("PORTAL_URL") else {
            return Ok(None);
        };
        let portal = base_address("PORTAL_URL", &portal)?;
        let public_url = value("IDE_PUBLIC_URL").ok_or_else(|| {
            "PORTAL_URL is set, so IDE_PUBLIC_URL (this IDE's own address) is needed for the sign-in".to_string()
        })?;
        let public_url = base_address("IDE_PUBLIC_URL", &public_url)?;
        let auto_sign_in = match value("PORTAL_AUTO_SIGN_IN").as_deref() {
            None | Some("off") => false,
            Some("on") => true,
            Some(other) => return Err(format!("PORTAL_AUTO_SIGN_IN must be on or off, not {other:?}")),
        };
        Ok(Some(Self {
            portal,
            client_id: value("PORTAL_CLIENT_ID").unwrap_or_else(|| "SorobanSecurityPortal".to_string()),
            public_url,
            egress_proxy: value("PORTAL_EGRESS_PROXY"),
            auto_sign_in,
        }))
    }

    /// The address of `PORTAL_PAGE`, when signing in from the portal is on.
    pub fn portal_page(&self) -> Option<String> {
        self.auto_sign_in.then(|| format!("{}{PORTAL_PAGE}", self.portal))
    }

    fn redirect_uri(&self) -> String {
        format!("{}/auth/callback", self.public_url)
    }

    fn authorize_url(&self, provider: &str, state: &str, challenge: &str) -> String {
        let query = form_encode(&[
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", &self.redirect_uri()),
            ("response_type", "code"),
            ("scope", "openid offline_access"),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
            ("acr_values", provider),
            ("state", state),
        ]);
        format!("{}/api/v1/connect/authorize?{query}", self.portal)
    }
}

/// An https address with nothing after the host (http only for this machine, in tests).
fn base_address(name: &str, raw: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(raw).map_err(|error| format!("{name} {raw:?} isn't an address: {error}"))?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err(format!("{name} must be an https address, not {raw:?}"));
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() || !url.username().is_empty() {
        return Err(format!("{name} must be just the scheme and the host, like https://example.com, not {raw:?}"));
    }
    Ok(raw.trim_end_matches('/').to_string())
}

/// `application/x-www-form-urlencoded`, for a query or a form body.
fn form_encode(pairs: &[(&str, &str)]) -> String {
    fn encode(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for byte in text.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(byte as char),
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    }
    pairs.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&")
}

/// 64 hex characters from the system's random source.
fn random_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// The S256 PKCE challenge for a verifier.
fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Sessions are looked up by a hash of their id, so the map holds nothing a cookie could be
/// rebuilt from.
fn session_key(id: &str) -> String {
    hex::encode(Sha256::digest(id.as_bytes()))
}

/// Who is signed in.
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub login_id: i64,
    pub name: String,
    /// An admin on the portal.
    pub admin: bool,
}

impl User {
    /// The key for per-user limits (the build queue, the AI assistant's daily allowance).
    pub fn client_key(&self) -> String {
        format!("{USER_KEY_PREFIX}{}", self.login_id)
    }
}

#[derive(Clone)]
struct Tokens {
    access: String,
    refresh: Option<String>,
    id_token: Option<String>,
    access_expires: u64,
}

struct Session {
    user: User,
    /// The portal's tokens, or None for a session that follows the portal's own sign-in.
    tokens: Option<Tokens>,
    created: u64,
    last_used: u64,
    /// When the portal was last asked, or will be asked again (see `RETRY_SECS`).
    checked: u64,
    /// When the portal last confirmed this login.
    confirmed: u64,
    checking_since: Option<u64>,
}

impl Session {
    fn expired(&self, now: u64) -> bool {
        now.saturating_sub(self.last_used) >= IDLE_SECS || now.saturating_sub(self.created) >= MAX_AGE_SECS
    }
}

struct PendingLogin {
    verifier: String,
    address: String,
    created: u64,
}

/// Why the portal didn't give what was asked.
#[derive(Debug)]
enum PortalError {
    /// It answered no: a bad or used code, a refused refresh, a token it doesn't take, a
    /// disabled login.
    Rejected(String),
    /// It couldn't be reached, or answered with something else.
    Unavailable(String),
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_in: Option<u64>,
}

#[derive(Deserialize)]
struct LoginAnswer {
    #[serde(alias = "LoginId", rename = "loginId")]
    login_id: i64,
    #[serde(alias = "FullName", rename = "fullName", default)]
    full_name: Option<String>,
    #[serde(alias = "Login", default)]
    login: Option<String>,
    #[serde(alias = "IsEnabled", rename = "isEnabled")]
    is_enabled: bool,
    /// The portal sends a name ("User", "Admin"). Read as any value, so that a change there
    /// can't stop people from signing in.
    #[serde(alias = "Role", default)]
    role: serde_json::Value,
}

impl LoginAnswer {
    fn user(&self) -> User {
        let name = [self.full_name.as_deref(), self.login.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|name| !name.is_empty())
            .unwrap_or("Portal user");
        User { login_id: self.login_id, name: name.chars().take(80).collect(), admin: self.role == "Admin" }
    }
}

/// The sign-in state: on or off, the sign-ins under way and the sessions.
pub struct AuthState {
    config: Option<AuthConfig>,
    logins: Mutex<HashMap<String, PendingLogin>>,
    /// The sign-ins from the portal under way. Apart from `logins`, so they can't use up the
    /// places of people who sign in with the buttons.
    portal_logins: Mutex<HashMap<String, PendingLogin>>,
    sessions: Mutex<HashMap<String, Session>>,
}

impl AuthState {
    pub fn new(config: Option<AuthConfig>) -> Self {
        Self { config, logins: Mutex::default(), portal_logins: Mutex::default(), sessions: Mutex::default() }
    }

    pub fn from_env() -> Result<Self, String> {
        Ok(Self::new(AuthConfig::from_env()?))
    }

    /// Whether builds, tests, Scout, the AI assistant and the MCP bridge need sign-in.
    pub fn required(&self) -> bool {
        self.config.is_some()
    }

    /// The client key for a request that needs sign-in: the signed-in user's, or, with sign-in
    /// off, the connection address. Without a session, the 401 to send back.
    pub async fn require(&self, req: &HttpRequest) -> Result<String, HttpResponse> {
        if self.config.is_none() {
            return Ok(crate::client_address::client_key(req));
        }
        match self.current_user(req).await {
            Some(user) => {
                stats::record_user(user.login_id);
                Ok(user.client_key())
            }
            None => Err(sign_in_refusal()),
        }
    }

    /// The signed-in user, checked with the portal when it is due.
    pub async fn current_user(&self, req: &HttpRequest) -> Option<User> {
        let config = self.config.as_ref()?;
        let cookie = req.cookie(SESSION_COOKIE)?;
        let key = session_key(cookie.value());
        let now = now_unix();
        let tokens = {
            let mut sessions = self.sessions.lock().ok()?;
            let session = sessions.get_mut(&key)?;
            if session.expired(now) {
                sessions.remove(&key);
                return None;
            }
            let Some(tokens) = session.tokens.clone() else {
                if now.saturating_sub(session.confirmed) >= PORTAL_SESSION_SECS {
                    sessions.remove(&key);
                    return None;
                }
                session.last_used = now;
                return Some(session.user.clone());
            };
            session.last_used = now;
            let checking = session.checking_since.is_some_and(|since| now.saturating_sub(since) < CHECK_STALE_SECS);
            if checking || now.saturating_sub(session.checked) < RECHECK_SECS {
                return Some(session.user.clone());
            }
            session.checking_since = Some(now);
            tokens
        };

        let outcome = recheck(config, tokens, now).await;

        let mut sessions = self.sessions.lock().ok()?;
        let session = sessions.get_mut(&key)?; // signed out meanwhile
        session.checking_since = None;
        if session.tokens.is_none() {
            return Some(session.user.clone()); // It follows the portal's sign-in since then.
        }
        match outcome {
            Ok((user, tokens)) => {
                session.user = user;
                session.tokens = Some(tokens);
                session.checked = now;
                session.confirmed = now;
                Some(session.user.clone())
            }
            Err(PortalError::Rejected(reason)) => {
                tracing::info!("sign-in: the portal ended a session: {reason}");
                sessions.remove(&key);
                None
            }
            Err(PortalError::Unavailable(reason)) => {
                if now.saturating_sub(session.confirmed) >= PORTAL_DOWN_GRACE_SECS {
                    tracing::warn!("sign-in: the portal hasn't confirmed a session for an hour, ending it: {reason}");
                    sessions.remove(&key);
                    return None;
                }
                tracing::warn!("sign-in: couldn't check a session with the portal, trying again soon: {reason}");
                session.checked = now.saturating_sub(RECHECK_SECS - RETRY_SECS);
                Some(session.user.clone())
            }
        }
    }

    fn start_login(&self, address: &str, now: u64) -> Result<(String, String), HttpResponse> {
        Self::start(&self.logins, LOGIN_TTL_SECS, address, now)
    }

    fn start(
        logins: &Mutex<HashMap<String, PendingLogin>>,
        ttl: u64,
        address: &str,
        now: u64,
    ) -> Result<(String, String), HttpResponse> {
        let mut logins = logins.lock().map_err(|_| HttpResponse::InternalServerError().finish())?;
        logins.retain(|_, pending| now.saturating_sub(pending.created) < ttl);
        if logins.values().filter(|pending| pending.address == address).count() >= MAX_PENDING_LOGINS_PER_ADDRESS {
            return Err(HttpResponse::TooManyRequests()
                .insert_header(("Cache-Control", "no-store"))
                .body("Too many sign-ins were started from this address and not finished. Try again in 5 minutes."));
        }
        if logins.len() >= MAX_PENDING_LOGINS {
            return Err(HttpResponse::ServiceUnavailable()
                .body("Too many sign-ins are under way right now. Try again in a minute."));
        }
        let (state, verifier) = (random_token(), random_token());
        logins.insert(state.clone(), PendingLogin { verifier: verifier.clone(), address: address.to_string(), created: now });
        Ok((state, verifier))
    }

    fn finish_login(&self, state: &str, now: u64) -> Option<String> {
        let pending = self.logins.lock().ok()?.remove(state)?;
        (now.saturating_sub(pending.created) < LOGIN_TTL_SECS).then_some(pending.verifier)
    }

    fn finish_portal_login(&self, state: &str, now: u64) -> Option<String> {
        let pending = self.portal_logins.lock().ok()?.remove(state)?;
        (now.saturating_sub(pending.created) < PORTAL_LOGIN_TTL_SECS).then_some(pending.verifier)
    }

    /// The portal says that `user` is signed in there. Confirms this browser's session if it is
    /// theirs already; it then follows the portal's, and the tokens it had are given back.
    fn confirm_from_portal(&self, req: &HttpRequest, user: &User, now: u64) -> Option<Option<Tokens>> {
        let cookie = req.cookie(SESSION_COOKIE)?;
        let mut sessions = self.sessions.lock().ok()?;
        let session = sessions.get_mut(&session_key(cookie.value()))?;
        if session.expired(now) || session.user.login_id != user.login_id {
            return None;
        }
        session.user = user.clone();
        session.last_used = now;
        session.confirmed = now;
        Some(session.tokens.take())
    }

    /// Whether this browser's session follows the portal's sign-in.
    fn follows_portal(&self, req: &HttpRequest) -> bool {
        let Some(cookie) = req.cookie(SESSION_COOKIE) else { return false };
        let Ok(sessions) = self.sessions.lock() else { return false };
        sessions.get(&session_key(cookie.value())).is_some_and(|session| session.tokens.is_none())
    }

    fn start_session(&self, user: User, tokens: Option<Tokens>, now: u64) -> Option<String> {
        let id = random_token();
        let mut sessions = self.sessions.lock().ok()?;
        sessions.retain(|_, session| !session.expired(now));
        if sessions.len() >= MAX_SESSIONS {
            let oldest = sessions.iter().min_by_key(|(_, s)| s.last_used).map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(
            session_key(&id),
            Session { user, tokens, created: now, last_used: now, checked: now, confirmed: now, checking_since: None },
        );
        Some(id)
    }

    /// Ends this browser's session if it is the one of `login_id`.
    fn end_session_of(&self, req: &HttpRequest, login_id: &str) -> Option<Tokens> {
        let key = session_key(req.cookie(SESSION_COOKIE)?.value());
        let mut sessions = self.sessions.lock().ok()?;
        if sessions.get(&key)?.user.login_id.to_string() != login_id {
            return None;
        }
        sessions.remove(&key)?.tokens
    }

    fn end_session(&self, req: &HttpRequest) -> Option<Tokens> {
        let cookie = req.cookie(SESSION_COOKIE)?;
        let session = self.sessions.lock().ok()?.remove(&session_key(cookie.value()))?;
        session.tokens
    }
}

pub fn sign_in_refusal() -> HttpResponse {
    HttpResponse::Unauthorized()
        .insert_header(("Cache-Control", "no-store"))
        .json(json!({ "error": SIGN_IN_REQUIRED, "code": "sign_in_required" }))
}

fn cookie<'a>(name: &'a str, value: String, max_age_secs: i64) -> Cookie<'a> {
    Cookie::build(name, value)
        .path("/")
        .secure(true)
        .http_only(true)
        .same_site(SameSite::Lax)
        .max_age(CookieAge::seconds(max_age_secs))
        .finish()
}

fn redirect(location: &str) -> actix_web::HttpResponseBuilder {
    let mut response = HttpResponse::Found();
    response.insert_header(("Location", location.to_string())).insert_header(("Cache-Control", "no-store"));
    response
}

/// Asks the portal whether the login is still there and enabled, refreshing the tokens first. The
/// portal refuses a refresh once the access token has run out (after an hour), so waiting until it
/// is needed would be too late.
async fn recheck(config: &AuthConfig, mut tokens: Tokens, now: u64) -> Result<(User, Tokens), PortalError> {
    let client = portal_client(config).await?;
    if tokens.refresh.is_some() || tokens.access_expires <= now + EXPIRY_MARGIN_SECS {
        tokens = refresh(&client, config, &tokens, now).await?;
    }
    let answer = who_is(&client, config, &tokens.access).await?;
    if !answer.is_enabled {
        return Err(PortalError::Rejected("the login is disabled".to_string()));
    }
    Ok((answer.user(), tokens))
}

/// The HTTP client for the portal, through the egress proxy when one is set. The certificate is
/// still checked against the portal's own name.
async fn portal_client(config: &AuthConfig) -> Result<reqwest::Client, PortalError> {
    let builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none());
    let builder = match &config.egress_proxy {
        None => builder,
        Some(proxy) => crate::egress_proxy::through(proxy, &config.portal, builder).await.map_err(PortalError::Unavailable)?,
    };
    builder.build().map_err(|error| PortalError::Unavailable(format!("can't build the portal's client: {error}")))
}

/// Sorts a portal answer: 2xx is read as `T`; 400, 401, 403 and 404 are a no; anything else,
/// or no answer, means the portal isn't available. Never puts the body in the error (it could
/// hold a token).
async fn portal_answer<T: serde::de::DeserializeOwned>(
    what: &str,
    sent: Result<reqwest::Response, reqwest::Error>,
) -> Result<T, PortalError> {
    let response = sent.map_err(|error| PortalError::Unavailable(format!("{what}: no answer ({})", error.without_url())))?;
    let status = response.status();
    if matches!(status.as_u16(), 400 | 401 | 403 | 404) {
        return Err(PortalError::Rejected(format!("{what}: HTTP {status}")));
    }
    if !status.is_success() {
        return Err(PortalError::Unavailable(format!("{what}: HTTP {status}")));
    }
    let body = response
        .bytes()
        .await
        .map_err(|error| PortalError::Unavailable(format!("{what}: the answer broke off ({})", error.without_url())))?;
    serde_json::from_slice(&body).map_err(|error| PortalError::Unavailable(format!("{what}: unexpected answer ({error})")))
}

async fn token_request(client: &reqwest::Client, config: &AuthConfig, form: &[(&str, &str)]) -> Result<TokenAnswer, PortalError> {
    let sent = client
        .post(format!("{}/api/v1/connect/token", config.portal))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(form_encode(form))
        .send()
        .await;
    portal_answer("token", sent).await
}

fn tokens_from(answer: TokenAnswer, previous_refresh: Option<String>, previous_id: Option<String>, now: u64) -> Tokens {
    Tokens {
        access: answer.access_token,
        refresh: answer.refresh_token.or(previous_refresh),
        id_token: answer.id_token.or(previous_id),
        // Without expires_in, check again at the next re-check.
        access_expires: now + answer.expires_in.unwrap_or(RECHECK_SECS),
    }
}

async fn exchange_code(config: &AuthConfig, code: &str, verifier: &str, now: u64) -> Result<Tokens, PortalError> {
    let client = portal_client(config).await?;
    let redirect_uri = config.redirect_uri();
    let answer = token_request(
        &client,
        config,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", &config.client_id),
            ("redirect_uri", &redirect_uri),
            ("code_verifier", verifier),
        ],
    )
    .await?;
    Ok(tokens_from(answer, None, None, now))
}

async fn refresh(client: &reqwest::Client, config: &AuthConfig, tokens: &Tokens, now: u64) -> Result<Tokens, PortalError> {
    let Some(refresh_token) = tokens.refresh.as_deref() else {
        return Err(PortalError::Rejected("the access token ran out and there is no refresh token".to_string()));
    };
    let answer = token_request(
        client,
        config,
        &[("grant_type", "refresh_token"), ("refresh_token", refresh_token), ("client_id", &config.client_id)],
    )
    .await?;
    Ok(tokens_from(answer, tokens.refresh.clone(), tokens.id_token.clone(), now))
}

async fn who_is(client: &reqwest::Client, config: &AuthConfig, access: &str) -> Result<LoginAnswer, PortalError> {
    let sent = client
        .get(format!("{}/api/v1/user/0", config.portal))
        .bearer_auth(access)
        .header("Accept", "application/json")
        .send()
        .await;
    portal_answer("who is signed in", sent).await
}

#[derive(Deserialize)]
pub struct LoginQuery {
    with: Option<String>,
    then: Option<String>,
}

#[get("/auth/login")]
pub async fn login(req: HttpRequest, state: web::Data<AuthState>, query: web::Query<LoginQuery>) -> HttpResponse {
    let Some(config) = state.config.as_ref() else {
        return HttpResponse::NotFound().finish();
    };
    let provider = query.with.as_deref().unwrap_or("google");
    if !PROVIDERS.contains(&provider) {
        return HttpResponse::BadRequest().body("Sign in with Google or Discord.");
    }
    let (login_state, verifier) = match state.start_login(&crate::client_address::wide_client_key(&req), now_unix()) {
        Ok(started) => started,
        Err(response) => return response,
    };
    let url = config.authorize_url(provider, &login_state, &challenge(&verifier));
    // A popup sign-in says so; any other clears what an abandoned one left.
    let popup = match query.then.as_deref() {
        Some("popup") => cookie(POPUP_COOKIE, "1".to_string(), LOGIN_TTL_SECS as i64),
        _ => cookie(POPUP_COOKIE, String::new(), 0),
    };
    redirect(&url).cookie(cookie(LOGIN_COOKIE, login_state, LOGIN_TTL_SECS as i64)).cookie(popup).finish()
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
}

#[get("/auth/callback")]
pub async fn callback(req: HttpRequest, state: web::Data<AuthState>, query: web::Query<CallbackQuery>) -> HttpResponse {
    let Some(config) = state.config.as_ref() else {
        return HttpResponse::NotFound().finish();
    };
    // Back to the IDE, or for a popup to the page that tells the frame and closes.
    let back = if req.cookie(POPUP_COOKIE).is_some_and(|c| c.value() == "1") { POPUP_PAGE } else { "/" };
    let failed = |outcome: Outcome, result: &str, reason: &str| {
        tracing::info!("sign-in didn't finish: {reason}");
        stats::record(Event::SignIn, outcome);
        redirect(&format!("{back}?signin={result}"))
            .cookie(cookie(LOGIN_COOKIE, String::new(), 0))
            .cookie(cookie(POPUP_COOKIE, String::new(), 0))
            .finish()
    };
    let (Some(code), Some(login_state)) = (query.code.as_deref(), query.state.as_deref()) else {
        return failed(Outcome::Invalid, "failed", "no code or state");
    };
    // The state must be the one this browser was given: a sign-in someone else started can't
    // be finished here (that would sign this browser in as them).
    if req.cookie(LOGIN_COOKIE).map(|c| c.value().to_string()).as_deref() != Some(login_state) {
        return failed(Outcome::Invalid, "failed", "the state isn't this browser's");
    }
    let now = now_unix();
    let Some(verifier) = state.finish_login(login_state, now) else {
        return failed(Outcome::Invalid, "failed", "an unknown or expired sign-in");
    };
    let tokens = match exchange_code(config, code, &verifier, now).await {
        Ok(tokens) => tokens,
        Err(PortalError::Rejected(reason)) => return failed(Outcome::Refused, "failed", &reason),
        Err(PortalError::Unavailable(reason)) => return failed(Outcome::Failed, "unavailable", &reason),
    };
    let answer = match portal_client(config).await {
        Ok(client) => who_is(&client, config, &tokens.access).await,
        Err(error) => Err(error),
    };
    let answer = match answer {
        Ok(answer) => answer,
        Err(PortalError::Rejected(reason)) => return failed(Outcome::Refused, "failed", &reason),
        Err(PortalError::Unavailable(reason)) => return failed(Outcome::Failed, "unavailable", &reason),
    };
    if !answer.is_enabled {
        return failed(Outcome::Refused, "disabled", "the login is disabled");
    }
    let user = answer.user();
    let login_id = user.login_id;
    // This browser's previous session, if any, ends with the new one.
    state.end_session(&req);
    let Some(session) = state.start_session(user, Some(tokens), now) else {
        return HttpResponse::InternalServerError().finish();
    };
    stats::record(Event::SignIn, Outcome::Ok);
    stats::record_user(login_id);
    redirect(back)
        .cookie(cookie(LOGIN_COOKIE, String::new(), 0))
        .cookie(cookie(POPUP_COOKIE, String::new(), 0))
        .cookie(cookie(SESSION_COOKIE, session, MAX_AGE_SECS as i64))
        .finish()
}

/// Whether the request comes from this IDE's own page. SameSite isn't enough for that: the portal
/// and anything else under its domain are the same site.
fn from_own_page(config: &AuthConfig, req: &HttpRequest) -> bool {
    req.headers().get("Origin").is_some_and(|origin| origin.as_bytes() == config.public_url.as_bytes())
}

fn portal_login_cookie(login_state: &str) -> String {
    format!("{PORTAL_LOGIN_COOKIE}{}", &login_state[..16])
}

/// The config when signing in from the portal is on and the request may use it, or the refusal.
fn portal_sign_in<'a>(state: &'a AuthState, req: &HttpRequest) -> Result<&'a AuthConfig, HttpResponse> {
    match state.config.as_ref().filter(|config| config.auto_sign_in) {
        None => Err(HttpResponse::NotFound().finish()),
        Some(config) if !from_own_page(config, req) => Err(HttpResponse::Forbidden().finish()),
        Some(config) => Ok(config),
    }
}

#[post("/auth/portal/start")]
pub async fn portal_start(req: HttpRequest, state: web::Data<AuthState>) -> HttpResponse {
    if let Err(refusal) = portal_sign_in(&state, &req) {
        return refusal;
    }
    let address = crate::client_address::wide_client_key(&req);
    let (login_state, verifier) =
        match AuthState::start(&state.portal_logins, PORTAL_LOGIN_TTL_SECS, &address, now_unix()) {
            Ok(started) => started,
            Err(response) => return response,
        };
    let name = portal_login_cookie(&login_state);
    HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .cookie(cookie(&name, login_state.clone(), PORTAL_LOGIN_TTL_SECS as i64))
        .json(json!({ "state": login_state, "challenge": challenge(&verifier) }))
}

#[derive(Deserialize)]
pub struct PortalFinish {
    state: String,
    code: String,
    /// The page is confirming a session it has. If that has ended meanwhile (they signed out in
    /// another tab, say), it stays ended.
    #[serde(default)]
    renew: bool,
}

/// Trades the portal's one-time code for who is signed in there.
async fn portal_identity(config: &AuthConfig, code: &str, verifier: &str) -> Result<User, PortalError> {
    let body = json!({ "clientId": PORTAL_AUDIENCE, "code": code, "codeVerifier": verifier }).to_string();
    let sent = portal_client(config)
        .await?
        .post(format!("{}/api/v1/connect/ide-identity", config.portal))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .body(body)
        .send()
        .await;
    let answer: LoginAnswer = portal_answer("who is signed in to the portal", sent).await?;
    if !answer.is_enabled {
        return Err(PortalError::Rejected("the login is disabled".to_string()));
    }
    Ok(answer.user())
}

#[post("/auth/portal/finish")]
pub async fn portal_finish(req: HttpRequest, state: web::Data<AuthState>, body: web::Json<PortalFinish>) -> HttpResponse {
    let config = match portal_sign_in(&state, &req) {
        Ok(config) => config,
        Err(refusal) => return refusal,
    };
    // As in the callback: only the browser that started this sign-in can finish it.
    let well_formed = body.state.len() == 64 && body.state.bytes().all(|b| b.is_ascii_hexdigit());
    let name = if well_formed { portal_login_cookie(&body.state) } else { String::new() };
    let refused = |status: actix_web::http::StatusCode, reason: &str| {
        tracing::info!("sign-in from the portal didn't finish: {reason}");
        let mut response = HttpResponse::build(status);
        response.insert_header(("Cache-Control", "no-store"));
        if well_formed {
            response.cookie(cookie(&name, String::new(), 0));
        }
        response.json(json!({ "signedIn": false }))
    };
    let unauthorized = actix_web::http::StatusCode::UNAUTHORIZED;
    if !well_formed || req.cookie(&name).map(|c| c.value().to_string()).as_deref() != Some(body.state.as_str()) {
        return refused(unauthorized, "the state isn't this browser's");
    }
    let Some(verifier) = state.finish_portal_login(&body.state, now_unix()) else {
        return refused(unauthorized, "an unknown or expired sign-in");
    };
    let user = match portal_identity(config, &body.code, &verifier).await {
        Ok(user) => user,
        Err(PortalError::Rejected(reason)) => return refused(unauthorized, &reason),
        Err(PortalError::Unavailable(reason)) => {
            return refused(actix_web::http::StatusCode::SERVICE_UNAVAILABLE, &reason)
        }
    };
    let now = now_unix();
    let answer = json!({ "signedIn": true, "id": user.login_id.to_string() });
    let mut response = HttpResponse::Ok();
    response.insert_header(("Cache-Control", "no-store")).cookie(cookie(&name, String::new(), 0));
    match state.confirm_from_portal(&req, &user, now) {
        // The same person: the session keeps its id, so nothing under way in another tab is cut off.
        Some(tokens) => end_on_portal(config, tokens),
        None if body.renew => return refused(unauthorized, "the session to confirm has ended"),
        None => {
            // Another person's session, if there is one, ends before this one starts.
            end_on_portal(config, state.end_session(&req));
            let login_id = user.login_id;
            let Some(session) = state.start_session(user, None, now) else {
                return HttpResponse::InternalServerError().finish();
            };
            stats::record(Event::SignIn, Outcome::Ok);
            stats::record_user(login_id);
            response.cookie(cookie(SESSION_COOKIE, session, MAX_AGE_SECS as i64));
        }
    }
    response.json(answer)
}

#[derive(Deserialize)]
pub struct PortalEnd {
    id: String,
}

/// Ends this browser's session if it is that person's, for when their portal sign-in is gone. The page
/// tries again until this has worked, so by then the session may be the next person's: that one stays.
/// For the same reason the cookie isn't touched; without its session it leads nowhere.
#[post("/auth/portal/end")]
pub async fn portal_end(req: HttpRequest, state: web::Data<AuthState>, body: web::Json<PortalEnd>) -> HttpResponse {
    let config = match portal_sign_in(&state, &req) {
        Ok(config) => config,
        Err(refusal) => return refusal,
    };
    end_on_portal(config, state.end_session_of(&req, &body.id));
    HttpResponse::NoContent().insert_header(("Cache-Control", "no-store")).finish()
}

/// Whether sign-in is on, and who is signed in, for the page. `portalPage` is there when signing in
/// from the portal is on, and `followsPortal` when this session came from there.
#[get("/api/auth/me")]
pub async fn me(req: HttpRequest, state: web::Data<AuthState>) -> HttpResponse {
    let user = state.current_user(&req).await;
    let mut answer = json!({
        "signInRequired": state.required(),
        "signedIn": user.is_some(),
        "name": user.as_ref().map(|u| &u.name),
    });
    if let Some(page) = state.config.as_ref().and_then(AuthConfig::portal_page) {
        answer["portalPage"] = json!(page);
        answer["id"] = json!(user.as_ref().map(|u| u.login_id.to_string()));
        answer["followsPortal"] = json!(user.is_some() && state.follows_portal(&req));
    }
    HttpResponse::Ok().insert_header(("Cache-Control", "no-store")).json(answer)
}

/// Tells the portal that the tokens of a session that ended aren't needed any more, without waiting
/// for its answer.
fn end_on_portal(config: &AuthConfig, tokens: Option<Tokens>) {
    let Some(id_token) = tokens.and_then(|tokens| tokens.id_token) else { return };
    let config = config.clone();
    actix_web::rt::spawn(async move {
        if let Ok(client) = portal_client(&config).await {
            let url =
                format!("{}/api/v1/connect/logout?{}", config.portal, form_encode(&[("id_token_hint", id_token.as_str())]));
            if let Err(error) = client.get(url).send().await {
                tracing::info!("sign-out: the portal didn't answer ({})", error.without_url());
            }
        }
    });
}

/// Ends the session here and, as far as it can, on the portal. A cross-site form can't do this
/// for someone: the cookie is SameSite=Lax, so it isn't sent with another site's POST.
#[post("/auth/logout")]
pub async fn logout(req: HttpRequest, state: web::Data<AuthState>) -> HttpResponse {
    if let Some(config) = state.config.as_ref() {
        end_on_portal(config, state.end_session(&req));
    }
    HttpResponse::NoContent()
        .insert_header(("Cache-Control", "no-store"))
        .cookie(cookie(SESSION_COOKIE, String::new(), 0))
        .finish()
}

/// For tests elsewhere: sign-in on, with `user` signed in, and that session's cookie.
#[cfg(test)]
pub(crate) fn signed_in_as(user: User) -> (AuthState, Cookie<'static>) {
    let config = AuthConfig {
        portal: "https://portal.example".into(),
        client_id: "c".into(),
        public_url: "https://ide.example".into(),
        egress_proxy: None,
        auto_sign_in: false,
    };
    let state = AuthState::new(Some(config));
    let tokens = Tokens { access: "a".into(), refresh: None, id_token: None, access_expires: u64::MAX };
    let session = state.start_session(user, Some(tokens), now_unix()).unwrap();
    (state, Cookie::new(SESSION_COOKIE, session))
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::{test as actix_test, App, HttpServer};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }

    #[test]
    fn sign_in_is_off_without_a_portal_and_needs_the_ide_address_with_one() {
        assert_eq!(AuthConfig::from_lookup(lookup(&[])).unwrap(), None);
        assert_eq!(AuthConfig::from_lookup(lookup(&[("PORTAL_URL", "  ")])).unwrap(), None);
        assert!(AuthConfig::from_lookup(lookup(&[("PORTAL_URL", "https://portal.example")])).is_err());
        let config = AuthConfig::from_lookup(lookup(&[
            ("PORTAL_URL", "https://portal.example/"),
            ("IDE_PUBLIC_URL", "https://ide.example"),
            ("PORTAL_EGRESS_PROXY", "egress-proxy.ns.svc.cluster.local"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(config.portal, "https://portal.example");
        assert_eq!(config.client_id, "SorobanSecurityPortal");
        assert_eq!(config.redirect_uri(), "https://ide.example/auth/callback");
        assert_eq!(config.egress_proxy.as_deref(), Some("egress-proxy.ns.svc.cluster.local"));
    }

    #[test]
    fn addresses_must_be_https_and_bare() {
        for bad in ["http://portal.example", "https://portal.example/api", "https://portal.example/?a=1", "portal.example", "https://u@portal.example"] {
            assert!(base_address("PORTAL_URL", bad).is_err(), "{bad}");
        }
        assert_eq!(base_address("X", "http://127.0.0.1:9000").unwrap(), "http://127.0.0.1:9000");
        assert_eq!(base_address("X", "http://localhost:9000/").unwrap(), "http://localhost:9000");
    }

    #[test]
    fn only_the_portals_admin_role_is_an_admin() {
        let admin = |role: &str| {
            let answer = format!(r#"{{"loginId":7,"login":"ada","isEnabled":true{role}}}"#);
            serde_json::from_str::<LoginAnswer>(&answer).unwrap().user().admin
        };
        assert!(admin(r#","role":"Admin""#));
        assert!(admin(r#","Role":"Admin""#));
        for not in ["", r#","role":null"#, r#","role":"User""#, r#","role":"Moderator""#, r#","role":"admin""#,
            r#","role":" Admin""#, r#","role":1000"#, r#","role":["Admin"]"#, r#","role":{"Admin":true}"#]
        {
            assert!(!admin(not), "{not}");
        }
    }

    #[test]
    fn the_authorize_address_carries_pkce_and_the_provider() {
        let config = AuthConfig {
            portal: "https://portal.example".into(),
            client_id: "SorobanSecurityPortal".into(),
            public_url: "https://ide.example".into(),
            egress_proxy: None,
            auto_sign_in: false,
        };
        let url = config.authorize_url("discord", "st", "ch");
        assert_eq!(
            url,
            "https://portal.example/api/v1/connect/authorize?client_id=SorobanSecurityPortal\
             &redirect_uri=https%3A%2F%2Fide.example%2Fauth%2Fcallback&response_type=code\
             &scope=openid%20offline_access&code_challenge=ch&code_challenge_method=S256\
             &acr_values=discord&state=st"
        );
        // RFC 7636 appendix B.
        assert_eq!(challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(random_token().len(), 64);
        assert_ne!(random_token(), random_token());
    }

    #[test]
    fn the_name_comes_from_the_portal_without_the_email() {
        let answer: LoginAnswer = serde_json::from_str(
            r#"{"loginId":7,"login":"someone@example.com","fullName":"Ada","email":"someone@example.com","role":"User","isEnabled":true}"#,
        )
        .unwrap();
        assert_eq!(answer.user(), User { login_id: 7, name: "Ada".into(), admin: false });
        let answer: LoginAnswer = serde_json::from_str(r#"{"LoginId":8,"Login":"ada","FullName":" ","IsEnabled":false}"#).unwrap();
        assert_eq!(answer.user().name, "ada");
        assert!(!answer.is_enabled);
        assert_eq!(answer.user().client_key(), "user:8");
    }

    #[test]
    fn a_sign_in_can_be_finished_once_and_only_in_time() {
        let state = AuthState::new(None);
        let (login_state, verifier) = state.start_login("203.0.113.1", 1000).ok().unwrap();
        assert_eq!(state.finish_login(&login_state, 1001).as_deref(), Some(verifier.as_str()));
        assert_eq!(state.finish_login(&login_state, 1002), None);
        let (late, _) = state.start_login("203.0.113.1", 1000).ok().unwrap();
        assert_eq!(state.finish_login(&late, 1000 + LOGIN_TTL_SECS), None);
    }

    #[actix_web::test]
    async fn one_address_cant_use_up_the_sign_ins_under_way() {
        let config = AuthConfig { portal: "https://portal.example".into(), client_id: "c".into(), public_url: "https://ide.example".into(), egress_proxy: None, auto_sign_in: false };
        let state = web::Data::new(AuthState::new(Some(config)));
        let app = actix_test::init_service(App::new().app_data(state.clone()).service(login)).await;
        let from = |address: &str| {
            actix_test::TestRequest::get().uri("/auth/login?with=google").peer_addr(format!("{address}:5000").parse().unwrap()).to_request()
        };
        for _ in 0..MAX_PENDING_LOGINS_PER_ADDRESS {
            assert_eq!(actix_test::call_service(&app, from("203.0.113.9")).await.status(), 302);
        }
        let refused = actix_test::call_service(&app, from("203.0.113.9")).await;
        assert_eq!(refused.status(), 429);
        let message = actix_test::read_body(refused).await;
        assert!(String::from_utf8_lossy(&message).contains("from this address"), "{message:?}");
        assert_eq!(state.logins.lock().unwrap().len(), MAX_PENDING_LOGINS_PER_ADDRESS);
        // Others can still sign in.
        assert_eq!(actix_test::call_service(&app, from("203.0.113.10")).await.status(), 302);
        // And so can this address, once its unfinished sign-ins have run out.
        for pending in state.logins.lock().unwrap().values_mut() {
            pending.created -= LOGIN_TTL_SECS;
        }
        assert_eq!(actix_test::call_service(&app, from("203.0.113.9")).await.status(), 302);
    }

    #[actix_web::test]
    async fn one_ipv6_site_counts_as_one_address_for_the_sign_ins_under_way() {
        let config = AuthConfig { portal: "https://portal.example".into(), client_id: "c".into(), public_url: "https://ide.example".into(), egress_proxy: None, auto_sign_in: false };
        let state = web::Data::new(AuthState::new(Some(config)));
        let app = actix_test::init_service(App::new().app_data(state).service(login)).await;
        let from = |address: String| {
            actix_test::TestRequest::get().uri("/auth/login?with=google").peer_addr(format!("[{address}]:5000").parse().unwrap()).to_request()
        };
        // A different /64 each time, all in one /48.
        for network in 0..MAX_PENDING_LOGINS_PER_ADDRESS {
            assert_eq!(actix_test::call_service(&app, from(format!("2001:db8:1:{network:x}::1"))).await.status(), 302);
        }
        assert_eq!(actix_test::call_service(&app, from("2001:db8:1:ff::1".to_string())).await.status(), 429);
        assert_eq!(actix_test::call_service(&app, from("2001:db8:2::1".to_string())).await.status(), 302);
    }

    /// A stand-in for the portal's token and user endpoints.
    #[derive(Default)]
    struct FakePortal {
        enabled: Mutex<bool>,
        reject_access: Mutex<bool>,
        down: Mutex<bool>,
        refreshes: AtomicUsize,
        who_is_calls: AtomicUsize,
        last_verifier: Mutex<String>,
    }

    async fn fake_token(portal: web::Data<Arc<FakePortal>>, form: web::Form<HashMap<String, String>>) -> HttpResponse {
        if *portal.down.lock().unwrap() {
            return HttpResponse::BadGateway().finish();
        }
        match form.get("grant_type").map(String::as_str) {
            Some("authorization_code") if form.get("code").map(String::as_str) == Some("good-code") => {
                *portal.last_verifier.lock().unwrap() = form.get("code_verifier").cloned().unwrap_or_default();
                HttpResponse::Ok().json(json!({"access_token": "a1", "refresh_token": "r1", "id_token": "i1", "expires_in": 3600, "token_type": "Bearer", "scope": "openid offline_access"}))
            }
            Some("refresh_token") if form.get("refresh_token").map(String::as_str) == Some("r1") => {
                portal.refreshes.fetch_add(1, Ordering::SeqCst);
                *portal.reject_access.lock().unwrap() = false;
                HttpResponse::Ok().json(json!({"access_token": "a2", "expires_in": 3600}))
            }
            _ => HttpResponse::Unauthorized().finish(),
        }
    }

    async fn fake_user(req: HttpRequest, portal: web::Data<Arc<FakePortal>>) -> HttpResponse {
        portal.who_is_calls.fetch_add(1, Ordering::SeqCst);
        if *portal.down.lock().unwrap() {
            return HttpResponse::ServiceUnavailable().finish();
        }
        let auth = req.headers().get("Authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
        if !(auth == "Bearer a1" || auth == "Bearer a2") || *portal.reject_access.lock().unwrap() {
            return HttpResponse::Unauthorized().finish();
        }
        HttpResponse::Ok().json(json!({"loginId": 42, "login": "ada@example.com", "fullName": "Ada", "email": "ada@example.com", "role": "User", "isEnabled": *portal.enabled.lock().unwrap()}))
    }

    async fn start_fake_portal(portal: Arc<FakePortal>) -> String {
        let data = web::Data::new(portal);
        let server = HttpServer::new(move || {
            App::new()
                .app_data(data.clone())
                .route("/api/v1/connect/token", web::post().to(fake_token))
                .route("/api/v1/user/0", web::get().to(fake_user))
        })
        .workers(1)
        .bind(("127.0.0.1", 0))
        .unwrap();
        let address = server.addrs()[0];
        actix_web::rt::spawn(server.run());
        format!("http://127.0.0.1:{}", address.port())
    }

    #[get("/gated")]
    async fn gated(req: HttpRequest, state: web::Data<AuthState>) -> HttpResponse {
        match state.require(&req).await {
            Ok(client) => HttpResponse::Ok().body(client),
            Err(response) => response,
        }
    }

    fn cookie_value(response: &actix_web::dev::ServiceResponse, name: &str) -> Option<String> {
        response.response().cookies().find(|c| c.name() == name).map(|c| c.value().to_string())
    }

    #[actix_web::test]
    async fn signing_in_through_the_portal_and_being_checked_again() {
        let portal = Arc::new(FakePortal::default());
        *portal.enabled.lock().unwrap() = true;
        let base = start_fake_portal(portal.clone()).await;
        let config = AuthConfig { portal: base, client_id: "SorobanSecurityPortal".into(), public_url: "https://ide.example".into(), egress_proxy: None, auto_sign_in: false };
        let state = web::Data::new(AuthState::new(Some(config)));
        let app = actix_test::init_service(App::new().app_data(state.clone()).service(login).service(callback).service(me).service(logout).service(gated)).await;

        // Without a session, gated work is refused with the sign-in message.
        let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/gated").to_request()).await;
        assert_eq!(response.status(), 401);
        let body: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(body["code"], "sign_in_required");

        // /auth/login sends the browser to the portal with a state it also keeps in a cookie.
        let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/auth/login?with=google").to_request()).await;
        assert_eq!(response.status(), 302);
        let location = response.headers().get("Location").unwrap().to_str().unwrap().to_string();
        assert!(location.contains("/api/v1/connect/authorize?client_id=SorobanSecurityPortal&"), "{location}");
        assert!(location.contains("&acr_values=google&"), "{location}");
        let login_state = cookie_value(&response, LOGIN_COOKIE).unwrap();
        assert!(location.ends_with(&format!("&state={login_state}")));
        let unknown = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/auth/login?with=password").to_request()).await;
        assert_eq!(unknown.status(), 400);

        // A callback in a browser without that cookie is refused, and doesn't use up the state.
        let response = actix_test::call_service(
            &app,
            actix_test::TestRequest::get().uri(&format!("/auth/callback?code=good-code&state={login_state}")).to_request(),
        )
        .await;
        assert_eq!(response.headers().get("Location").unwrap(), "/?signin=failed");

        // The right browser comes back with the code: a session starts.
        let response = actix_test::call_service(
            &app,
            actix_test::TestRequest::get()
                .uri(&format!("/auth/callback?code=good-code&state={login_state}"))
                .cookie(Cookie::new(LOGIN_COOKIE, login_state.clone()))
                .to_request(),
        )
        .await;
        assert_eq!(response.headers().get("Location").unwrap(), "/");
        let session = cookie_value(&response, SESSION_COOKIE).unwrap();
        let set_cookie: Vec<_> = response.headers().get_all("Set-Cookie").map(|v| v.to_str().unwrap().to_string()).collect();
        let session_header = set_cookie.iter().find(|c| c.starts_with(SESSION_COOKIE)).unwrap();
        for part in ["HttpOnly", "Secure", "SameSite=Lax", "Path=/"] {
            assert!(session_header.contains(part), "{session_header}");
        }
        let verifier = portal.last_verifier.lock().unwrap().clone();
        assert!(location.contains(&format!("code_challenge={}", challenge(&verifier))));

        // The same state can't be used twice.
        let again = actix_test::call_service(
            &app,
            actix_test::TestRequest::get()
                .uri(&format!("/auth/callback?code=good-code&state={login_state}"))
                .cookie(Cookie::new(LOGIN_COOKIE, login_state.clone()))
                .to_request(),
        )
        .await;
        assert_eq!(again.headers().get("Location").unwrap(), "/?signin=failed");

        let with_session = || actix_test::TestRequest::get().cookie(Cookie::new(SESSION_COOKIE, session.clone()));
        let response = actix_test::call_service(&app, with_session().uri("/gated").to_request()).await;
        assert_eq!(actix_test::read_body(response).await, "user:42");
        let response = actix_test::call_service(&app, with_session().uri("/api/auth/me").to_request()).await;
        let body: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(body, json!({"signInRequired": true, "signedIn": true, "name": "Ada"}));

        // Within 15 minutes the portal isn't asked again.
        let calls = portal.who_is_calls.load(Ordering::SeqCst);
        actix_test::call_service(&app, with_session().uri("/gated").to_request()).await;
        assert_eq!(portal.who_is_calls.load(Ordering::SeqCst), calls);

        let make_due = || {
            let mut sessions = state.sessions.lock().unwrap();
            let s = sessions.get_mut(&session_key(&session)).unwrap();
            s.checked = s.checked.saturating_sub(RECHECK_SECS);
        };

        // When it's due the tokens are refreshed, long before they run out: after that the portal
        // refuses to.
        let expires = || state.sessions.lock().unwrap()[&session_key(&session)].tokens.as_ref().unwrap().access_expires;
        state.sessions.lock().unwrap().get_mut(&session_key(&session)).unwrap().tokens.as_mut().unwrap().access_expires -= 15 * 60;
        let before = expires();
        make_due();
        let response = actix_test::call_service(&app, with_session().uri("/gated").to_request()).await;
        assert_eq!(response.status(), 200);
        assert_eq!(portal.refreshes.load(Ordering::SeqCst), 1);
        assert!(expires() >= before + 15 * 60, "the sign-in has its full hour again");

        // ...also when the access token is no longer taken.
        make_due();
        *portal.reject_access.lock().unwrap() = true;
        let response = actix_test::call_service(&app, with_session().uri("/gated").to_request()).await;
        assert_eq!(response.status(), 200);
        assert_eq!(portal.refreshes.load(Ordering::SeqCst), 2);

        // The portal can't be reached: the session goes on for now.
        make_due();
        *portal.down.lock().unwrap() = true;
        let response = actix_test::call_service(&app, with_session().uri("/gated").to_request()).await;
        assert_eq!(response.status(), 200);
        // ...but not an hour after the portal last confirmed it.
        {
            let mut sessions = state.sessions.lock().unwrap();
            let s = sessions.get_mut(&session_key(&session)).unwrap();
            s.checked = s.checked.saturating_sub(RECHECK_SECS);
            s.confirmed = s.confirmed.saturating_sub(PORTAL_DOWN_GRACE_SECS);
            s.last_used = now_unix();
        }
        let response = actix_test::call_service(&app, with_session().uri("/gated").to_request()).await;
        assert_eq!(response.status(), 401);
    }

    #[actix_web::test]
    async fn a_disabled_login_is_signed_out_and_sign_out_ends_the_session() {
        let portal = Arc::new(FakePortal::default());
        *portal.enabled.lock().unwrap() = true;
        let base = start_fake_portal(portal.clone()).await;
        let config = AuthConfig { portal: base, client_id: "SorobanSecurityPortal".into(), public_url: "https://ide.example".into(), egress_proxy: None, auto_sign_in: false };
        let state = web::Data::new(AuthState::new(Some(config)));
        let app = actix_test::init_service(App::new().app_data(state.clone()).service(login).service(callback).service(logout).service(gated)).await;

        let sign_in = || async {
            let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/auth/login?with=discord").to_request()).await;
            let login_state = cookie_value(&response, LOGIN_COOKIE).unwrap();
            let response = actix_test::call_service(
                &app,
                actix_test::TestRequest::get()
                    .uri(&format!("/auth/callback?code=good-code&state={login_state}"))
                    .cookie(Cookie::new(LOGIN_COOKIE, login_state))
                    .to_request(),
            )
            .await;
            cookie_value(&response, SESSION_COOKIE).unwrap()
        };

        // Disabled on the portal: signed out at the next check.
        let session = sign_in().await;
        *portal.enabled.lock().unwrap() = false;
        {
            let mut sessions = state.sessions.lock().unwrap();
            let s = sessions.get_mut(&session_key(&session)).unwrap();
            s.checked = s.checked.saturating_sub(RECHECK_SECS);
        }
        let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/gated").cookie(Cookie::new(SESSION_COOKIE, session)).to_request()).await;
        assert_eq!(response.status(), 401);

        // A disabled login can't sign in either.
        let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/auth/login?with=google").to_request()).await;
        let login_state = cookie_value(&response, LOGIN_COOKIE).unwrap();
        let response = actix_test::call_service(
            &app,
            actix_test::TestRequest::get()
                .uri(&format!("/auth/callback?code=good-code&state={login_state}"))
                .cookie(Cookie::new(LOGIN_COOKIE, login_state))
                .to_request(),
        )
        .await;
        assert_eq!(response.headers().get("Location").unwrap(), "/?signin=disabled");
        assert!(cookie_value(&response, SESSION_COOKIE).is_none());

        // Signing out ends the session on this server.
        *portal.enabled.lock().unwrap() = true;
        let session = sign_in().await;
        let response = actix_test::call_service(&app, actix_test::TestRequest::post().uri("/auth/logout").cookie(Cookie::new(SESSION_COOKIE, session.clone())).to_request()).await;
        assert_eq!(response.status(), 204);
        assert_eq!(cookie_value(&response, SESSION_COOKIE).as_deref(), Some(""));
        let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/gated").cookie(Cookie::new(SESSION_COOKIE, session)).to_request()).await;
        assert_eq!(response.status(), 401);
    }

    #[actix_web::test]
    async fn a_sign_in_in_a_popup_ends_on_the_page_that_tells_the_frame() {
        let portal = Arc::new(FakePortal::default());
        *portal.enabled.lock().unwrap() = true;
        let base = start_fake_portal(portal.clone()).await;
        let config = AuthConfig { portal: base, client_id: "SorobanSecurityPortal".into(), public_url: "https://ide.example".into(), egress_proxy: None, auto_sign_in: false };
        let state = web::Data::new(AuthState::new(Some(config)));
        let app = actix_test::init_service(App::new().app_data(state.clone()).service(login).service(callback)).await;

        // The popup's sign-in is marked with a cookie of its own.
        let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/auth/login?with=google&then=popup").to_request()).await;
        assert_eq!(response.status(), 302);
        let login_state = cookie_value(&response, LOGIN_COOKIE).unwrap();
        assert_eq!(cookie_value(&response, POPUP_COOKIE).as_deref(), Some("1"));
        let response = actix_test::call_service(
            &app,
            actix_test::TestRequest::get()
                .uri(&format!("/auth/callback?code=good-code&state={login_state}"))
                .cookie(Cookie::new(LOGIN_COOKIE, login_state.clone()))
                .cookie(Cookie::new(POPUP_COOKIE, "1"))
                .to_request(),
        )
        .await;
        assert_eq!(response.headers().get("Location").unwrap(), "/signed-in.html");
        assert!(cookie_value(&response, SESSION_COOKIE).is_some_and(|s| !s.is_empty()));
        assert_eq!(cookie_value(&response, POPUP_COOKIE).as_deref(), Some(""), "the mark is cleared");

        // A popup sign-in that doesn't finish says so on the same page.
        let response = actix_test::call_service(
            &app,
            actix_test::TestRequest::get()
                .uri(&format!("/auth/callback?code=good-code&state={login_state}"))
                .cookie(Cookie::new(LOGIN_COOKIE, login_state))
                .cookie(Cookie::new(POPUP_COOKIE, "1"))
                .to_request(),
        )
        .await;
        assert_eq!(response.headers().get("Location").unwrap(), "/signed-in.html?signin=failed");

        // A sign-in in the IDE's own tab clears a mark an abandoned popup left.
        let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/auth/login?with=google").to_request()).await;
        assert_eq!(cookie_value(&response, POPUP_COOKIE).as_deref(), Some(""));
    }

    /// A stand-in for the portal's one-time codes: `code-<login id>` is taken once, by the verifier
    /// of the challenge in `challenge`.
    #[derive(Default)]
    struct FakeCodes {
        challenge: Mutex<String>,
        used: Mutex<Vec<String>>,
        role: Mutex<&'static str>,
        logouts: AtomicUsize,
    }

    async fn fake_identity(codes: web::Data<Arc<FakeCodes>>, body: web::Json<HashMap<String, String>>) -> HttpResponse {
        let code = body["code"].clone();
        let mut used = codes.used.lock().unwrap();
        let fits = !used.contains(&code)
            && body["clientId"] == "stellar-ide"
            && challenge(&body["codeVerifier"]) == *codes.challenge.lock().unwrap();
        used.push(code.clone());
        match code.strip_prefix("code-").and_then(|id| id.parse::<i64>().ok()) {
            Some(id) if fits => HttpResponse::Ok()
                .json(json!({"loginId": id, "fullName": format!("Person {id}"), "role": *codes.role.lock().unwrap(), "isEnabled": true})),
            _ => HttpResponse::Unauthorized().json(json!({"error": "invalid_code"})),
        }
    }

    async fn portal_state(auto_sign_in: bool) -> (web::Data<AuthState>, Arc<FakeCodes>) {
        let codes = Arc::new(FakeCodes::default());
        let data = web::Data::new(codes.clone());
        let server = HttpServer::new(move || {
            App::new()
                .app_data(data.clone())
                .route("/api/v1/connect/ide-identity", web::post().to(fake_identity))
                .route(
                    "/api/v1/connect/logout",
                    web::get().to(|codes: web::Data<Arc<FakeCodes>>| async move {
                        codes.logouts.fetch_add(1, Ordering::SeqCst);
                        HttpResponse::Ok().finish()
                    }),
                )
        })
        .workers(1)
        .bind(("127.0.0.1", 0))
        .unwrap();
        let portal = format!("http://127.0.0.1:{}", server.addrs()[0].port());
        actix_web::rt::spawn(server.run());
        let config = AuthConfig { portal, client_id: "c".into(), public_url: "https://ide.example".into(), egress_proxy: None, auto_sign_in };
        (web::Data::new(AuthState::new(Some(config))), codes)
    }

    macro_rules! portal_app {
        ($state:expr) => {
            actix_test::init_service(
                App::new().app_data($state.clone()).service(portal_start).service(portal_finish).service(portal_end).service(me).service(logout).service(gated),
            )
            .await
        };
    }

    fn from_ide(uri: &str) -> actix_test::TestRequest {
        actix_test::TestRequest::post().uri(uri).insert_header(("Origin", "https://ide.example"))
    }

    /// Starts a sign-in: its state, and the cookie the browser got.
    macro_rules! start_portal_login {
        ($app:expr, $codes:expr) => {{
            let response = actix_test::call_service(&$app, from_ide("/auth/portal/start").to_request()).await;
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers().get("Cache-Control").unwrap(), "no-store");
            let set = response.response().cookies().next().unwrap().into_owned();
            assert!(set.http_only().unwrap() && set.secure().unwrap() && set.same_site() == Some(SameSite::Lax));
            let body: serde_json::Value = actix_test::read_body_json(response).await;
            assert!(body.get("verifier").is_none() && body.as_object().unwrap().len() == 2, "{body}");
            *$codes.challenge.lock().unwrap() = body["challenge"].as_str().unwrap().to_string();
            (body["state"].as_str().unwrap().to_string(), Cookie::new(set.name().to_string(), set.value().to_string()))
        }};
    }

    #[actix_web::test]
    async fn whoever_is_signed_in_to_the_portal_is_signed_in_here() {
        let (state, codes) = portal_state(true).await;
        let app = portal_app!(state);
        *codes.role.lock().unwrap() = "User";
        let (login_state, login_cookie) = start_portal_login!(app, codes);
        let finish = |code: &str, session: Option<&str>| {
            let request = from_ide("/auth/portal/finish")
                .cookie(login_cookie.clone())
                .set_json(json!({"state": login_state, "code": code}));
            match session {
                Some(session) => request.cookie(Cookie::new(SESSION_COOKIE, session.to_string())).to_request(),
                None => request.to_request(),
            }
        };
        let response = actix_test::call_service(&app, finish("code-7", None)).await;
        assert_eq!(response.status(), 200);
        let session = cookie_value(&response, SESSION_COOKIE).unwrap();
        assert_eq!(cookie_value(&response, login_cookie.name()).as_deref(), Some(""));
        let body: serde_json::Value = actix_test::read_body_json(response).await;
        assert_eq!(body, json!({"signedIn": true, "id": "7"}));

        // The same state doesn't work twice, whatever the code.
        let response = actix_test::call_service(&app, finish("code-8", None)).await;
        assert_eq!(response.status(), 401);
        assert!(cookie_value(&response, SESSION_COOKIE).is_none());

        let me_now = |session: &str| {
            actix_test::TestRequest::get().uri("/api/auth/me").cookie(Cookie::new(SESSION_COOKIE, session.to_string())).to_request()
        };
        let body: serde_json::Value = actix_test::call_and_read_body_json(&app, me_now(&session)).await;
        let page = state.config.as_ref().unwrap().portal_page().unwrap();
        assert!(page.ends_with("/ide-signin.html"));
        assert_eq!(body, json!({"signInRequired": true, "signedIn": true, "name": "Person 7", "id": "7", "portalPage": page, "followsPortal": true}));

        // Renewed for the same person: the session keeps its id, and takes a changed role.
        *codes.role.lock().unwrap() = "Admin";
        let (login_state, login_cookie) = start_portal_login!(app, codes);
        codes.used.lock().unwrap().clear();
        let renewal = from_ide("/auth/portal/finish")
            .cookie(login_cookie)
            .cookie(Cookie::new(SESSION_COOKIE, session.clone()))
            .set_json(json!({"state": login_state, "code": "code-7", "renew": true}))
            .to_request();
        let response = actix_test::call_service(&app, renewal).await;
        assert_eq!(response.status(), 200);
        assert!(cookie_value(&response, SESSION_COOKIE).is_none());
        assert!(state.sessions.lock().unwrap()[&session_key(&session)].user.admin);

        // A renewal only confirms: not somebody else's session, nor one that has ended, and it
        // never starts one.
        for (code, session) in [("code-8", Some(session.clone())), ("code-7", Some("ended".to_string())), ("code-7", None)] {
            let (login_state, login_cookie) = start_portal_login!(app, codes);
            codes.used.lock().unwrap().clear();
            let mut renewal = from_ide("/auth/portal/finish")
                .cookie(login_cookie)
                .set_json(json!({"state": login_state, "code": code, "renew": true}));
            if let Some(session) = session {
                renewal = renewal.cookie(Cookie::new(SESSION_COOKIE, session));
            }
            let response = actix_test::call_service(&app, renewal.to_request()).await;
            assert_eq!(response.status(), 401);
            assert!(cookie_value(&response, SESSION_COOKIE).is_none());
        }
        let keys: Vec<_> = state.sessions.lock().unwrap().keys().cloned().collect();
        assert_eq!(keys, [session_key(&session)]);
        codes.used.lock().unwrap().clear();

        // Somebody else: a new session, and the old one is gone.
        let (login_state, login_cookie) = start_portal_login!(app, codes);
        let other = from_ide("/auth/portal/finish")
            .cookie(login_cookie)
            .cookie(Cookie::new(SESSION_COOKIE, session.clone()))
            .set_json(json!({"state": login_state, "code": "code-8"}))
            .to_request();
        let response = actix_test::call_service(&app, other).await;
        let second = cookie_value(&response, SESSION_COOKIE).unwrap();
        assert_ne!(second, session);
        let keys: Vec<_> = state.sessions.lock().unwrap().keys().cloned().collect();
        assert_eq!(keys, [session_key(&second)]);

        // Without being confirmed it ends after an hour, used or not.
        let ago = |secs: u64| {
            let mut sessions = state.sessions.lock().unwrap();
            sessions.get_mut(&session_key(&second)).unwrap().confirmed = now_unix() - secs;
        };
        ago(PORTAL_SESSION_SECS - 60);
        let body: serde_json::Value = actix_test::call_and_read_body_json(&app, me_now(&second)).await;
        assert_eq!(body["signedIn"], true);
        ago(PORTAL_SESSION_SECS);
        let body: serde_json::Value = actix_test::call_and_read_body_json(&app, me_now(&second)).await;
        assert_eq!((&body["signedIn"], &body["id"], &body["followsPortal"]), (&json!(false), &json!(null), &json!(false)));
    }

    #[actix_web::test]
    async fn a_sign_in_from_the_portal_needs_this_browser_this_page_and_a_good_code() {
        let (state, codes) = portal_state(true).await;
        let app = portal_app!(state);
        for origin in [None, Some("https://portal.example"), Some("https://ide.example.evil.example"), Some("http://ide.example"), Some("null")] {
            for uri in ["/auth/portal/start", "/auth/portal/finish"] {
                let mut request = actix_test::TestRequest::post().uri(uri).set_json(json!({"state": "a".repeat(64), "code": "code-7"}));
                if let Some(origin) = origin {
                    request = request.insert_header(("Origin", origin));
                }
                assert_eq!(actix_test::call_service(&app, request.to_request()).await.status(), 403, "{uri} {origin:?}");
            }
        }
        assert!(state.portal_logins.lock().unwrap().is_empty());

        let (login_state, login_cookie) = start_portal_login!(app, codes);
        let finish = |login_state: &str, code: &str| from_ide("/auth/portal/finish").set_json(json!({"state": login_state, "code": code}));
        // Another browser, a cookie that isn't the state's, and things that aren't a state.
        assert_eq!(actix_test::call_service(&app, finish(&login_state, "code-7").to_request()).await.status(), 401);
        let wrong = Cookie::new(login_cookie.name().to_string(), "b".repeat(64));
        assert_eq!(actix_test::call_service(&app, finish(&login_state, "code-7").cookie(wrong).to_request()).await.status(), 401);
        for bad in ["", "abc", &"é".repeat(32), &"g".repeat(64)] {
            assert_eq!(actix_test::call_service(&app, finish(bad, "code-7").to_request()).await.status(), 401, "{bad}");
        }
        assert!(codes.used.lock().unwrap().is_empty(), "the portal wasn't asked");
        // A code the portal refuses uses the sign-in up.
        assert_eq!(actix_test::call_service(&app, finish(&login_state, "bad").cookie(login_cookie.clone()).to_request()).await.status(), 401);
        assert_eq!(actix_test::call_service(&app, finish(&login_state, "code-7").cookie(login_cookie).to_request()).await.status(), 401);
        // And a minute is all it has.
        let (login_state, login_cookie) = start_portal_login!(app, codes);
        state.portal_logins.lock().unwrap().get_mut(&login_state).unwrap().created -= PORTAL_LOGIN_TTL_SECS;
        assert_eq!(actix_test::call_service(&app, finish(&login_state, "code-7").cookie(login_cookie).to_request()).await.status(), 401);
        assert!(state.sessions.lock().unwrap().is_empty());
    }

    #[actix_web::test]
    async fn a_session_from_the_buttons_follows_the_portal_once_it_says_the_same_person() {
        let (state, codes) = portal_state(true).await;
        let app = portal_app!(state);
        let user = User { login_id: 7, name: "Ada".into(), admin: false };
        let tokens = Tokens { access: "a".into(), refresh: None, id_token: Some("i".into()), access_expires: u64::MAX };
        let session = state.start_session(user, Some(tokens), now_unix()).unwrap();
        let (login_state, login_cookie) = start_portal_login!(app, codes);
        let request = from_ide("/auth/portal/finish")
            .cookie(login_cookie)
            .cookie(Cookie::new(SESSION_COOKIE, session.clone()))
            .set_json(json!({"state": login_state, "code": "code-7"}))
            .to_request();
        assert_eq!(actix_test::call_service(&app, request).await.status(), 200);
        assert!(state.sessions.lock().unwrap()[&session_key(&session)].tokens.is_none());
        for _ in 0..100 {
            if codes.logouts.load(Ordering::SeqCst) == 1 {
                break;
            }
            actix_web::rt::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(codes.logouts.load(Ordering::SeqCst), 1, "the portal hears that its tokens aren't needed");
        // Signing out ends it here.
        let request = from_ide("/auth/logout").cookie(Cookie::new(SESSION_COOKIE, session)).to_request();
        assert_eq!(actix_test::call_service(&app, request).await.status(), 204);
        assert!(state.sessions.lock().unwrap().is_empty());
    }

    #[actix_web::test]
    async fn only_the_named_persons_session_is_ended_from_the_portal() {
        let (state, _) = portal_state(true).await;
        let app = portal_app!(state);
        let user = User { login_id: 7, name: "Ada".into(), admin: false };
        let session = state.start_session(user, None, now_unix()).unwrap();
        let end = |id: &str, origin: &'static str, session: &str| {
            actix_test::TestRequest::post()
                .uri("/auth/portal/end")
                .insert_header(("Origin", origin))
                .cookie(Cookie::new(SESSION_COOKIE, session.to_string()))
                .set_json(json!({ "id": id }))
                .to_request()
        };
        // Late, when the next person is signed in, or from another page: nothing ends.
        for (id, origin, status) in [("8", "https://ide.example", 204), ("", "https://ide.example", 204), ("7", "https://portal.example", 403)] {
            assert_eq!(actix_test::call_service(&app, end(id, origin, &session)).await.status(), status);
            assert_eq!(state.sessions.lock().unwrap().len(), 1);
        }
        let response = actix_test::call_service(&app, end("7", "https://ide.example", &session)).await;
        assert_eq!(response.status(), 204);
        assert!(response.response().cookies().next().is_none());
        assert!(state.sessions.lock().unwrap().is_empty());
        // Again, with nothing left to end.
        assert_eq!(actix_test::call_service(&app, end("7", "https://ide.example", &session)).await.status(), 204);
    }

    #[actix_web::test]
    async fn signing_in_from_the_portal_is_off_unless_it_is_set() {
        let (state, _) = portal_state(false).await;
        let app = portal_app!(state);
        for uri in ["/auth/portal/start", "/auth/portal/finish"] {
            let request = from_ide(uri).set_json(json!({"state": "a".repeat(64), "code": "code-7"})).to_request();
            assert_eq!(actix_test::call_service(&app, request).await.status(), 404);
        }
        let request = from_ide("/auth/portal/end").set_json(json!({"id": "7"})).to_request();
        assert_eq!(actix_test::call_service(&app, request).await.status(), 404);
        let request = actix_test::TestRequest::get().uri("/api/auth/me").to_request();
        let body: serde_json::Value = actix_test::call_and_read_body_json(&app, request).await;
        assert_eq!(body, json!({"signInRequired": true, "signedIn": false, "name": null}));

        let with = |value: &'static str| {
            AuthConfig::from_lookup(move |name| match name {
                "PORTAL_URL" => Some("https://portal.example".to_string()),
                "IDE_PUBLIC_URL" => Some("https://ide.example".to_string()),
                "PORTAL_AUTO_SIGN_IN" => Some(value.to_string()),
                _ => None,
            })
        };
        assert_eq!(with("").unwrap().unwrap().portal_page(), None);
        assert_eq!(with("off").unwrap().unwrap().portal_page(), None);
        assert_eq!(with("on").unwrap().unwrap().portal_page().as_deref(), Some("https://portal.example/ide-signin.html"));
        assert!(with("yes").is_err());
    }

    #[actix_web::test]
    async fn with_sign_in_off_the_address_is_the_client() {
        let state = web::Data::new(AuthState::new(None));
        let app = actix_test::init_service(App::new().app_data(state).service(login).service(gated)).await;
        let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/gated").peer_addr("203.0.113.9:5000".parse().unwrap()).to_request()).await;
        assert_eq!(response.status(), 200);
        assert_eq!(actix_test::read_body(response).await, "203.0.113.9");
        let response = actix_test::call_service(&app, actix_test::TestRequest::get().uri("/auth/login").to_request()).await;
        assert_eq!(response.status(), 404);
    }
}
