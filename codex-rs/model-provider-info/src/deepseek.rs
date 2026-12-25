//! TRUEOS: built-in DeepSeek provider (`deepseek` feature).
//!
//! DeepSeek exposes the Responses API natively, so this provider reuses Codex's
//! normal Responses transport. Authentication uses a normal provider API key.

use crate::ModelProviderInfo;
use crate::WireApi;

pub const DEEPSEEK_PROVIDER_ID: &str = "deepseek";
pub const DEEPSEEK_PROVIDER_NAME: &str = "DeepSeek";
pub const DEEPSEEK_DEFAULT_BASE_URL: &str = "https://api.deepseek.com";
pub const DEEPSEEK_API_KEY_ENV: &str = "DEEPSEEK_API_KEY";
pub const DEEPSEEK_API_KEY_URL: &str = "https://platform.deepseek.com/api_keys";
pub const DEEPSEEK_FLASH_MODEL: &str = "deepseek-flash";
pub const DEEPSEEK_PRO_MODEL: &str = "deepseek-v4-pro";

impl ModelProviderInfo {
    pub fn create_deepseek_provider() -> ModelProviderInfo {
        ModelProviderInfo {
            name: DEEPSEEK_PROVIDER_NAME.into(),
            base_url: Some(DEEPSEEK_DEFAULT_BASE_URL.into()),
            env_key: Some(DEEPSEEK_API_KEY_ENV.into()),
            env_key_instructions: Some(
                "Create a DeepSeek API key at https://platform.deepseek.com/api_keys and set \
                 DEEPSEEK_API_KEY."
                    .into(),
            ),
            wire_api: WireApi::Responses,
            requires_openai_auth: false,
            supports_websockets: false,
            supports_standalone_web_search: true,
            include_internal_metadata: false,
            ..ModelProviderInfo::default()
        }
    }

    pub fn is_deepseek(&self) -> bool {
        self.name == DEEPSEEK_PROVIDER_NAME && self.wire_api == WireApi::Responses
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepseek_provider_uses_native_responses_and_an_env_api_key() {
        let provider = ModelProviderInfo::create_deepseek_provider();

        assert_eq!(provider.name, DEEPSEEK_PROVIDER_NAME);
        assert_eq!(
            provider.base_url.as_deref(),
            Some(DEEPSEEK_DEFAULT_BASE_URL)
        );
        assert_eq!(provider.wire_api, WireApi::Responses);
        assert_eq!(provider.env_key.as_deref(), Some(DEEPSEEK_API_KEY_ENV));
        assert!(!provider.requires_openai_auth);
        assert!(!provider.supports_websockets);
        assert!(provider.supports_standalone_web_search);
        assert!(provider.is_deepseek());
    }

    #[test]
    fn deepseek_provider_is_built_in() {
        let providers = crate::built_in_model_providers(/*openai_base_url*/ None);
        assert_eq!(
            providers.get(DEEPSEEK_PROVIDER_ID),
            Some(&ModelProviderInfo::create_deepseek_provider())
        );
    }

    #[test]
    fn configured_deepseek_provider_preserves_existing_setups() {
        let configured = ModelProviderInfo {
            name: DEEPSEEK_PROVIDER_NAME.into(),
            base_url: Some("https://deepseek.example.test".into()),
            experimental_bearer_token: Some("existing-token".into()),
            wire_api: WireApi::Responses,
            ..ModelProviderInfo::default()
        };
        let merged = crate::merge_configured_model_providers(
            crate::built_in_model_providers(/*openai_base_url*/ None),
            [(DEEPSEEK_PROVIDER_ID.to_string(), configured.clone())]
                .into_iter()
                .collect(),
        )
        .expect("DeepSeek override should merge");

        assert_eq!(merged.get(DEEPSEEK_PROVIDER_ID), Some(&configured));
    }
}
