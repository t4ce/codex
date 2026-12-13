//! Gemini model discovery. Listing models also validates a credential.

use std::path::Path;

use codex_transport::api::AuthProvider;
use codex_transport::http::HttpClient;
use serde::Deserialize;
use serde::Serialize;

use crate::GEMINI_API_BASE_URL;
use crate::GoogleAuthProvider;
use crate::store::google_dir;

const MODEL_CACHE_FILE: &str = "models.json";
/// Model families that cannot drive a coding agent.
const EXCLUDED_MODEL_MARKERS: &[&str] = &[
    "embedding",
    "tts",
    "image",
    "live",
    "audio",
    "aqa",
    "robotics",
    "computer-use",
];

/// A Gemini model usable for `generateContent`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeminiModel {
    /// Model ID without the `models/` prefix, for example `gemini-2.5-pro`.
    pub id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_token_limit: Option<i64>,
    #[serde(default)]
    pub thinking: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListModelsResponse {
    #[serde(default)]
    models: Vec<ApiModel>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiModel {
    name: String,
    display_name: Option<String>,
    description: Option<String>,
    input_token_limit: Option<i64>,
    #[serde(default)]
    supported_generation_methods: Vec<String>,
    /// Missing on some models; Gemini 2.5 and later think by default.
    thinking: Option<bool>,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    error: Option<ApiErrorDetail>,
}

#[derive(Deserialize)]
struct ApiErrorDetail {
    message: Option<String>,
    status: Option<String>,
}

/// Lists the chat-capable Gemini models visible to the credential.
pub async fn list_models(auth: &GoogleAuthProvider) -> Result<Vec<GeminiModel>, String> {
    let http: HttpClient = codex_login::default_client::create_client();
    let mut models = Vec::new();
    let mut page_token: Option<String> = None;
    for _ in 0..10 {
        let mut url = format!("{GEMINI_API_BASE_URL}/models?pageSize=1000");
        if let Some(token) = page_token.as_deref() {
            url.push_str("&pageToken=");
            url.push_str(
                &url::form_urlencoded::byte_serialize(token.as_bytes()).collect::<String>(),
            );
        }
        let headers = auth
            .apply_auth_headers(http::HeaderMap::new())
            .await
            .map_err(|err| format!("Google credential is not usable: {err}"))?;
        let response = http
            .get(url)
            .headers(headers)
            .send()
            .await
            .map_err(|err| format!("Could not reach the Gemini API: {err}"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|err| format!("Could not read the Gemini API reply: {err}"))?;
        if !status.is_success() {
            let detail = serde_json::from_str::<ApiErrorBody>(&body)
                .ok()
                .and_then(|body| body.error)
                .and_then(|error| match (error.status, error.message) {
                    (Some(code), Some(message)) => Some(format!("{code}: {message}")),
                    (code, message) => message.or(code),
                })
                .unwrap_or_else(|| status.to_string());
            return Err(format!(
                "The Gemini API rejected the credential ({detail})."
            ));
        }
        let page: ListModelsResponse = serde_json::from_str(&body)
            .map_err(|err| format!("Unexpected Gemini API reply: {err}"))?;
        models.extend(page.models.into_iter().filter_map(usable_model));
        match page.next_page_token.filter(|token| !token.is_empty()) {
            Some(token) => page_token = Some(token),
            None => break,
        }
    }
    models.sort_by_key(|model| std::cmp::Reverse(model_rank(model)));
    models.dedup_by(|left, right| left.id == right.id);
    Ok(models)
}

fn usable_model(model: ApiModel) -> Option<GeminiModel> {
    let id = model
        .name
        .strip_prefix("models/")
        .unwrap_or(&model.name)
        .to_owned();
    let supported = model
        .supported_generation_methods
        .iter()
        .any(|method| method == "generateContent");
    if !supported
        || !id.starts_with("gemini-")
        || EXCLUDED_MODEL_MARKERS
            .iter()
            .any(|marker| id.contains(marker))
    {
        return None;
    }
    Some(GeminiModel {
        display_name: model.display_name.unwrap_or_else(|| id.clone()),
        id,
        description: model.description,
        input_token_limit: model.input_token_limit,
        thinking: model.thinking.unwrap_or(true),
    })
}

/// Higher is better: newer generation, then Pro over Flash over Lite, then stable over
/// preview/experimental, then aliases over dated snapshots.
fn model_rank(model: &GeminiModel) -> (u32, u32, u32, u32, u8, u8) {
    let id = model.id.as_str();
    let version = id.strip_prefix("gemini-").unwrap_or(id);
    let mut numbers = version
        .split(|c: char| !c.is_ascii_digit())
        .take(2)
        .map(|part| part.parse::<u32>().unwrap_or(0));
    let major = numbers.next().unwrap_or(0);
    let minor = if version.chars().nth(major.to_string().len()) == Some('.') {
        numbers.next().unwrap_or(0)
    } else {
        0
    };
    let tier = if id.contains("lite") {
        1
    } else if id.contains("pro") {
        3
    } else if id.contains("flash") {
        2
    } else {
        0
    };
    let stable = u32::from(!(id.contains("preview") || id.contains("exp")));
    let alias = u8::from(
        !id.split('-')
            .any(|part| part.len() >= 3 && part.chars().all(|c| c.is_ascii_digit())),
    );
    let latest = u8::from(id.ends_with("-latest"));
    (major, minor, tier, stable, alias, latest)
}

/// The model Codex selects after a Google sign-in.
pub fn pick_default_model(models: &[GeminiModel]) -> Option<&GeminiModel> {
    models.iter().max_by_key(|model| model_rank(model))
}

pub fn save_model_cache(codex_home: &Path, models: &[GeminiModel]) -> std::io::Result<()> {
    let dir = google_dir(codex_home);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join(MODEL_CACHE_FILE),
        serde_json::to_vec_pretty(models)?,
    )
}

pub fn load_model_cache(codex_home: &Path) -> Vec<GeminiModel> {
    std::fs::read(google_dir(codex_home).join(MODEL_CACHE_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn model(id: &str) -> GeminiModel {
        GeminiModel {
            id: id.into(),
            display_name: id.into(),
            description: None,
            input_token_limit: None,
            thinking: true,
        }
    }

    #[test]
    fn prefers_newest_pro_model() {
        let models = vec![
            model("gemini-2.5-flash"),
            model("gemini-2.5-pro"),
            model("gemini-3-pro-preview"),
            model("gemini-3-flash-preview"),
            model("gemini-2.5-flash-lite"),
        ];
        assert_eq!(
            pick_default_model(&models).map(|model| model.id.as_str()),
            Some("gemini-3-pro-preview")
        );
    }

    #[test]
    fn filters_non_chat_models() {
        let api = |name: &str, methods: &[&str]| ApiModel {
            name: name.into(),
            display_name: None,
            description: None,
            input_token_limit: None,
            supported_generation_methods: methods.iter().map(|m| (*m).to_string()).collect(),
            thinking: None,
        };
        assert!(usable_model(api("models/gemini-2.5-pro", &["generateContent"])).is_some());
        assert!(usable_model(api("models/gemini-embedding-001", &["embedContent"])).is_none());
        assert!(
            usable_model(api(
                "models/gemini-2.5-flash-preview-tts",
                &["generateContent"]
            ))
            .is_none()
        );
    }
}
