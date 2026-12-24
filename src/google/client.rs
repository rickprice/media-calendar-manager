//! Talking to the Google Calendar API v3: signing in with the service account's key file, and
//! the five event calls the sync needs. Nothing here knows about the app's own tables.

use std::time::{Duration, Instant};

use base64::Engine;
use reqwest::{header, Method, RequestBuilder, StatusCode, Url};
use ring::{rand::SystemRandom, signature};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::Mutex;

use super::event::Event;

/// The environment variable naming the service account's key file (JSON, from Google Cloud).
pub const KEY_FILE_VAR: &str = "GOOGLE_SERVICE_ACCOUNT_FILE";

const API: &str = "https://www.googleapis.com/calendar/v3/";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// Read and change events on calendars shared with the account; nothing else of Google's.
const SCOPE: &str = "https://www.googleapis.com/auth/calendar.events";
/// How often a request Google turned away for coming too fast is tried again, waiting 1, 2 and
/// 4 seconds.
const TRIES: u32 = 4;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Google answered with an error.
    #[error("Google said {status}: {message}")]
    Refused {
        status: u16,
        reason: String,
        message: String,
    },
    /// No answer, or one that makes no sense.
    #[error("couldn't reach Google: {0}")]
    Unreachable(String),
}

impl Error {
    fn status(&self) -> Option<u16> {
        match self {
            Error::Refused { status, .. } => Some(*status),
            Error::Unreachable(_) => None,
        }
    }

    /// Too many requests, or Google's own trouble: worth trying again in a moment.
    fn passing(&self) -> bool {
        match self {
            Error::Refused { status, reason, .. } => {
                *status == 429
                    || *status >= 500
                    || (*status == 403 && reason.ends_with("LimitExceeded"))
            }
            Error::Unreachable(_) => false,
        }
    }

    /// The event isn't there any more.
    pub fn gone(&self) -> bool {
        matches!(self.status(), Some(404 | 410))
    }

    /// The event isn't there, or isn't ours to touch any more.
    pub fn out_of_reach(&self) -> bool {
        self.gone() || (self.status() == Some(403) && !self.passing())
    }

    /// Google wants the calendar read again from the start.
    pub fn stale_token(&self) -> bool {
        self.status() == Some(410)
    }

    /// Someone changed the event since we last saw it.
    pub fn changed_since(&self) -> bool {
        self.status() == Some(412)
    }

    pub fn already_there(&self) -> bool {
        self.status() == Some(409)
    }

    /// Google didn't like this one event; the others may still be fine.
    pub fn about_the_event(&self) -> bool {
        self.status() == Some(400)
    }

    /// In words for the Calendar sync page.
    pub fn in_words(&self) -> String {
        match self {
            Error::Refused { .. } if self.passing() => {
                "Google asked us to slow down, or is having trouble. The server tries again by \
                 itself."
                    .into()
            }
            Error::Refused { status: 404, .. } => {
                "Google can't find this calendar. Check its address, and that it is shared with \
                 the service account."
                    .into()
            }
            Error::Refused { status: 403, .. } => {
                "The service account may not change this calendar. Share it with \"Make changes \
                 to events\"."
                    .into()
            }
            Error::Refused { status: 401, .. } => {
                "Google didn't accept the service account's key.".into()
            }
            Error::Refused { message, .. } => format!("Google said: {message}"),
            Error::Unreachable(_) => "The server couldn't reach Google.".into(),
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(err: reqwest::Error) -> Self {
        // The address can hold a calendar's name; the log doesn't need it.
        Error::Unreachable(err.without_url().to_string())
    }
}

/// The parts of the key file we use.
#[derive(Deserialize)]
struct KeyFile {
    client_email: String,
    private_key: String,
    private_key_id: Option<String>,
}

pub struct Client {
    http: reqwest::Client,
    api: Url,
    token_url: Url,
    email: String,
    key_id: Option<String>,
    key: signature::RsaKeyPair,
    /// The current access token and when to stop using it.
    token: Mutex<Option<(String, Instant)>>,
}

/// One page of a calendar's events.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    #[serde(default)]
    pub items: Vec<Event>,
    pub next_page_token: Option<String>,
    pub next_sync_token: Option<String>,
    pub time_zone: Option<String>,
}

impl Client {
    /// The client for the key file named in the environment; None when it isn't set.
    pub fn from_env() -> Option<Result<Self, String>> {
        let path = std::env::var(KEY_FILE_VAR).ok().filter(|p| !p.is_empty())?;
        Some(
            std::fs::read_to_string(&path)
                .map_err(|err| format!("{path}: {err}"))
                .and_then(|text| Self::new(&text, API, TOKEN_URL)),
        )
    }

    /// From a key file's text, talking to the API at `api` (ending in /).
    pub fn new(key_file: &str, api: &str, token_url: &str) -> Result<Self, String> {
        let file: KeyFile = serde_json::from_str(key_file)
            .map_err(|_| "this isn't a service account key file".to_string())?;
        let body: String = file
            .private_key
            .lines()
            .filter(|line| !line.starts_with("-----"))
            .collect();
        let der = base64::engine::general_purpose::STANDARD
            .decode(body.trim())
            .map_err(|_| "the private key can't be read".to_string())?;
        let key = signature::RsaKeyPair::from_pkcs8(&der)
            .map_err(|err| format!("the private key can't be used: {err}"))?;
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .map_err(|err| err.to_string())?,
            api: Url::parse(api).map_err(|err| err.to_string())?,
            token_url: Url::parse(token_url).map_err(|err| err.to_string())?,
            email: file.client_email,
            key_id: file.private_key_id,
            key,
            token: Mutex::new(None),
        })
    }

    /// The address a Google calendar is shared with.
    pub fn email(&self) -> &str {
        &self.email
    }

    /// A signed request for an access token (RFC 7523), good for an hour.
    fn assertion(&self) -> Result<String, Error> {
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let now = chrono::Utc::now().timestamp();
        let mut head = json!({ "alg": "RS256", "typ": "JWT" });
        if let Some(id) = &self.key_id {
            head["kid"] = json!(id);
        }
        let claims = json!({
            "iss": self.email, "scope": SCOPE, "aud": TOKEN_URL, "iat": now, "exp": now + 3600,
        });
        let signed = format!(
            "{}.{}",
            b64.encode(head.to_string()),
            b64.encode(claims.to_string())
        );
        let mut signature = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(
                &signature::RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                signed.as_bytes(),
                &mut signature,
            )
            .map_err(|_| Error::Unreachable("signing in failed".into()))?;
        Ok(format!("{signed}.{}", b64.encode(signature)))
    }

    async fn access_token(&self) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct Token {
            access_token: String,
            expires_in: u64,
        }
        let mut saved = self.token.lock().await;
        if let Some((token, until)) = saved.as_ref() {
            if Instant::now() < *until {
                return Ok(token.clone());
            }
        }
        let form = form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
            .append_pair("assertion", &self.assertion()?)
            .finish();
        let response = self
            .http
            .post(self.token_url.clone())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await?;
        if !response.status().is_success() {
            // Google answers a bad key with 400; say it is about signing in, not an event.
            let status = match response.status().as_u16() {
                status if status >= 500 || status == 429 => status,
                _ => 401,
            };
            return Err(Error::Refused {
                status,
                reason: String::new(),
                message: "signing in was refused".into(),
            });
        }
        let token: Token = response.json().await?;
        let keep = Duration::from_secs(token.expires_in.saturating_sub(120));
        *saved = Some((token.access_token.clone(), Instant::now() + keep));
        Ok(token.access_token)
    }

    /// `calendars/{address}/events[/{event}]`, each part escaped.
    fn events_url(&self, address: &str, event: Option<&str>) -> Url {
        let mut url = self.api.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty().extend(["calendars", address, "events"]);
            if let Some(event) = event {
                path.push(event);
            }
        }
        url
    }

    async fn send(
        &self,
        build: impl Fn(&reqwest::Client) -> RequestBuilder,
    ) -> Result<reqwest::Response, Error> {
        let mut tried = 0;
        loop {
            let token = self.access_token().await?;
            let response = build(&self.http).bearer_auth(token).send().await?;
            if response.status().is_success() {
                return Ok(response);
            }
            let err = refusal(response).await;
            tried += 1;
            if tried >= TRIES || !err.passing() {
                return Err(err);
            }
            tokio::time::sleep(Duration::from_secs(1 << (tried - 1))).await;
        }
    }

    /// One page of what changed since `sync_token`, or without one, of every event ending after
    /// `since`. Deleted events are included.
    pub async fn list(
        &self,
        address: &str,
        sync_token: Option<&str>,
        since: chrono::DateTime<chrono::Utc>,
        page: Option<&str>,
    ) -> Result<Page, Error> {
        let mut url = self.events_url(address, None);
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("showDeleted", "true")
                .append_pair("maxResults", "2500");
            match sync_token {
                Some(token) => query.append_pair("syncToken", token),
                None => query.append_pair("timeMin", &super::event::rfc3339(since)),
            };
            if let Some(page) = page {
                query.append_pair("pageToken", page);
            }
        }
        let response = self.send(|http| http.get(url.clone())).await?;
        Ok(response.json().await?)
    }

    pub async fn get(&self, address: &str, event: &str) -> Result<Event, Error> {
        let url = self.events_url(address, Some(event));
        Ok(self
            .send(|http| http.get(url.clone()))
            .await?
            .json()
            .await?)
    }

    pub async fn insert(&self, address: &str, body: &Value) -> Result<Event, Error> {
        self.write(Method::POST, self.events_url(address, None), None, body)
            .await
    }

    /// Changes the fields in `body`, only if the event is still at version `etag`.
    pub async fn patch(
        &self,
        address: &str,
        event: &str,
        etag: &str,
        body: &Value,
    ) -> Result<Event, Error> {
        let url = self.events_url(address, Some(event));
        self.write(Method::PATCH, url, Some(etag), body).await
    }

    async fn write(
        &self,
        method: Method,
        mut url: Url,
        etag: Option<&str>,
        body: &Value,
    ) -> Result<Event, Error> {
        url.query_pairs_mut().append_pair("sendUpdates", "none");
        let response = self
            .send(|http| {
                let mut request = http.request(method.clone(), url.clone()).json(body);
                if let Some(etag) = etag {
                    request = request.header(header::IF_MATCH, etag);
                }
                request
            })
            .await?;
        Ok(response.json().await?)
    }

    pub async fn delete(&self, address: &str, event: &str) -> Result<(), Error> {
        let mut url = self.events_url(address, Some(event));
        url.query_pairs_mut().append_pair("sendUpdates", "none");
        self.send(|http| http.delete(url.clone())).await?;
        Ok(())
    }
}

/// What an error response says: Google puts a reason code and a message in its body.
async fn refusal(response: reqwest::Response) -> Error {
    let status: StatusCode = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    Error::Refused {
        status: status.as_u16(),
        reason: text(&body["error"]["errors"][0]["reason"]),
        message: text(&body["error"]["message"]),
    }
}
