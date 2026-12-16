//! Google OAuth with the paste-code flow.
//!
//! Codex prints a Google sign-in link. The user opens it on any device (phone, Hull,
//! another computer) and approves access. Google then redirects the browser to a
//! loopback address that nothing listens on. The browser shows an error page, but
//! its address bar holds the authorization code. The user pastes either the code or
//! the whole address back into Codex. No local listener or open port is needed.

use std::path::Path;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use codex_transport::http::HttpClient;
use serde::Deserialize;
use sha2::Digest;
use sha2::Sha256;
use url::Url;

use crate::store::OAuthCredential;
use crate::store::oauth_client_path;

const DEFAULT_AUTH_URI: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
/// Loopback redirect accepted for Google "Desktop app" clients. Nothing listens here.
const PASTE_CODE_REDIRECT_URI: &str = "http://127.0.0.1:8765/";
/// Scopes that Google documents for calling the Gemini API with OAuth.
const GEMINI_SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform \
https://www.googleapis.com/auth/generative-language.retriever";
/// Refresh this many seconds before Google's stated expiry.
const REFRESH_SKEW_SECONDS: i64 = 60;

/// The user's own Google "Desktop app" OAuth client.
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthClient {
    pub client_id: String,
    pub client_secret: String,
    pub project_id: Option<String>,
    pub auth_uri: String,
    pub token_uri: String,
}

impl std::fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthClient")
            .field("client_id", &self.client_id)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct ClientFields {
    client_id: String,
    client_secret: String,
    project_id: Option<String>,
    auth_uri: Option<String>,
    token_uri: Option<String>,
}

/// Loads `$CODEX_HOME/google/oauth_client.json`, the JSON downloaded for a Google
/// Cloud OAuth client of type "Desktop app". Returns `Ok(None)` when absent.
pub fn load_oauth_client(codex_home: &Path) -> Result<Option<OAuthClient>, String> {
    let path = oauth_client_path(codex_home);
    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("Cannot read {}: {err}", path.display())),
    };
    let not_a_client = || {
        format!(
            "{} is not a Google OAuth client file. Download the JSON of a \"Desktop app\" OAuth client from Google Cloud.",
            path.display()
        )
    };
    let file: serde_json::Value = serde_json::from_str(&contents).map_err(|_| not_a_client())?;
    if file.get("web").is_some() {
        return Err(format!(
            "{} is a \"Web application\" client. Create a \"Desktop app\" OAuth client instead.",
            path.display()
        ));
    }
    // Google wraps Desktop clients in an "installed" object; accept the bare fields too.
    let fields = file.get("installed").cloned().unwrap_or(file);
    let fields: ClientFields = serde_json::from_value(fields).map_err(|_| not_a_client())?;
    if fields.client_id.trim().is_empty() || fields.client_secret.trim().is_empty() {
        return Err(format!(
            "{} has an empty client_id or client_secret.",
            path.display()
        ));
    }
    Ok(Some(OAuthClient {
        client_id: fields.client_id.trim().to_owned(),
        client_secret: fields.client_secret.trim().to_owned(),
        project_id: fields.project_id.filter(|id| !id.trim().is_empty()),
        auth_uri: fields
            .auth_uri
            .filter(|uri| uri.starts_with("https://"))
            .unwrap_or_else(|| DEFAULT_AUTH_URI.to_owned()),
        token_uri: fields
            .token_uri
            .filter(|uri| uri.starts_with("https://"))
            .unwrap_or_else(|| DEFAULT_TOKEN_URI.to_owned()),
    }))
}

/// One paste-code sign-in attempt.
pub struct PasteCodeLogin {
    client: OAuthClient,
    verifier: String,
    state: String,
    auth_url: String,
}

impl PasteCodeLogin {
    pub fn start(client: OAuthClient) -> Self {
        let verifier = random_token();
        let state = random_token();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = Url::parse(&client.auth_uri)
            .or_else(|_| Url::parse(DEFAULT_AUTH_URI))
            .unwrap_or_else(|_| unreachable!("default Google auth URI parses"));
        url.query_pairs_mut()
            .append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", PASTE_CODE_REDIRECT_URI)
            .append_pair("response_type", "code")
            .append_pair("scope", GEMINI_SCOPES)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent");
        Self {
            client,
            verifier,
            state,
            auth_url: url.into(),
        }
    }

    /// Link to open on any device.
    pub fn auth_url(&self) -> &str {
        &self.auth_url
    }

    /// Exchanges the pasted code (or the full redirected address) for tokens.
    pub async fn finish(&self, http: &HttpClient, pasted: &str) -> Result<OAuthCredential, String> {
        let code = extract_code(pasted, &self.state)?;
        let token = request_token(
            http,
            &self.client.token_uri,
            &[
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", PASTE_CODE_REDIRECT_URI),
                ("client_id", self.client.client_id.as_str()),
                ("client_secret", self.client.client_secret.as_str()),
                ("code_verifier", self.verifier.as_str()),
            ],
        )
        .await?;
        let refresh_token = token.refresh_token.clone().ok_or_else(|| {
            "Google did not return a refresh token. Remove Codex from your Google account's third-party access and sign in again.".to_string()
        })?;
        Ok(OAuthCredential {
            client_id: self.client.client_id.clone(),
            client_secret: self.client.client_secret.clone(),
            project_id: self.client.project_id.clone(),
            refresh_token,
            access_token: Some(token.access_token),
            expires_at: token.expires_in.map(|seconds| unix_now() + seconds),
        })
    }
}

/// Whether the stored access token must be refreshed before use.
pub(crate) fn needs_refresh(credential: &OAuthCredential) -> bool {
    match (&credential.access_token, credential.expires_at) {
        (Some(_), Some(expires_at)) => unix_now() + REFRESH_SKEW_SECONDS >= expires_at,
        (Some(_), None) => false,
        (None, _) => true,
    }
}

/// Refreshes the access token in place.
pub(crate) async fn refresh(
    http: &HttpClient,
    credential: &mut OAuthCredential,
) -> Result<(), String> {
    let token = request_token(
        http,
        DEFAULT_TOKEN_URI,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", credential.refresh_token.as_str()),
            ("client_id", credential.client_id.as_str()),
            ("client_secret", credential.client_secret.as_str()),
        ],
    )
    .await?;
    credential.access_token = Some(token.access_token);
    credential.expires_at = token.expires_in.map(|seconds| unix_now() + seconds);
    if let Some(refresh_token) = token.refresh_token {
        credential.refresh_token = refresh_token;
    }
    Ok(())
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: Option<i64>,
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct TokenError {
    error: Option<String>,
    error_description: Option<String>,
}

async fn request_token(
    http: &HttpClient,
    token_uri: &str,
    parameters: &[(&str, &str)],
) -> Result<TokenResponse, String> {
    let body = {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.extend_pairs(parameters.iter().copied());
        form.finish()
    };
    let response = http
        .post(token_uri)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|err| format!("Could not reach Google: {err}"))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|err| format!("Could not read Google's reply: {err}"))?;
    if !status.is_success() {
        let detail = serde_json::from_str::<TokenError>(&body)
            .ok()
            .and_then(|error| match (error.error, error.error_description) {
                (Some(code), Some(description)) => Some(format!("{code}: {description}")),
                (Some(code), None) => Some(code),
                (None, description) => description,
            })
            .unwrap_or_else(|| status.to_string());
        return Err(match detail.as_str() {
            detail if detail.starts_with("invalid_grant") => format!(
                "Google rejected the sign-in ({detail}). Codes are single-use and expire after a few minutes; sign in again."
            ),
            detail => format!("Google rejected the sign-in ({detail})."),
        });
    }
    serde_json::from_str(&body).map_err(|err| format!("Unexpected reply from Google: {err}"))
}

/// Accepts a bare code, a query string, or the full redirected URL.
fn extract_code(pasted: &str, expected_state: &str) -> Result<String, String> {
    let pasted = pasted.trim();
    if pasted.is_empty() {
        return Err("Paste the code or the address shown after signing in.".into());
    }
    if !pasted.contains("code=") {
        // Codes contain '/' which browsers may show percent-encoded.
        return Ok(percent_decode(pasted));
    }
    let query = match pasted.split_once('?') {
        Some((_, query)) => query,
        None => pasted,
    };
    let query = query.split('#').next().unwrap_or(query);
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "code" => code = Some(value.into_owned()),
            "state" => state = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(format!("Google sign-in was not completed ({error})."));
    }
    if let Some(state) = state
        && state != expected_state
    {
        return Err(
            "This address belongs to an older sign-in attempt. Use the newest link.".into(),
        );
    }
    code.filter(|code| !code.is_empty())
        .ok_or_else(|| "The pasted address does not contain a code.".into())
}

fn percent_decode(value: &str) -> String {
    url::form_urlencoded::parse(format!("v={value}").as_bytes())
        .next()
        .map(|(_, value)| value.into_owned())
        .unwrap_or_else(|| value.to_owned())
}

fn random_token() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn extracts_code_from_bare_value_and_redirect_url() {
        assert_eq!(extract_code(" 4/0Abc ", "s"), Ok("4/0Abc".to_string()));
        assert_eq!(extract_code("4%2F0Abc", "s"), Ok("4/0Abc".to_string()));
        assert_eq!(
            extract_code("http://127.0.0.1:8765/?state=s&code=4%2F0Abc&scope=x", "s"),
            Ok("4/0Abc".to_string())
        );
        assert!(extract_code("http://127.0.0.1:8765/?state=old&code=x", "s").is_err());
        assert!(extract_code("http://127.0.0.1:8765/?error=access_denied", "s").is_err());
    }

    #[test]
    fn auth_url_requests_offline_pkce_consent() {
        let login = PasteCodeLogin::start(OAuthClient {
            client_id: "id.apps.googleusercontent.com".into(),
            client_secret: "secret".into(),
            project_id: None,
            auth_uri: DEFAULT_AUTH_URI.into(),
            token_uri: DEFAULT_TOKEN_URI.into(),
        });
        let url = Url::parse(login.auth_url()).expect("url");
        let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(
            pairs.get("access_type").map(String::as_str),
            Some("offline")
        );
        assert_eq!(
            pairs.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(
            pairs.get("redirect_uri").map(String::as_str),
            Some(PASTE_CODE_REDIRECT_URI)
        );
    }

    #[test]
    fn parses_installed_client_file() {
        let home = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(home.path().join("google")).expect("dir");
        std::fs::write(
            oauth_client_path(home.path()),
            r#"{"installed":{"client_id":"id","project_id":"p","auth_uri":"https://accounts.google.com/o/oauth2/auth","token_uri":"https://oauth2.googleapis.com/token","client_secret":"s","redirect_uris":["http://localhost"]}}"#,
        )
        .expect("write");
        let client = load_oauth_client(home.path())
            .expect("load")
            .expect("client");
        assert_eq!(client.client_id, "id");
        assert_eq!(client.project_id.as_deref(), Some("p"));
    }
}
