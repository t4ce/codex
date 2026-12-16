//! Private, provider-scoped storage for the Google credential.
//!
//! The credential lives in `$CODEX_HOME/google/credentials.json`, separate from the
//! OpenAI `auth.json`, so signing in with Google never touches an OpenAI login.

use std::fmt;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;

use crate::API_KEY_ENV_VARS;

const GOOGLE_DIR: &str = "google";
const CREDENTIALS_FILE: &str = "credentials.json";
const API_KEY_UPLOAD_FILE: &str = "api_key";
const OAUTH_CLIENT_FILE: &str = "oauth_client.json";

/// Credential used for Gemini requests.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GoogleCredential {
    /// Gemini API key, sent as `x-goog-api-key`.
    ApiKey { api_key: String },
    /// OAuth grant from the paste-code sign-in.
    #[serde(rename = "oauth")]
    OAuth(OAuthCredential),
}

impl fmt::Debug for GoogleCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApiKey { .. } => f.write_str("GoogleCredential::ApiKey(<redacted>)"),
            Self::OAuth(credential) => credential.fmt(f),
        }
    }
}

impl GoogleCredential {
    /// Short human description used by the TUI and logs.
    pub fn describe(&self) -> &'static str {
        match self {
            Self::ApiKey { .. } => "Gemini API key",
            Self::OAuth(_) => "Google account",
        }
    }
}

/// OAuth tokens and the client that issued them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthCredential {
    pub client_id: String,
    pub client_secret: String,
    /// Google Cloud project billed for requests (`x-goog-user-project`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    /// Unix seconds at which `access_token` expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

impl fmt::Debug for OAuthCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthCredential")
            .field("client_id", &self.client_id)
            .field("project_id", &self.project_id)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

pub fn google_dir(codex_home: &Path) -> PathBuf {
    codex_home.join(GOOGLE_DIR)
}

pub fn credentials_path(codex_home: &Path) -> PathBuf {
    google_dir(codex_home).join(CREDENTIALS_FILE)
}

/// Plain-text API key file a user may upload instead of pasting the key.
pub fn api_key_upload_path(codex_home: &Path) -> PathBuf {
    google_dir(codex_home).join(API_KEY_UPLOAD_FILE)
}

/// Google "Desktop app" OAuth client JSON a user uploads to enable Google sign-in.
pub fn oauth_client_path(codex_home: &Path) -> PathBuf {
    google_dir(codex_home).join(OAUTH_CLIENT_FILE)
}

#[cfg(target_os = "trueos")]
fn assert_private_path(path: &Path) -> io::Result<()> {
    trueos::async_fs::block_on(trueos::async_fs::assert_private_path(
        path.as_os_str().as_encoded_bytes(),
    ))
    .map_err(|code| {
        let kind = match code {
            -1 | -4 | -6 => io::ErrorKind::InvalidInput,
            -8 => io::ErrorKind::NotFound,
            -19 => io::ErrorKind::PermissionDenied,
            -20 => io::ErrorKind::Unsupported,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(
            kind,
            format!("Google credential path requires a native owner-authorized workspace ({code})"),
        )
    })
}

#[cfg(not(target_os = "trueos"))]
fn assert_private_path(_path: &Path) -> io::Result<()> {
    Ok(())
}

fn read_optional(codex_home: &Path, path: &Path) -> io::Result<Option<String>> {
    let dir = google_dir(codex_home);
    if !dir.exists() {
        assert_private_path(&dir)?;
        return Ok(None);
    }
    assert_private_path(path)?;
    match std::fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Loads the stored credential, if any.
pub fn load_credential(codex_home: &Path) -> io::Result<Option<GoogleCredential>> {
    let path = credentials_path(codex_home);
    let Some(contents) = read_optional(codex_home, &path)? else {
        return Ok(None);
    };
    serde_json::from_str(&contents).map(Some).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("failed to parse {}: {err}", path.display()),
        )
    })
}

/// Atomically replaces the stored credential. Readers see the old or the new file.
pub fn save_credential(codex_home: &Path, credential: &GoogleCredential) -> io::Result<()> {
    let dir = google_dir(codex_home);
    assert_private_path(&dir)?;
    std::fs::create_dir_all(&dir)?;
    let path = credentials_path(codex_home);
    assert_private_path(&path)?;
    let json = serde_json::to_string_pretty(credential)?;
    // tempfile creates a 0600 file on Unix hosts; on TRUEOS it inherits the native
    // workspace's access key.
    let mut replacement = tempfile::NamedTempFile::new_in(&dir)?;
    replacement.write_all(json.as_bytes())?;
    replacement.as_file().sync_all()?;
    replacement.persist(&path).map_err(|err| err.error)?;
    Ok(())
}

/// Removes the stored credential. Uploaded key and client files are left alone.
pub fn delete_credential(codex_home: &Path) -> io::Result<bool> {
    let dir = google_dir(codex_home);
    if !dir.exists() {
        assert_private_path(&dir)?;
        return Ok(false);
    }
    let path = credentials_path(codex_home);
    assert_private_path(&path)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Reads `$CODEX_HOME/google/api_key`, accepting the key alone or `KEY=value` lines.
pub fn read_api_key_upload(codex_home: &Path) -> io::Result<Option<String>> {
    let Some(contents) = read_optional(codex_home, &api_key_upload_path(codex_home))? else {
        return Ok(None);
    };
    Ok(parse_api_key_text(&contents))
}

fn parse_api_key_text(contents: &str) -> Option<String> {
    contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| match line.split_once('=') {
            Some((_, value)) => value.trim().trim_matches('"').trim_matches('\''),
            None => line,
        })
        .find(|value| !value.is_empty() && !value.chars().any(char::is_whitespace))
        .map(str::to_owned)
}

/// Resolves the credential used at runtime: the stored credential first, then an
/// API key from the environment, then an uploaded API key file.
pub fn resolve_credential(codex_home: &Path) -> io::Result<Option<GoogleCredential>> {
    if let Some(credential) = load_credential(codex_home)? {
        return Ok(Some(credential));
    }
    for var in API_KEY_ENV_VARS {
        if let Ok(value) = std::env::var(var)
            && let Some(api_key) = parse_api_key_text(&value)
        {
            return Ok(Some(GoogleCredential::ApiKey { api_key }));
        }
    }
    Ok(read_api_key_upload(codex_home)?.map(|api_key| GoogleCredential::ApiKey { api_key }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn api_key_upload_accepts_bare_and_assignment_forms() {
        assert_eq!(parse_api_key_text("AIzaXYZ\n"), Some("AIzaXYZ".to_string()));
        assert_eq!(
            parse_api_key_text("# key\nGEMINI_API_KEY=\"AIzaXYZ\"\n"),
            Some("AIzaXYZ".to_string())
        );
        assert_eq!(parse_api_key_text("\n  \n"), None);
    }

    #[test]
    fn credential_round_trips_and_deletes() {
        let home = tempfile::tempdir().expect("tempdir");
        let credential = GoogleCredential::OAuth(OAuthCredential {
            client_id: "id".into(),
            client_secret: "secret".into(),
            project_id: Some("project".into()),
            refresh_token: "refresh".into(),
            access_token: None,
            expires_at: None,
        });
        save_credential(home.path(), &credential).expect("save");
        assert_eq!(
            load_credential(home.path()).expect("load"),
            Some(credential)
        );
        assert!(delete_credential(home.path()).expect("delete"));
        assert_eq!(load_credential(home.path()).expect("load"), None);
    }
}
