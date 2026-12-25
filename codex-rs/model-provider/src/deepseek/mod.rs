//! TRUEOS: built-in DeepSeek model metadata (`deepseek` feature).
//!
//! DeepSeek's Responses API supports direct function tools and Codex's freeform
//! `apply_patch` tool. The first-stage catalog seeds the two current API models so
//! the normal Codex harness can start without a handwritten `models.json`.

use codex_models_manager::bundled_models_response;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::openai_models::ApplyPatchToolType;
use codex_protocol::openai_models::InputModality;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::openai_models::ReasoningEffortPreset;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::openai_models::WebSearchToolType;

const CONTEXT_WINDOW: i64 = 1_048_576;

pub(crate) fn models() -> ModelsResponse {
    let bundled = bundled_models_response().unwrap_or_default();
    let Some(template) = bundled.models.first() else {
        return ModelsResponse::default();
    };

    ModelsResponse {
        models: vec![
            model_info(
                template,
                codex_model_provider_info::DEEPSEEK_FLASH_MODEL,
                "DeepSeek-Flash",
                "Latest frontier agentic coding model with image input.",
                /*priority*/ 1,
                vec![InputModality::Text, InputModality::Image],
                /*supports_image_detail_original*/ true,
            ),
            model_info(
                template,
                codex_model_provider_info::DEEPSEEK_PRO_MODEL,
                "DeepSeek-V4-Pro",
                "Most capable frontier agentic coding model.",
                /*priority*/ 2,
                vec![InputModality::Text],
                /*supports_image_detail_original*/ false,
            ),
        ],
    }
}

fn model_info(
    template: &ModelInfo,
    slug: &str,
    display_name: &str,
    description: &str,
    priority: i32,
    input_modalities: Vec<InputModality>,
    supports_image_detail_original: bool,
) -> ModelInfo {
    let mut info = template.clone();
    info.slug = slug.to_string();
    info.display_name = display_name.to_string();
    info.description = Some(description.to_string());
    info.priority = priority;
    info.default_reasoning_level = Some(ReasoningEffort::High);
    info.supported_reasoning_levels = vec![
        ReasoningEffortPreset {
            effort: ReasoningEffort::Low,
            description: "Fast responses with lighter reasoning".to_string(),
        },
        ReasoningEffortPreset {
            effort: ReasoningEffort::High,
            description: "Extra high reasoning depth for complex problems".to_string(),
        },
        ReasoningEffortPreset {
            effort: ReasoningEffort::Max,
            description: "Maximum reasoning depth for the hardest problems".to_string(),
        },
    ];
    info.context_window = Some(CONTEXT_WINDOW);
    info.max_context_window = Some(CONTEXT_WINDOW);
    info.auto_compact_token_limit = None;
    info.comp_hash = None;
    info.input_modalities = input_modalities;
    info.supports_image_detail_original = supports_image_detail_original;
    info.supports_reasoning_summary_parameter = false;
    info.default_reasoning_summary = ReasoningSummary::None;
    info.apply_patch_tool_type = Some(ApplyPatchToolType::Freeform);
    info.web_search_tool_type = WebSearchToolType::Text;
    info.use_responses_lite = false;
    info.supports_reasoning_effort_updates = false;
    info.supports_search_tool = false;
    info.supports_experimental_context = false;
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
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_exposes_current_deepseek_models() {
        let models = models();
        let slugs: Vec<_> = models
            .models
            .iter()
            .map(|model| model.slug.as_str())
            .collect();

        assert_eq!(
            slugs,
            [
                codex_model_provider_info::DEEPSEEK_FLASH_MODEL,
                codex_model_provider_info::DEEPSEEK_PRO_MODEL
            ]
        );
    }

    #[test]
    fn catalog_uses_direct_tools_and_deepseek_responses_limits() {
        let models = models();
        let flash = &models.models[0];
        let pro = &models.models[1];

        for model in [flash, pro] {
            assert_eq!(model.context_window, Some(CONTEXT_WINDOW));
            assert_eq!(model.max_context_window, Some(CONTEXT_WINDOW));
            assert_eq!(model.default_reasoning_level, Some(ReasoningEffort::High));
            assert_eq!(model.tool_mode, Some(ToolMode::Direct));
            assert_eq!(
                model.apply_patch_tool_type,
                Some(ApplyPatchToolType::Freeform)
            );
            assert!(!model.use_responses_lite);
            assert!(!model.supports_reasoning_summary_parameter);
        }
        assert_eq!(
            flash.input_modalities,
            [InputModality::Text, InputModality::Image]
        );
        assert_eq!(pro.input_modalities, [InputModality::Text]);
        assert!(flash.supports_image_detail_original);
        assert!(!pro.supports_image_detail_original);
    }
}
