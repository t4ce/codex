//! Request authentication for Gemini.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::PoisonError;

use codex_transport::api::AuthError;
use codex_transport::api::AuthHeaderTelemetry;
use codex_transport::api::AuthHeadersFuture;
use codex_transport::api::AuthProvider;
use codex_transport::api::AuthRefreshFuture;
use codex_transport::http::HttpClient;
use http::HeaderMap;
use http::HeaderValue;
use http::header::AUTHORIZATION;

use crate::oauth;
use crate::store::GoogleCredential;
use crate::store::OAuthCredential;
use crate::store::save_credential;

const API_KEY_HEADER: &str = "x-goog-api-key";
const USER_PROJECT_HEADER: &str = "x-goog-user-project";

/// Attaches the Google credential to Gemini requests, refreshing OAuth tokens as needed.
pub struct GoogleAuthProvider {
    codex_home: PathBuf,
    credential: Mutex<GoogleCredential>,
    refresh_lock: tokio::sync::Mutex<()>,
    http: HttpClient,
}

impl std::fmt::Debug for GoogleAuthProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleAuthProvider").finish_non_exhaustive()
    }
}

impl GoogleAuthProvider {
    pub fn new(codex_home: PathBuf, credential: GoogleCredential) -> Self {
        Self {
            codex_home,
            credential: Mutex::new(credential),
            refresh_lock: tokio::sync::Mutex::new(()),
            http: codex_login::default_client::create_client(),
        }
    }

    fn snapshot(&self) -> GoogleCredential {
        self.credential
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Refreshes the OAuth token. `force` ignores the remaining lifetime.
    async fn refresh_oauth(&self, force: bool) -> Result<OAuthCredential, AuthError> {
        let _guard = self.refresh_lock.lock().await;
        // Another request may have refreshed while this one waited.
        let GoogleCredential::OAuth(mut credential) = self.snapshot() else {
            return Err(AuthError::Build("Google credential is not OAuth".into()));
        };
        if !force && !oauth::needs_refresh(&credential) {
            return Ok(credential);
        }
        oauth::refresh(&self.http, &mut credential)
            .await
            .map_err(AuthError::Transient)?;
        let updated = GoogleCredential::OAuth(credential.clone());
        if let Err(err) = save_credential(&self.codex_home, &updated) {
            // The token still works for this process; the next start refreshes again.
            tracing::warn!("failed to persist refreshed Google token: {err}");
        }
        *self
            .credential
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = updated;
        Ok(credential)
    }

    fn insert_oauth_headers(
        headers: &mut HeaderMap,
        credential: &OAuthCredential,
    ) -> Result<(), AuthError> {
        let token = credential
            .access_token
            .as_deref()
            .ok_or_else(|| AuthError::Build("Google access token is missing".into()))?;
        let value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| AuthError::Build("Google access token is not a valid header".into()))?;
        headers.insert(AUTHORIZATION, value);
        if let Some(project) = credential.project_id.as_deref()
            && let Ok(value) = HeaderValue::from_str(project)
        {
            headers.insert(USER_PROJECT_HEADER, value);
        }
        Ok(())
    }
}

impl AuthProvider for GoogleAuthProvider {
    fn add_auth_headers(&self, headers: &mut HeaderMap) -> Result<(), AuthError> {
        match self.snapshot() {
            GoogleCredential::ApiKey { api_key } => {
                let value = HeaderValue::from_str(&api_key)
                    .map_err(|_| AuthError::Build("Gemini API key is not a valid header".into()))?;
                headers.insert(API_KEY_HEADER, value);
                headers.remove(AUTHORIZATION);
                Ok(())
            }
            GoogleCredential::OAuth(credential) if !oauth::needs_refresh(&credential) => {
                Self::insert_oauth_headers(headers, &credential)
            }
            GoogleCredential::OAuth(_) => Err(AuthError::Build(
                "Google access token needs an asynchronous refresh".into(),
            )),
        }
    }

    fn auth_header_telemetry(&self) -> Result<AuthHeaderTelemetry, AuthError> {
        Ok(AuthHeaderTelemetry {
            attached: true,
            name: Some(match self.snapshot() {
                GoogleCredential::ApiKey { .. } => API_KEY_HEADER,
                GoogleCredential::OAuth(_) => "authorization",
            }),
        })
    }

    fn apply_auth_headers(&self, mut headers: HeaderMap) -> AuthHeadersFuture<'_> {
        Box::pin(async move {
            match self.snapshot() {
                GoogleCredential::ApiKey { .. } => {
                    self.add_auth_headers(&mut headers)?;
                }
                GoogleCredential::OAuth(credential) => {
                    let credential = if oauth::needs_refresh(&credential) {
                        self.refresh_oauth(/*force*/ false).await?
                    } else {
                        credential
                    };
                    Self::insert_oauth_headers(&mut headers, &credential)?;
                }
            }
            Ok(headers)
        })
    }

    fn refresh_after_unauthorized(&self, rejected_headers: HeaderMap) -> AuthRefreshFuture<'_> {
        Box::pin(async move {
            let GoogleCredential::OAuth(current) = self.snapshot() else {
                return false;
            };
            // Reuse a refresh that already happened after the rejected request was signed.
            let rejected_token = rejected_headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(str::to_owned);
            if rejected_token.is_some() && rejected_token != current.access_token {
                return true;
            }
            self.refresh_oauth(/*force*/ true).await.is_ok()
        })
    }
}
