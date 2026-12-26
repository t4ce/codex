//! TRUEOS: built-in LocalBrain (Lumen) localhost Responses provider (`localbrain` feature).
//!
//! Lumen exposes an OpenAI-compatible Responses API over localhost HTTP, so this
//! provider reuses Codex's normal Responses transport with zero login or API key.

use crate::ModelProviderInfo;
use crate::WireApi;

pub const LOCALBRAIN_PROVIDER_ID: &str = "localbrain";
pub const LOCALBRAIN_PROVIDER_NAME: &str = "LocalBrain (Lumen)";
pub const LOCALBRAIN_DEFAULT_BASE_URL: &str = "http://127.0.0.1:11435/v1";
pub const LOCALBRAIN_DEFAULT_MODEL: &str = "lfm2.5-350m";
pub const LOCALBRAIN_IDLE_TIMEOUT_MS: u64 = 300_000;

impl ModelProviderInfo {
    pub fn create_localbrain_provider() -> ModelProviderInfo {
        ModelProviderInfo {
            name: LOCALBRAIN_PROVIDER_NAME.into(),
            base_url: Some(LOCALBRAIN_DEFAULT_BASE_URL.into()),
            env_key: None,
            env_key_instructions: None,
            experimental_bearer_token: None,
            auth: None,
            wire_api: WireApi::Responses,
            requires_openai_auth: false,
            supports_websockets: false,
            supports_standalone_web_search: false,
            include_internal_metadata: false,
            request_max_retries: Some(0),
            stream_max_retries: Some(0),
            stream_idle_timeout_ms: Some(LOCALBRAIN_IDLE_TIMEOUT_MS),
            ..ModelProviderInfo::default()
        }
    }

    pub fn is_localbrain(&self) -> bool {
        self.name == LOCALBRAIN_PROVIDER_NAME && self.wire_api == WireApi::Responses
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localbrain_provider_uses_localhost_responses_without_auth() {
        let provider = ModelProviderInfo::create_localbrain_provider();

        assert_eq!(provider.name, LOCALBRAIN_PROVIDER_NAME);
        assert_eq!(
            provider.base_url.as_deref(),
            Some(LOCALBRAIN_DEFAULT_BASE_URL)
        );
        assert_eq!(provider.wire_api, WireApi::Responses);
        assert!(provider.env_key.is_none());
        assert!(provider.auth.is_none());
        assert!(!provider.requires_openai_auth);
        assert!(!provider.supports_websockets);
        assert!(!provider.supports_standalone_web_search);
        assert_eq!(provider.request_max_retries, Some(0));
        assert_eq!(provider.stream_max_retries, Some(0));
        assert_eq!(
            provider.stream_idle_timeout_ms,
            Some(LOCALBRAIN_IDLE_TIMEOUT_MS)
        );
        assert!(provider.is_localbrain());
    }

    #[test]
    fn localbrain_provider_is_built_in() {
        let providers = crate::built_in_model_providers(/*openai_base_url*/ None);
        assert_eq!(
            providers.get(LOCALBRAIN_PROVIDER_ID),
            Some(&ModelProviderInfo::create_localbrain_provider())
        );
    }

    #[test]
    fn configured_localbrain_provider_preserves_overrides() {
        let configured = ModelProviderInfo {
            name: LOCALBRAIN_PROVIDER_NAME.into(),
            base_url: Some("http://127.0.0.1:19999/v1".into()),
            wire_api: WireApi::Responses,
            requires_openai_auth: false,
            ..ModelProviderInfo::default()
        };
        let merged = crate::merge_configured_model_providers(
            crate::built_in_model_providers(/*openai_base_url*/ None),
            [(LOCALBRAIN_PROVIDER_ID.to_string(), configured.clone())]
                .into_iter()
                .collect(),
        )
        .expect("LocalBrain override should merge");

        assert_eq!(merged.get(LOCALBRAIN_PROVIDER_ID), Some(&configured));
    }
}
