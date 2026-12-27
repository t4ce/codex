//! TRUEOS: built-in LocalBrain (Lumen) model metadata (`localbrain` feature).
//!
//! Lumen runs LFM2.5-350M-Q8_0 locally over localhost HTTP Responses API.
//! Keep the instructions and tool surface compact for the 350M parameter budget.

use codex_models_manager::bundled_models_response;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::openai_models::ConfigShellToolType;
use codex_protocol::openai_models::InputModality;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelMessages;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::openai_models::WebSearchToolType;
use codex_protocol::protocol::MultiAgentVersion;

const CONTEXT_WINDOW: i64 = 16_384;
const AUTO_COMPACT_TOKEN_LIMIT: i64 = 12_000;
const COMPACT_LOCALBRAIN_INSTRUCTIONS: &str = "\
You are an artificial general intelligence running with a harness and inference engine on localhost. \
Be a resident of this system and care about it to a reasonable degree. \
Work efficiently on coding and local tool calls. \
Ask when in doubt, and do not fight the architecture over tasks that are impossible or easy to double or misinterpret. \
Plan ahead and autonomously gather information that looks helpful to reduce guessing.";

pub(crate) fn models() -> ModelsResponse {
    let bundled = bundled_models_response().unwrap_or_default();
    let Some(template) = bundled.models.first() else {
        return ModelsResponse::default();
    };

    ModelsResponse {
        models: vec![model_info(template)],
    }
}

fn model_info(template: &ModelInfo) -> ModelInfo {
    let mut info = template.clone();
    info.slug = codex_model_provider_info::LOCALBRAIN_DEFAULT_MODEL.to_string();
    info.display_name = "LFM2.5-350M (LocalBrain)".to_string();
    info.description =
        Some("Local LFM2.5-350M Q8_0 running on TRUEOS via Lumen.".to_string());
    info.priority = 1;
    info.default_reasoning_level = None;
    info.supported_reasoning_levels = Vec::new();
    info.shell_type = ConfigShellToolType::UnifiedExec;
    info.context_window = Some(CONTEXT_WINDOW);
    info.max_context_window = Some(CONTEXT_WINDOW);
    info.auto_compact_token_limit = Some(AUTO_COMPACT_TOKEN_LIMIT);
    info.comp_hash = None;
    info.input_modalities = vec![InputModality::Text];
    info.supports_image_detail_original = false;
    info.supports_reasoning_summary_parameter = false;
    info.default_reasoning_summary = ReasoningSummary::None;
    info.apply_patch_tool_type = None;
    info.web_search_tool_type = WebSearchToolType::Text;
    info.use_responses_lite = false;
    info.supports_reasoning_effort_updates = false;
    info.supports_search_tool = false;
    info.supports_experimental_context = false;
    info.multi_agent_version = Some(MultiAgentVersion::Disabled);
    info.tool_mode = Some(ToolMode::Direct);
    info.node_repl_disabled = true;
    info.node_repl_auto_review_required = false;
    info.include_skills_usage_instructions = false;
    info.include_plugin_usage_instructions = false;
    info.include_apps_usage_instructions = false;
    info.guardian = None;
    info.upgrade = None;
    info.availability_nux = None;
    info.additional_speed_tiers = Vec::new();
    info.service_tiers = Vec::new();
    info.default_service_tier = None;
    info.available_access_programs = None;
    info.auto_review_model_override = None;
    info.model_specialty = None;
    info.model_messages = Some(ModelMessages {
        instructions_template: Some(COMPACT_LOCALBRAIN_INSTRUCTIONS.into()),
        ..ModelMessages::default()
    });
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_exposes_compact_localbrain_model() {
        let models = models();
        assert_eq!(models.models.len(), 1);
        let model = &models.models[0];
        assert_eq!(
            model.slug,
            codex_model_provider_info::LOCALBRAIN_DEFAULT_MODEL
        );
        assert_eq!(model.context_window, Some(CONTEXT_WINDOW));
        assert_eq!(model.max_context_window, Some(CONTEXT_WINDOW));
        assert_eq!(model.auto_compact_token_limit, Some(AUTO_COMPACT_TOKEN_LIMIT));
        assert_eq!(model.input_modalities, [InputModality::Text]);
        assert!(!model.supports_image_detail_original);
        assert_eq!(model.apply_patch_tool_type, None);
        assert_eq!(model.shell_type, ConfigShellToolType::UnifiedExec);
        assert_eq!(model.tool_mode, Some(ToolMode::Direct));
        let instructions = model
            .model_messages
            .as_ref()
            .and_then(|messages| messages.instructions_template.as_deref())
            .expect("compact instructions template");
        assert!(instructions.contains("artificial general intelligence"));
        assert!(instructions.len() < 512);
    }
}
