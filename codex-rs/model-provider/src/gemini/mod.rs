//! TRUEOS: Google Gemini runtime provider (`googleauth` feature).
//!
//! Credentials come from the Google credential store (`codex-google-auth`), never from
//! the OpenAI `auth.json`. The model catalog lists the Gemini models discovered at
//! sign-in, shaped by the bundled Codex model metadata.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use codex_google_auth::GeminiModel;
use codex_google_auth::GoogleAuthProvider;
use codex_login::AuthManager;
use codex_login::CodexAuth;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::RemoteCompactionSupport;
use codex_models_manager::ModelOrigin;
use codex_models_manager::manager::SharedModelsManager;
use codex_models_manager::manager::StaticModelsManager;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::openai_models::ToolMode;
use codex_transport::api::SharedAuthProvider;

use crate::ProviderCapabilities;
use crate::provider::ModelProvider;
use crate::provider::ModelProviderFuture;
use crate::provider::ProviderAccountResult;
use crate::provider::ProviderAccountState;

/// Used when sign-in could not list models (for example, an environment API key).
const FALLBACK_MODELS: &[(&str, &str)] = &[
    ("gemini-3-pro-preview", "Gemini 3 Pro Preview"),
    ("gemini-3-flash-preview", "Gemini 3 Flash Preview"),
    ("gemini-2.5-pro", "Gemini 2.5 Pro"),
    ("gemini-2.5-flash", "Gemini 2.5 Flash"),
];
const DEFAULT_CONTEXT_WINDOW: i64 = 1_048_576;

#[derive(Debug)]
pub(crate) struct GeminiModelProvider {
    info: ModelProviderInfo,
    auth: std::sync::Mutex<Option<Arc<GoogleAuthProvider>>>,
}

impl GeminiModelProvider {
    pub(crate) fn new(info: ModelProviderInfo) -> Self {
        Self {
            info,
            auth: std::sync::Mutex::new(None),
        }
    }

    fn google_auth(&self) -> Result<Arc<GoogleAuthProvider>> {
        let mut cached = self
            .auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(auth) = cached.as_ref() {
            return Ok(Arc::clone(auth));
        }
        let codex_home = codex_google_auth::codex_home()?;
        let credential = codex_google_auth::resolve_credential(&codex_home)?.ok_or_else(|| {
            CodexErr::InvalidRequest(
                "Google Gemini is selected but no Google credential is stored. Restart Codex and \
choose Google, or put a Gemini API key in ~/.codex/google/api_key."
                    .to_string(),
            )
        })?;
        let auth = Arc::new(GoogleAuthProvider::new(codex_home, credential));
        *cached = Some(Arc::clone(&auth));
        Ok(auth)
    }
}

impl ModelProvider for GeminiModelProvider {
    fn info(&self) -> &ModelProviderInfo {
        &self.info
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            reasoning_summaries: true,
            image_generation: false,
            web_search: false,
            external_web_access: false,
            remote_compaction: RemoteCompactionSupport::Unsupported,
        }
    }

    fn approval_review_preferred_model(&self) -> &'static str {
        "gemini-2.5-flash"
    }

    fn memory_extraction_preferred_model(&self) -> &'static str {
        "gemini-2.5-flash"
    }

    fn memory_consolidation_preferred_model(&self) -> &'static str {
        "gemini-2.5-pro"
    }

    fn auth_manager(&self) -> Option<Arc<AuthManager>> {
        None
    }

    fn auth(&self) -> ModelProviderFuture<'_, Option<CodexAuth>> {
        Box::pin(async { None })
    }

    fn account_state(&self) -> ProviderAccountResult {
        Ok(ProviderAccountState {
            account: None,
            requires_openai_auth: false,
        })
    }

    fn api_auth(&self) -> ModelProviderFuture<'_, Result<SharedAuthProvider>> {
        Box::pin(async move {
            let auth: SharedAuthProvider = self.google_auth()?;
            Ok(auth)
        })
    }

    fn models_manager(
        &self,
        codex_home: PathBuf,
        config_model_catalog: Option<ModelsResponse>,
    ) -> SharedModelsManager {
        gemini_models_manager(Some(&codex_home), config_model_catalog)
    }

    fn models_manager_without_cache(
        &self,
        config_model_catalog: Option<ModelsResponse>,
    ) -> SharedModelsManager {
        let codex_home = codex_google_auth::codex_home().ok();
        gemini_models_manager(codex_home.as_deref(), config_model_catalog)
    }
}

fn gemini_models_manager(
    codex_home: Option<&Path>,
    config_model_catalog: Option<ModelsResponse>,
) -> SharedModelsManager {
    let (catalog, origin) = match config_model_catalog {
        Some(catalog) => (catalog, ModelOrigin::ExplicitConfig),
        None => (gemini_catalog(codex_home), ModelOrigin::Provider),
    };
    Arc::new(StaticModelsManager::new(
        /*auth_manager*/ None, catalog, origin,
    ))
}

/// Gemini models shaped by the bundled Codex metadata (prompts, tools, truncation).
fn gemini_catalog(codex_home: Option<&Path>) -> ModelsResponse {
    let bundled = codex_models_manager::bundled_models_response().unwrap_or_default();
    let Some(template) = bundled.models.first().cloned() else {
        return ModelsResponse::default();
    };
    let mut discovered = codex_home
        .map(codex_google_auth::load_model_cache)
        .unwrap_or_default();
    if discovered.is_empty() {
        discovered = FALLBACK_MODELS
            .iter()
            .map(|(id, name)| GeminiModel {
                id: (*id).to_string(),
                display_name: (*name).to_string(),
                description: None,
                input_token_limit: None,
                thinking: true,
            })
            .collect();
    }
    let count = discovered.len() as i32;
    ModelsResponse {
        models: discovered
            .into_iter()
            .enumerate()
            .map(|(index, model)| gemini_model_info(&template, model, count - index as i32))
            .collect(),
    }
}

fn gemini_model_info(template: &ModelInfo, model: GeminiModel, priority: i32) -> ModelInfo {
    let mut info = template.clone();
    let context_window = model.input_token_limit.unwrap_or(DEFAULT_CONTEXT_WINDOW);
    info.slug = model.id;
    info.display_name = model.display_name;
    info.description = model.description;
    info.priority = priority;
    info.context_window = Some(context_window);
    info.max_context_window = Some(context_window);
    info.auto_compact_token_limit = None;
    info.upgrade = None;
    info.availability_nux = None;
    info.service_tiers = Vec::new();
    info.additional_speed_tiers = Vec::new();
    info.default_service_tier = None;
    info.available_access_programs = None;
    info.auto_review_model_override = None;
    info.model_specialty = None;
    info.comp_hash = None;
    // Gemini takes plain function declarations only: no Responses Lite, custom
    // (freeform) tools, hosted web search, or deferred tool search.
    info.use_responses_lite = false;
    info.tool_mode = Some(ToolMode::Direct);
    info.apply_patch_tool_type = None;
    info.supports_search_tool = false;
    info.web_search_provider = None;
    info.supports_image_detail_original = false;
    if !model.thinking {
        info.supported_reasoning_levels = Vec::new();
        info.default_reasoning_level = None;
    }
    info
}
