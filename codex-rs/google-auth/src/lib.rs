//! Google credentials for the TRUEOS Gemini provider.
//!
//! Two credential sources exist and nothing else:
//!
//! * a Gemini API key (pasted in the TUI, uploaded as `$CODEX_HOME/google/api_key`,
//!   or exported as `GEMINI_API_KEY` / `GOOGLE_API_KEY`), sent as `x-goog-api-key`;
//! * a Google OAuth grant obtained with the paste-code flow: the sign-in link is
//!   opened on any device and the resulting code is pasted back. The OAuth client
//!   is the user's own "Desktop app" client, uploaded as
//!   `$CODEX_HOME/google/oauth_client.json` (the JSON downloaded from Google Cloud).
//!
//! Google's device-authorization grant rejects the Gemini scopes, so it is not used.
//! Everything Google-specific in Codex lives behind the `googleauth` Cargo feature.

mod auth_provider;
mod discovery;
mod oauth;
mod store;

pub use auth_provider::GoogleAuthProvider;
pub use discovery::GeminiModel;
pub use discovery::list_models;
pub use discovery::load_model_cache;
pub use discovery::pick_default_model;
pub use discovery::save_model_cache;
pub use oauth::OAuthClient;
pub use oauth::PasteCodeLogin;
pub use oauth::load_oauth_client;
pub use store::GoogleCredential;
pub use store::OAuthCredential;
pub use store::api_key_upload_path;
pub use store::credentials_path;
pub use store::delete_credential;
pub use store::google_dir;
pub use store::load_credential;
pub use store::oauth_client_path;
pub use store::read_api_key_upload;
pub use store::resolve_credential;
pub use store::save_credential;

/// Base URL of the Gemini API (AI Studio / Generative Language API).
pub const GEMINI_API_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

/// Environment variables consulted for an API key when nothing is stored.
pub const API_KEY_ENV_VARS: [&str; 2] = ["GEMINI_API_KEY", "GOOGLE_API_KEY"];

/// Returns the Codex home used for Google credentials.
pub fn codex_home() -> std::io::Result<std::path::PathBuf> {
    codex_utils_paths::home_dir::find_codex_home().map(|home| home.to_path_buf())
}
