//! Conservative authentication checks that run before the provisional composer appears.
//!
//! Existing configuration, daemon, or authentication state keeps the composer visible.

use std::ffi::OsString;
use std::io;
use std::path::Path;

use codex_login::AuthConfig;
use codex_login::AuthDotJson;
use codex_protocol::auth::AuthMode;
use codex_protocol::shell_environment::OPENAI_FEDERATION_RULE_ID_ENV_VAR;
use codex_protocol::shell_environment::OPENAI_IDENTITY_TOKEN_FILE_ENV_VAR;
use codex_utils_paths::absolute_path::AbsolutePathBuf;

<<<<<<< HEAD
/// Recognize the single configuration override synthesized by the legacy `--search` flag.
pub(super) fn has_only_search_config_override(cli_kv_overrides: &[(String, toml::Value)]) -> bool {
    matches!(
        cli_kv_overrides,
        [(key, toml::Value::String(value))] if key == "web_search" && value == "live"
    )
}

/// Which provider's persisted credential is being offered at startup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum StartupAccountKind {
    Chatgpt,
    #[cfg(feature = "googleauth")]
    Google,
}

/// A persisted account identity shown before Codex starts using credentials.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct StartupAccount {
    pub(super) label: String,
    pub(super) kind: StartupAccountKind,
}

impl StartupAccount {
    fn from_auth(auth: &AuthDotJson) -> Option<Self> {
        let mode = auth.auth_mode.unwrap_or_else(|| {
            if auth.personal_access_token.is_some() {
                AuthMode::PersonalAccessToken
            } else if auth.bedrock_api_key.is_some() {
                AuthMode::BedrockApiKey
            } else if auth.bedrock_access_keys.is_some() {
                AuthMode::BedrockAccessKeys
            } else if auth.agent_identity.is_some() {
                AuthMode::AgentIdentity
            } else if auth.openai_api_key.is_some() {
                AuthMode::ApiKey
            } else {
                AuthMode::Chatgpt
            }
        });
        if mode != AuthMode::Chatgpt {
            return None;
        }
        let tokens = auth.tokens.as_ref()?;
        let label = tokens
            .id_token
            .email
            .as_deref()
            .or(tokens.account_id.as_deref())
            .or(tokens.id_token.chatgpt_account_id.as_deref())
            .unwrap_or("ChatGPT account")
            .to_string();
        Some(Self {
            label,
            kind: StartupAccountKind::Chatgpt,
        })
    }
}

/// Load the saved startup identity without refreshing tokens or making network requests.
pub(super) fn load_startup_account(
    auth_config: &AuthConfig,
    model_provider: Option<&str>,
) -> std::io::Result<Option<StartupAccount>> {
    #[cfg(feature = "googleauth")]
    if model_provider == Some(codex_model_provider_info::GEMINI_PROVIDER_ID) {
        return Ok(
            codex_google_auth::load_credential(&auth_config.codex_home)?.map(|credential| {
                StartupAccount {
                    label: format!("Google Gemini ({})", credential.describe()),
                    kind: StartupAccountKind::Google,
                }
            }),
        );
    }
    #[cfg(not(feature = "googleauth"))]
    let _ = model_provider;

    if codex_login::is_workload_identity_selected()
        || codex_login::read_codex_access_token_from_env().is_some()
        || codex_login::read_openai_api_key_from_env().is_some()
    {
        return Ok(None);
    }
    let Some(auth) = codex_login::load_auth_dot_json(
        &auth_config.codex_home,
        auth_config.auth_credentials_store_mode,
        auth_config.keyring_backend_kind,
    )?
    else {
        return Ok(None);
    };
    Ok(StartupAccount::from_auth(&auth))
}

=======
>>>>>>> upstream/main
/// Hide the composer when the default file-backed account cannot already be authenticated.
pub(super) fn should_delay_startup_composer_for_first_login(
    codex_home: &Path,
    system_config_path: io::Result<AbsolutePathBuf>,
    managed_configuration: impl FnOnce() -> io::Result<bool>,
    environment_variable: impl Fn(&str) -> Option<OsString>,
) -> bool {
    if environment_variable(codex_login::CODEX_ACCESS_TOKEN_ENV_VAR).is_some_and(|credential| {
        credential
            .to_str()
            .is_some_and(|value| !value.trim().is_empty())
    }) || environment_variable(OPENAI_FEDERATION_RULE_ID_ENV_VAR).is_some()
        || environment_variable(OPENAI_IDENTITY_TOKEN_FILE_ENV_VAR).is_some()
    {
        return false;
    }

    let Ok(system_config_path) = system_config_path else {
        return false;
    };
    if !matches!(system_config_path.as_path().try_exists(), Ok(false)) {
        return false;
    }

    match std::fs::metadata(codex_home) {
        Ok(metadata) if !metadata.is_dir() => return false,
        Ok(_) => {
            // With file auth as the default, auth.json is a hint of existing credentials.
            // An existing config.toml may select keyring storage, which need not create
            // auth.json. Keep the composer visible when any of these files exists;
            // the normal account lookup decides whether sign-in is required.
            for state_file in ["auth.json", "config.toml", "environments.toml"] {
                if !matches!(codex_home.join(state_file).try_exists(), Ok(false)) {
                    return false;
                }
            }

            let Ok(daemon_socket) =
                codex_app_server_client::app_server_control_socket_path(codex_home)
            else {
                return false;
            };
            if !matches!(daemon_socket.as_path().try_exists(), Ok(false)) {
                return false;
            }
        }
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && matches!(codex_home.try_exists(), Ok(false)) => {}
        Err(_) => return false,
    }

    matches!(managed_configuration(), Ok(false))
}

#[cfg(test)]
#[path = "startup_preflight_tests.rs"]
mod tests;
