//! Minimal Supabase client for cloud sync: password sign-in, token refresh,
//! reading the user's `sap_launcher_sync` row and pushing through the
//! `sap_launcher_push` RPC (see `supabase/sap_launcher.sql`).
//!
//! Requests go through WinHTTP (`http.rs`), so the Windows proxy settings
//! (PAC included), proxy sign-in with the Windows account and the Windows
//! certificate store all work as they do in Edge. Tokens, the password and
//! the key are never logged.

use std::time::{Duration, Instant};

use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::http::{self, NetError};

const TIMEOUT: Duration = Duration::from_secs(20);
/// Refresh this long before the access token expires.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Account {
    pub supabase_url: String,
    pub publishable_key: String,
    pub email: String,
    pub password: Zeroizing<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CloudError {
    /// No connection, DNS failure, timeout or a 5xx: retried later, silently.
    Offline(String),
    /// Wrong email or password, or a disabled account.
    Auth(String),
    /// Anything else (missing table, rejected document, ...).
    Server(String),
}

impl std::fmt::Display for CloudError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CloudError::Offline(m) | CloudError::Auth(m) | CloudError::Server(m) => write!(f, "{m}"),
        }
    }
}

struct Session {
    access: Zeroizing<String>,
    refresh: Zeroizing<String>,
    expires: Instant,
}

/// One row of `sap_launcher_sync`.
pub struct Remote {
    pub revision: u64,
    pub doc: Value,
    pub device: Option<String>,
    pub updated_at: Option<String>,
}

pub struct Client {
    /// Created on first use, so a WinHTTP failure is reported like any network error.
    http: Option<http::Session>,
    account: Account,
    session: Option<Session>,
}

/// `https://xyz.supabase.co/` -> `https://xyz.supabase.co`. Only https is accepted.
pub fn normalize_url(url: &str) -> Result<String, String> {
    let u = url.trim().trim_end_matches('/');
    let host = u.strip_prefix("https://").ok_or("The Cloud URL must start with https://")?;
    if host.is_empty() || host.contains(['/', '?', '#', ' ']) {
        return Err("Enter the Cloud URL, for example https://abcd.supabase.co".into());
    }
    Ok(u.to_string())
}

fn transport_error(e: NetError) -> CloudError {
    CloudError::Offline(e.reason)
}

/// Short human message from a Supabase/PostgREST error body (never echoes tokens).
fn error_message(body: &Value) -> String {
    for k in ["message", "msg", "error_description", "error"] {
        if let Some(s) = body.get(k).and_then(Value::as_str) {
            return s.chars().take(200).collect();
        }
    }
    String::new()
}

fn classify(status: u16, body: &Value) -> CloudError {
    let msg = error_message(body);
    let code = body.get("code").and_then(Value::as_str).unwrap_or("");
    if status >= 500 || status == 429 {
        return CloudError::Offline(format!("Server busy ({status})"));
    }
    if code == "PGRST205" || code == "PGRST202" || code == "42P01" || code == "42883" {
        return CloudError::Server("The sync table is missing in Supabase. Run supabase/sap_launcher.sql".into());
    }
    CloudError::Server(if msg.is_empty() { format!("Request failed ({status})") } else { format!("{msg} ({status})") })
}

impl Client {
    pub fn new(account: Account) -> Self {
        Client { http: None, account, session: None }
    }

    /// Sends one request; the response body is parsed as JSON (`Null` if empty or not JSON).
    fn send(&mut self, method: &str, url: &str, bearer: Option<&str>, body: Option<&Value>) -> Result<(u16, Value), CloudError> {
        if self.http.is_none() {
            let ua = concat!("sap-launcher/", env!("CARGO_PKG_VERSION"));
            self.http = Some(http::Session::new(ua, TIMEOUT).map_err(transport_error)?);
        }
        let mut headers: Vec<(&str, &str)> = vec![("apikey", &self.account.publishable_key), ("Accept", "application/json")];
        if let Some(b) = bearer {
            headers.push(("Authorization", b));
        }
        let bytes = body.map(|b| Zeroizing::new(serde_json::to_vec(b).unwrap_or_default()));
        if bytes.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        let http = self.http.as_ref().expect("session was just created");
        let (status, raw) = http.request(method, url, &headers, bytes.as_ref().map(|b| b.as_slice())).map_err(transport_error)?;
        Ok((status, serde_json::from_slice(&raw).unwrap_or(Value::Null)))
    }

    pub fn account(&self) -> &Account {
        &self.account
    }

    fn auth(&mut self, grant: &str, body: Value) -> Result<Session, CloudError> {
        let url = format!("{}/auth/v1/token?grant_type={grant}", self.account.supabase_url);
        let (status, body) = self.send("POST", &url, None, Some(&body))?;
        if status >= 500 || status == 429 {
            return Err(CloudError::Offline(format!("Sign-in server busy ({status})")));
        }
        if status != 200 {
            let code = body.get("error_code").or_else(|| body.get("error")).and_then(Value::as_str).unwrap_or("");
            return Err(match code {
                "invalid_credentials" | "invalid_grant" => CloudError::Auth("Wrong email or password".into()),
                "email_not_confirmed" => CloudError::Auth("The account's email is not confirmed".into()),
                "user_banned" => CloudError::Auth("The account is disabled".into()),
                _ if status == 401 => CloudError::Auth("The key was rejected".into()),
                _ => CloudError::Auth(match error_message(&body) {
                    m if m.is_empty() => format!("Sign-in failed ({status})"),
                    m => format!("Sign-in failed: {m}"),
                }),
            });
        }
        let access = body.get("access_token").and_then(Value::as_str);
        let refresh = body.get("refresh_token").and_then(Value::as_str);
        let (Some(access), Some(refresh)) = (access, refresh) else {
            return Err(CloudError::Server("Unexpected sign-in response".into()));
        };
        let secs = body.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
        Ok(Session {
            access: Zeroizing::new(access.to_string()),
            refresh: Zeroizing::new(refresh.to_string()),
            expires: Instant::now() + Duration::from_secs(secs).saturating_sub(EXPIRY_MARGIN),
        })
    }

    /// Signs in (or refreshes) when there is no valid access token.
    pub fn ensure_session(&mut self) -> Result<(), CloudError> {
        if self.session.as_ref().is_some_and(|s| Instant::now() < s.expires) {
            return Ok(());
        }
        if let Some(old) = self.session.take() {
            match self.auth("refresh_token", json!({ "refresh_token": old.refresh.as_str() })) {
                Ok(s) => {
                    self.session = Some(s);
                    return Ok(());
                }
                Err(CloudError::Offline(m)) => {
                    self.session = Some(old);
                    return Err(CloudError::Offline(m));
                }
                Err(_) => {} // refresh token revoked: sign in again below
            }
        }
        let body = json!({ "email": self.account.email, "password": self.account.password.as_str() });
        self.session = Some(self.auth("password", body)?);
        Ok(())
    }

    fn bearer(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("Bearer {}", self.session.as_ref().map(|s| s.access.as_str()).unwrap_or("")))
    }

    /// Runs one REST call with a valid session; a 401 (token revoked or
    /// expired early) signs in again once.
    fn rest(&mut self, method: &str, url: &str, payload: Option<&Value>) -> Result<Value, CloudError> {
        for attempt in 0..2 {
            self.ensure_session()?;
            let bearer = self.bearer();
            let (status, body) = self.send(method, url, Some(&bearer), payload)?;
            if status == 401 && attempt == 0 {
                self.session = None;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(classify(status, &body));
            }
            return Ok(body);
        }
        Err(CloudError::Auth("Signed out by the server".into()))
    }

    /// The user's row, if any. RLS returns only the signed-in user's row.
    pub fn pull(&mut self) -> Result<Option<Remote>, CloudError> {
        let url = format!("{}/rest/v1/sap_launcher_sync?select=doc,revision,device,updated_at", self.account.supabase_url);
        let body = self.rest("GET", &url, None)?;
        let Some(row) = body.as_array().and_then(|rows| rows.first()) else { return Ok(None) };
        let revision = row.get("revision").and_then(Value::as_u64).ok_or_else(|| CloudError::Server("Unexpected sync row".into()))?;
        Ok(Some(Remote {
            revision,
            doc: row.get("doc").cloned().unwrap_or(Value::Null),
            device: row.get("device").and_then(Value::as_str).map(str::to_string),
            updated_at: row.get("updated_at").and_then(Value::as_str).map(str::to_string),
        }))
    }

    /// Stores `doc` if the cloud is still at `expected` (0 = no row yet).
    /// `Ok(None)` means another computer pushed first.
    pub fn push(&mut self, expected: u64, doc: &Value, device: &str) -> Result<Option<u64>, CloudError> {
        let url = format!("{}/rest/v1/rpc/sap_launcher_push", self.account.supabase_url);
        let payload = json!({ "p_expected": expected, "p_doc": doc, "p_device": device });
        let body = self.rest("POST", &url, Some(&payload))?;
        Ok(body.as_u64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_must_be_https_project_root() {
        assert_eq!(normalize_url(" https://abc.supabase.co/ ").unwrap(), "https://abc.supabase.co");
        assert!(normalize_url("http://abc.supabase.co").is_err());
        assert!(normalize_url("https://").is_err());
        assert!(normalize_url("https://abc.supabase.co/rest/v1").is_err());
    }

    #[test]
    fn errors_are_classified() {
        assert!(matches!(classify(503, &Value::Null), CloudError::Offline(_)));
        let missing = json!({ "code": "PGRST205", "message": "Could not find the table" });
        assert!(classify(404, &missing).to_string().contains("sap_launcher.sql"));
        let bad = json!({ "code": "P0001", "message": "Invalid sync document" });
        assert_eq!(classify(400, &bad).to_string(), "Invalid sync document (400)");
    }
}
