//! Responses API request -> Gemini `generateContent` body.
//!
//! The conversion reads the serialized Responses request instead of Codex's Rust
//! item types, so new upstream fields or item kinds do not break it: unknown items
//! are skipped.

use std::collections::HashMap;
use std::collections::HashSet;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::api::common::ResponsesApiRequest;
use crate::api::error::ApiError;

/// Prefix of a thought signature stored in a Codex item's `encrypted_content`.
pub(super) const SIGNATURE_PREFIX: &str = "gemini-thought-signature:v1:";
/// Documented stand-in for function calls whose signature was lost (for example,
/// history from another session). See Gemini's thought-signature FAQ.
const SKIP_THOUGHT_SIGNATURE_VALIDATOR: &str = "skip_thought_signature_validator";
/// Prefix of call IDs that Codex made up because Gemini sent none.
pub(super) const SYNTHETIC_CALL_PREFIX: &str = "gemini_call_";
const MAX_FUNCTION_NAME_LEN: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolKind {
    Function,
    /// A Codex freeform tool, exposed to Gemini as a function with one `input` string.
    Custom,
}

#[derive(Clone, Debug)]
pub(super) struct ToolRoute {
    pub name: String,
    pub namespace: Option<String>,
    pub kind: ToolKind,
}

/// Maps the function names sent to Gemini back to Codex tools.
#[derive(Clone, Debug, Default)]
pub(super) struct ToolNames {
    by_wire: HashMap<String, ToolRoute>,
    by_codex: HashMap<(Option<String>, String), String>,
}

impl ToolNames {
    pub(super) fn route(&self, wire_name: &str) -> ToolRoute {
        self.by_wire
            .get(wire_name)
            .cloned()
            .unwrap_or_else(|| ToolRoute {
                name: wire_name.to_string(),
                namespace: None,
                kind: ToolKind::Function,
            })
    }

    fn wire_name(&self, namespace: Option<&str>, name: &str) -> String {
        self.by_codex
            .get(&(namespace.map(str::to_owned), name.to_owned()))
            .cloned()
            .unwrap_or_else(|| sanitize_name(&joined_name(namespace, name)))
    }

    fn register(&mut self, namespace: Option<&str>, name: &str, kind: ToolKind) -> Option<String> {
        let key = (namespace.map(str::to_owned), name.to_owned());
        if self.by_codex.contains_key(&key) {
            return None;
        }
        let base = sanitize_name(&joined_name(namespace, name));
        let mut wire = base.clone();
        let mut suffix = 2;
        while self.by_wire.contains_key(&wire) {
            let tail = format!("_{suffix}");
            let keep = MAX_FUNCTION_NAME_LEN
                .saturating_sub(tail.len())
                .min(base.len());
            wire = format!("{}{tail}", &base[..keep]);
            suffix += 1;
        }
        self.by_wire.insert(
            wire.clone(),
            ToolRoute {
                name: name.to_owned(),
                namespace: namespace.map(str::to_owned),
                kind,
            },
        );
        self.by_codex.insert(key, wire.clone());
        Some(wire)
    }
}

pub(super) struct ConvertedRequest {
    pub body: Value,
    pub tools: ToolNames,
}

pub(super) fn convert(request: &ResponsesApiRequest) -> Result<ConvertedRequest, ApiError> {
    let value = serde_json::to_value(request)
        .map_err(|e| ApiError::Stream(format!("failed to encode Gemini request: {e}")))?;
    let model = request.model.as_str();
    let input = value
        .get("input")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut tools = ToolNames::default();
    let mut declarations = Vec::new();
    if let Some(list) = value.get("tools").and_then(Value::as_array) {
        for tool in list {
            add_tool(tool, None, &mut tools, &mut declarations);
        }
    }
    for item in &input {
        if item_type(item) == "additional_tools"
            && let Some(list) = item.get("tools").and_then(Value::as_array)
        {
            for tool in list {
                add_tool(tool, None, &mut tools, &mut declarations);
            }
        }
    }

    let mut builder = ContentsBuilder::new(&tools);
    for item in &input {
        builder.push_item(item);
    }
    let (system, mut contents) = builder.finish();
    if takes_thinking_level(model) {
        add_missing_call_signatures(&mut contents);
    }

    let mut body = Map::new();
    body.insert("contents".into(), Value::Array(contents));
    if !system.is_empty() {
        body.insert(
            "systemInstruction".into(),
            json!({ "parts": [{ "text": system.join("\n\n") }] }),
        );
    }
    if !declarations.is_empty() {
        body.insert(
            "tools".into(),
            json!([{ "functionDeclarations": declarations }]),
        );
        let mode = match value.get("tool_choice").and_then(Value::as_str) {
            Some("none") => "NONE",
            Some("required") => "ANY",
            _ => "AUTO",
        };
        body.insert(
            "toolConfig".into(),
            json!({ "functionCallingConfig": { "mode": mode } }),
        );
    }
    if let Some(thinking) = thinking_config(model, value.get("reasoning")) {
        body.insert(
            "generationConfig".into(),
            json!({ "thinkingConfig": thinking }),
        );
    }
    Ok(ConvertedRequest {
        body: Value::Object(body),
        tools,
    })
}

fn item_type(item: &Value) -> &str {
    item.get("type").and_then(Value::as_str).unwrap_or_default()
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn add_tool(
    tool: &Value,
    namespace: Option<&str>,
    names: &mut ToolNames,
    declarations: &mut Vec<Value>,
) {
    match item_type(tool) {
        "function" => {
            let Some(name) = str_field(tool, "name") else {
                return;
            };
            let Some(wire) = names.register(namespace, name, ToolKind::Function) else {
                return;
            };
            let mut declaration = Map::new();
            declaration.insert("name".into(), Value::String(wire));
            declaration.insert(
                "description".into(),
                Value::String(
                    str_field(tool, "description")
                        .unwrap_or_default()
                        .to_owned(),
                ),
            );
            if let Some(parameters) = tool.get("parameters").filter(|p| !p.is_null()) {
                declaration.insert("parametersJsonSchema".into(), parameters.clone());
            }
            declarations.push(Value::Object(declaration));
        }
        "custom" => {
            let Some(name) = str_field(tool, "name") else {
                return;
            };
            let Some(wire) = names.register(namespace, name, ToolKind::Custom) else {
                return;
            };
            let mut description = str_field(tool, "description")
                .unwrap_or_default()
                .to_owned();
            if let Some(definition) = tool
                .get("format")
                .and_then(|format| str_field(format, "definition"))
                .filter(|definition| !definition.is_empty())
            {
                description.push_str("\n\nThe `input` argument must follow this grammar:\n");
                description.push_str(definition);
            }
            declarations.push(json!({
                "name": wire,
                "description": description,
                "parametersJsonSchema": {
                    "type": "object",
                    "properties": {
                        "input": {
                            "type": "string",
                            "description": "The complete raw input for this tool."
                        }
                    },
                    "required": ["input"]
                }
            }));
        }
        "namespace" => {
            let Some(namespace) = str_field(tool, "name") else {
                return;
            };
            if let Some(list) = tool.get("tools").and_then(Value::as_array) {
                for nested in list {
                    add_tool(nested, Some(namespace), names, declarations);
                }
            }
        }
        // Hosted tools (web search, image generation, tool search, local shell)
        // have no Gemini equivalent in this adapter.
        _ => {}
    }
}

fn joined_name(namespace: Option<&str>, name: &str) -> String {
    match namespace {
        None => name.to_owned(),
        Some(namespace) if namespace.ends_with('_') || name.starts_with('_') => {
            format!("{namespace}{name}")
        }
        Some(namespace) => format!("{namespace}__{name}"),
    }
}

/// Gemini function names: letters, digits, `_`, `.`, `-`; start with a letter or `_`; 64 max.
fn sanitize_name(name: &str) -> String {
    let mut sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if !sanitized
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        sanitized.insert(0, '_');
    }
    sanitized.truncate(MAX_FUNCTION_NAME_LEN);
    sanitized
}

struct ContentsBuilder<'a> {
    tools: &'a ToolNames,
    system: Vec<String>,
    contents: Vec<Value>,
    conversation_started: bool,
    pending_signature: Option<String>,
    /// Wire function name for each call ID seen so far.
    call_names: HashMap<String, String>,
    /// Call IDs that came from Gemini and may be echoed back.
    gemini_call_ids: HashSet<String>,
}

impl<'a> ContentsBuilder<'a> {
    fn new(tools: &'a ToolNames) -> Self {
        Self {
            tools,
            system: Vec::new(),
            contents: Vec::new(),
            conversation_started: false,
            pending_signature: None,
            call_names: HashMap::new(),
            gemini_call_ids: HashSet::new(),
        }
    }

    fn finish(self) -> (Vec<String>, Vec<Value>) {
        (self.system, self.contents)
    }

    fn push_part(&mut self, role: &str, part: Value) {
        if let Some(last) = self.contents.last_mut()
            && last.get("role").and_then(Value::as_str) == Some(role)
            && let Some(parts) = last.get_mut("parts").and_then(Value::as_array_mut)
        {
            parts.push(part);
            return;
        }
        self.contents.push(json!({ "role": role, "parts": [part] }));
    }

    fn push_item(&mut self, item: &Value) {
        match item_type(item) {
            "message" => self.push_message(item),
            "reasoning" => {
                if let Some(signature) = signature_from(item) {
                    self.pending_signature = Some(signature);
                }
            }
            "function_call" => {
                let name = str_field(item, "name").unwrap_or_default();
                let namespace = str_field(item, "namespace");
                let wire = self.tools.wire_name(namespace, name);
                let args = str_field(item, "arguments")
                    .map(|arguments| match serde_json::from_str::<Value>(arguments) {
                        Ok(Value::Object(object)) => Value::Object(object),
                        Ok(Value::Null) | Err(_) if arguments.trim().is_empty() => json!({}),
                        Ok(other) => json!({ "value": other }),
                        Err(_) => json!({ "raw_arguments": arguments }),
                    })
                    .unwrap_or_else(|| json!({}));
                self.push_call(item, wire, args);
            }
            "custom_tool_call" => {
                let name = str_field(item, "name").unwrap_or_default();
                let namespace = str_field(item, "namespace");
                let wire = self.tools.wire_name(namespace, name);
                let input = str_field(item, "input").unwrap_or_default();
                self.push_call(item, wire, json!({ "input": input }));
            }
            "function_call_output" | "custom_tool_call_output" => self.push_call_output(item),
            _ => {}
        }
    }

    fn push_message(&mut self, item: &Value) {
        let role = str_field(item, "role").unwrap_or("user");
        let content = item.get("content").and_then(Value::as_array);
        match role {
            "system" | "developer" => {
                let text = content
                    .map(Vec::as_slice)
                    .map(joined_text)
                    .unwrap_or_default();
                if text.is_empty() {
                    return;
                }
                if self.conversation_started {
                    self.push_part("user", json!({ "text": text }));
                } else {
                    self.system.push(text);
                }
            }
            "assistant" => {
                self.conversation_started = true;
                for entry in content.into_iter().flatten() {
                    if let Some(text) = str_field(entry, "text").filter(|text| !text.is_empty()) {
                        let mut part = json!({ "text": text });
                        if let Some(signature) = self.pending_signature.take() {
                            part["thoughtSignature"] = Value::String(signature);
                        }
                        self.push_part("model", part);
                    }
                }
            }
            _ => {
                self.conversation_started = true;
                for entry in content.into_iter().flatten() {
                    if let Some(part) = user_part(entry) {
                        self.push_part("user", part);
                    }
                }
            }
        }
    }

    fn push_call(&mut self, item: &Value, wire: String, args: Value) {
        self.conversation_started = true;
        let call_id = str_field(item, "call_id").unwrap_or_default().to_owned();
        let mut function_call = json!({ "name": wire, "args": args });
        if !call_id.is_empty() && !call_id.starts_with(SYNTHETIC_CALL_PREFIX) {
            function_call["id"] = Value::String(call_id.clone());
            self.gemini_call_ids.insert(call_id.clone());
        }
        let mut part = json!({ "functionCall": function_call });
        if let Some(signature) = signature_from(item).or_else(|| self.pending_signature.take()) {
            part["thoughtSignature"] = Value::String(signature);
        }
        self.call_names.insert(call_id, wire);
        self.push_part("model", part);
    }

    fn push_call_output(&mut self, item: &Value) {
        self.conversation_started = true;
        let call_id = str_field(item, "call_id").unwrap_or_default();
        let wire = self.call_names.get(call_id).cloned().unwrap_or_else(|| {
            let name = str_field(item, "name").unwrap_or("tool");
            self.tools.wire_name(str_field(item, "namespace"), name)
        });
        let (text, images) = match item.get("output") {
            Some(Value::String(text)) => (text.clone(), Vec::new()),
            Some(Value::Array(items)) => {
                let images = items.iter().filter_map(image_part).collect();
                (joined_text(items), images)
            }
            Some(Value::Object(object)) => match object.get("content") {
                Some(Value::String(text)) => (text.clone(), Vec::new()),
                _ => (Value::Object(object.clone()).to_string(), Vec::new()),
            },
            _ => (String::new(), Vec::new()),
        };
        let mut function_response = json!({
            "name": wire,
            "response": { "output": text }
        });
        if self.gemini_call_ids.contains(call_id) {
            function_response["id"] = Value::String(call_id.to_owned());
        }
        self.push_part("user", json!({ "functionResponse": function_response }));
        for image in images {
            self.push_part("user", image);
        }
    }
}

fn signature_from(item: &Value) -> Option<String> {
    str_field(item, "encrypted_content")
        .and_then(|content| content.strip_prefix(SIGNATURE_PREFIX))
        .filter(|signature| !signature.is_empty())
        .map(str::to_owned)
}

fn joined_text(items: &[Value]) -> String {
    items
        .iter()
        .filter_map(|entry| match item_type(entry) {
            "input_text" | "output_text" | "text" | "summary_text" => str_field(entry, "text"),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn user_part(entry: &Value) -> Option<Value> {
    match item_type(entry) {
        "input_text" | "output_text" | "text" => str_field(entry, "text")
            .filter(|text| !text.is_empty())
            .map(|text| json!({ "text": text })),
        "input_image" => image_part(entry).or_else(|| {
            Some(json!({ "text": "[An image was attached but cannot be sent to Gemini.]" }))
        }),
        _ => None,
    }
}

/// `data:` image URLs become inline data; remote URLs cannot be fetched by Gemini.
fn image_part(entry: &Value) -> Option<Value> {
    if item_type(entry) != "input_image" {
        return None;
    }
    let url = str_field(entry, "image_url")?;
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    Some(json!({ "inlineData": { "mimeType": mime, "data": data } }))
}

/// Gemini 3 validates a signature on the first function call of each model turn.
fn add_missing_call_signatures(contents: &mut [Value]) {
    for content in contents {
        if content.get("role").and_then(Value::as_str) != Some("model") {
            continue;
        }
        let Some(parts) = content.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        if let Some(first_call) = parts
            .iter_mut()
            .find(|part| part.get("functionCall").is_some())
            && first_call.get("thoughtSignature").is_none()
        {
            first_call["thoughtSignature"] =
                Value::String(SKIP_THOUGHT_SIGNATURE_VALIDATOR.to_owned());
        }
    }
}

/// Generation right after `gemini-`, for example 3 for `gemini-3-pro-preview`.
fn gemini_generation(model: &str) -> Option<u32> {
    let start = model.find("gemini-")? + "gemini-".len();
    let digits: String = model[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Gemini 3 and later take `thinkingLevel`; Gemini 2.5 takes `thinkingBudget`.
fn takes_thinking_level(model: &str) -> bool {
    gemini_generation(model).is_some_and(|generation| generation >= 3)
}

fn thinking_config(model: &str, reasoning: Option<&Value>) -> Option<Value> {
    let reasoning = reasoning.filter(|reasoning| !reasoning.is_null())?;
    let effort = str_field(reasoning, "effort");
    let include_thoughts = str_field(reasoning, "summary") != Some("none");
    let mut config = Map::new();
    if takes_thinking_level(model) {
        let level = match effort {
            Some("none" | "minimal" | "low") => Some("LOW"),
            Some(_) => Some("HIGH"),
            None => None,
        };
        if let Some(level) = level {
            config.insert("thinkingLevel".into(), Value::String(level.into()));
        }
    } else {
        let budget = match effort {
            Some("none" | "minimal") => Some(512),
            Some("low") => Some(1024),
            Some("medium") => Some(8192),
            Some("high") => Some(24576),
            Some(_) => Some(32768),
            None => None,
        };
        if let Some(budget) = budget {
            config.insert("thinkingBudget".into(), json!(budget));
        }
    }
    if include_thoughts {
        config.insert("includeThoughts".into(), Value::Bool(true));
    }
    (!config.is_empty()).then_some(Value::Object(config))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn namespaced_tools_round_trip_through_wire_names() {
        let mut names = ToolNames::default();
        let mut declarations = Vec::new();
        add_tool(
            &json!({
                "type": "namespace",
                "name": "mcp__github",
                "description": "",
                "tools": [{"type": "function", "name": "create issue", "description": "d", "strict": false, "parameters": {"type": "object"}}]
            }),
            None,
            &mut names,
            &mut declarations,
        );
        assert_eq!(declarations[0]["name"], json!("mcp__github__create_issue"));
        let route = names.route("mcp__github__create_issue");
        assert_eq!(route.name, "create issue");
        assert_eq!(route.namespace.as_deref(), Some("mcp__github"));
    }

    #[test]
    fn history_maps_to_alternating_contents() {
        let tools = ToolNames::default();
        let mut builder = ContentsBuilder::new(&tools);
        for item in [
            json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "be brief"}]}),
            json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "list files"}]}),
            json!({"type": "reasoning", "summary": [], "encrypted_content": format!("{SIGNATURE_PREFIX}sig")}),
            json!({"type": "function_call", "name": "shell", "arguments": "{\"command\":[\"ls\"]}", "call_id": "gemini_call_1"}),
            json!({"type": "function_call_output", "call_id": "gemini_call_1", "output": "a.txt"}),
        ] {
            builder.push_item(&item);
        }
        let (system, contents) = builder.finish();
        assert_eq!(system, vec!["be brief".to_string()]);
        assert_eq!(
            contents,
            vec![
                json!({"role": "user", "parts": [{"text": "list files"}]}),
                json!({"role": "model", "parts": [{"functionCall": {"name": "shell", "args": {"command": ["ls"]}}, "thoughtSignature": "sig"}]}),
                json!({"role": "user", "parts": [{"functionResponse": {"name": "shell", "response": {"output": "a.txt"}}}]}),
            ]
        );
    }

    #[test]
    fn thinking_matches_model_generation() {
        let reasoning = json!({"effort": "medium", "summary": "auto"});
        assert_eq!(
            thinking_config("gemini-3-pro-preview", Some(&reasoning)),
            Some(json!({"thinkingLevel": "HIGH", "includeThoughts": true}))
        );
        assert_eq!(
            thinking_config("gemini-2.5-flash", Some(&reasoning)),
            Some(json!({"thinkingBudget": 8192, "includeThoughts": true}))
        );
    }

    #[test]
    fn gemini_3_gets_stand_in_signature() {
        let mut contents =
            vec![json!({"role": "model", "parts": [{"functionCall": {"name": "a", "args": {}}}]})];
        add_missing_call_signatures(&mut contents);
        assert_eq!(
            contents[0]["parts"][0]["thoughtSignature"],
            json!(SKIP_THOUGHT_SIGNATURE_VALIDATOR)
        );
    }
}
