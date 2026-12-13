//! TRUEOS: built-in Google Gemini provider (`googleauth` feature).
//!
//! Gemini speaks its own `generateContent` protocol ([`WireApi::Gemini`]) and is
//! authenticated by the Google credential store, never by the OpenAI login.

use crate::ModelProviderInfo;
use crate::WireApi;

pub const GEMINI_PROVIDER_ID: &str = "gemini";
pub const GEMINI_PROVIDER_NAME: &str = "Google Gemini";
pub const GEMINI_DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

impl ModelProviderInfo {
    pub fn create_gemini_provider() -> ModelProviderInfo {
        ModelProviderInfo {
            name: GEMINI_PROVIDER_NAME.into(),
            base_url: Some(GEMINI_DEFAULT_BASE_URL.into()),
            wire_api: WireApi::Gemini,
            requires_openai_auth: false,
            supports_websockets: false,
            supports_standalone_web_search: false,
            include_internal_metadata: false,
            ..ModelProviderInfo::default()
        }
    }

    pub fn is_gemini(&self) -> bool {
        self.name == GEMINI_PROVIDER_NAME && self.wire_api == WireApi::Gemini
    }
}
