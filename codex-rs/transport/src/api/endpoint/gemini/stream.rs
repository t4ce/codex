//! Gemini `streamGenerateContent` SSE -> Codex response events.

use std::sync::Arc;
use std::time::Duration;

use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::TokenUsage;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio::time::timeout;
use tracing::debug;
use tracing::trace;

use super::request::SIGNATURE_PREFIX;
use super::request::SYNTHETIC_CALL_PREFIX;
use super::request::ToolKind;
use super::request::ToolNames;
use crate::api::common::ResponseEvent;
use crate::api::common::ResponseStream;
use crate::api::error::ApiError;
use crate::api::telemetry::SseTelemetry;
use crate::client::StreamResponse;

type EventSender = mpsc::Sender<Result<ResponseEvent, ApiError>>;

pub(super) fn spawn_gemini_stream(
    stream_response: StreamResponse,
    idle_timeout: Duration,
    telemetry: Option<Arc<dyn SseTelemetry>>,
    tools: ToolNames,
) -> ResponseStream {
    let (tx_event, rx_event) = mpsc::channel::<Result<ResponseEvent, ApiError>>(1600);
    tokio::spawn(async move {
        let mut state = StreamState::new(tools);
        if tx_event
            .send(Ok(ResponseEvent::Created {
                response_id: None,
                cyber_access_program: None,
            }))
            .await
            .is_err()
        {
            return;
        }
        let mut stream = stream_response.bytes.eventsource();
        loop {
            let start = Instant::now();
            let response = tokio::select! {
                biased;
                _ = tx_event.closed() => return,
                response = timeout(idle_timeout, stream.next()) => response,
            };
            if let Some(t) = telemetry.as_ref() {
                t.on_sse_poll(&response, start.elapsed());
            }
            let sse = match response {
                Ok(Some(Ok(sse))) => sse,
                Ok(Some(Err(error))) => {
                    debug!("Gemini SSE error: {error:#}");
                    let error = match error {
                        eventsource_stream::EventStreamError::Transport(
                            error @ crate::client::TransportError::Policy(_),
                        ) => ApiError::Transport(error),
                        error => ApiError::Stream(error.to_string()),
                    };
                    let _ = tx_event.send(Err(error)).await;
                    return;
                }
                Ok(None) => {
                    let result = state.finish(&tx_event).await;
                    if let Err(error) = result {
                        let _ = tx_event.send(Err(error)).await;
                    }
                    return;
                }
                Err(_) => {
                    let _ = tx_event
                        .send(Err(ApiError::Stream(
                            "idle timeout waiting for Gemini SSE".into(),
                        )))
                        .await;
                    return;
                }
            };
            trace!("Gemini SSE event: {}", sse.data);
            if sse.data.trim().is_empty() {
                continue;
            }
            let chunk: Value = match serde_json::from_str(&sse.data) {
                Ok(chunk) => chunk,
                Err(error) => {
                    debug!("failed to parse Gemini SSE chunk: {error}");
                    continue;
                }
            };
            if let Err(error) = state.handle_chunk(chunk, &tx_event).await {
                let _ = tx_event.send(Err(error)).await;
                return;
            }
        }
    });
    ResponseStream {
        routing_affinity: None,
        rx_event,
        upstream_request_id: None,
        interrupt: None,
    }
}

struct StreamState {
    tools: ToolNames,
    response_id: Option<String>,
    usage: Option<Value>,
    finish_reason: Option<String>,
    reasoning: Option<String>,
    text: Option<String>,
    /// Signature from a thought part, attached to the next function call.
    pending_signature: Option<String>,
    saw_call: bool,
    call_counter: u64,
}

impl StreamState {
    fn new(tools: ToolNames) -> Self {
        Self {
            tools,
            response_id: None,
            usage: None,
            finish_reason: None,
            reasoning: None,
            text: None,
            pending_signature: None,
            saw_call: false,
            call_counter: 0,
        }
    }

    async fn handle_chunk(&mut self, chunk: Value, tx: &EventSender) -> Result<(), ApiError> {
        if let Some(error) = chunk.get("error") {
            return Err(api_error_from_body(error));
        }
        if let Some(id) = chunk.get("responseId").and_then(Value::as_str) {
            self.response_id = Some(id.to_owned());
        }
        if let Some(usage) = chunk.get("usageMetadata") {
            self.usage = Some(usage.clone());
        }
        if let Some(reason) = chunk
            .get("promptFeedback")
            .and_then(|feedback| feedback.get("blockReason"))
            .and_then(Value::as_str)
        {
            return Err(ApiError::ContentPolicyViolation {
                message: format!("Gemini blocked the prompt ({reason})."),
                status: None,
            });
        }
        let Some(candidate) = chunk
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|candidates| candidates.first())
        else {
            return Ok(());
        };
        let parts = candidate
            .get("content")
            .and_then(|content| content.get("parts"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for part in parts {
            self.handle_part(part, tx).await?;
        }
        if let Some(reason) = candidate.get("finishReason").and_then(Value::as_str) {
            self.finish_reason = Some(reason.to_owned());
        }
        Ok(())
    }

    async fn handle_part(&mut self, part: Value, tx: &EventSender) -> Result<(), ApiError> {
        let signature = part
            .get("thoughtSignature")
            .and_then(Value::as_str)
            .filter(|signature| !signature.is_empty())
            .map(str::to_owned);
        let is_thought = part.get("thought").and_then(Value::as_bool) == Some(true);
        if let Some(call) = part.get("functionCall") {
            self.close_reasoning(tx).await?;
            self.close_text(tx).await?;
            let signature = signature.or_else(|| self.pending_signature.take());
            let item = self.call_item(call, signature)?;
            self.saw_call = true;
            return send(tx, ResponseEvent::OutputItemDone(item)).await;
        }
        let text = part.get("text").and_then(Value::as_str).unwrap_or_default();
        if is_thought {
            if signature.is_some() {
                self.pending_signature = signature;
            }
            if text.is_empty() {
                return Ok(());
            }
            self.close_text(tx).await?;
            if self.reasoning.is_none() {
                self.reasoning = Some(String::new());
                send(
                    tx,
                    ResponseEvent::OutputItemAdded(reasoning_item("", None)?),
                )
                .await?;
                send(
                    tx,
                    ResponseEvent::ReasoningSummaryPartAdded { summary_index: 0 },
                )
                .await?;
            }
            if let Some(reasoning) = self.reasoning.as_mut() {
                reasoning.push_str(text);
            }
            return send(
                tx,
                ResponseEvent::ReasoningSummaryDelta {
                    delta: text.to_owned(),
                    summary_index: 0,
                },
            )
            .await;
        }
        if text.is_empty() {
            // A bare signature part keeps the signature for the next call.
            if signature.is_some() {
                self.pending_signature = signature;
            }
            return Ok(());
        }
        self.close_reasoning(tx).await?;
        if self.text.is_none() {
            self.text = Some(String::new());
            send(tx, ResponseEvent::OutputItemAdded(message_item("")?)).await?;
        }
        if let Some(buffer) = self.text.as_mut() {
            buffer.push_str(text);
        }
        send(tx, ResponseEvent::OutputTextDelta(text.to_owned())).await
    }

    fn call_item(
        &mut self,
        call: &Value,
        signature: Option<String>,
    ) -> Result<ResponseItem, ApiError> {
        let wire_name = call.get("name").and_then(Value::as_str).unwrap_or_default();
        let route = self.tools.route(wire_name);
        let args = call.get("args").cloned().unwrap_or_else(|| json!({}));
        let call_id = call
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                self.call_counter += 1;
                format!(
                    "{SYNTHETIC_CALL_PREFIX}{}_{}",
                    random_id(),
                    self.call_counter
                )
            });
        let encrypted_content = signature.map(|signature| format!("{SIGNATURE_PREFIX}{signature}"));
        let mut item = match route.kind {
            ToolKind::Function => json!({
                "type": "function_call",
                "name": route.name,
                "arguments": args.to_string(),
                "call_id": call_id,
            }),
            ToolKind::Custom => json!({
                "type": "custom_tool_call",
                "name": route.name,
                "input": args
                    .get("input")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| args.to_string()),
                "call_id": call_id,
            }),
        };
        if let Some(namespace) = route.namespace {
            item["namespace"] = Value::String(namespace);
        }
        if let Some(encrypted_content) = encrypted_content {
            item["encrypted_content"] = Value::String(encrypted_content);
        }
        parse_item(item)
    }

    async fn close_reasoning(&mut self, tx: &EventSender) -> Result<(), ApiError> {
        let Some(text) = self.reasoning.take() else {
            return Ok(());
        };
        send(
            tx,
            ResponseEvent::OutputItemDone(reasoning_item(&text, None)?),
        )
        .await
    }

    async fn close_text(&mut self, tx: &EventSender) -> Result<(), ApiError> {
        let Some(text) = self.text.take() else {
            return Ok(());
        };
        send(tx, ResponseEvent::OutputItemDone(message_item(&text)?)).await
    }

    async fn finish(&mut self, tx: &EventSender) -> Result<(), ApiError> {
        self.close_reasoning(tx).await?;
        self.close_text(tx).await?;
        let Some(reason) = self.finish_reason.clone() else {
            return Err(ApiError::Stream(
                "Gemini stream closed before a finish reason".into(),
            ));
        };
        match reason.as_str() {
            "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII"
            | "IMAGE_SAFETY" => return Err(ApiError::ContentFilter),
            "MALFORMED_FUNCTION_CALL" | "UNEXPECTED_TOOL_CALL" | "TOO_MANY_TOOL_CALLS" => {
                return Err(ApiError::Retryable {
                    message: format!("Gemini returned an unusable tool call ({reason})."),
                    retry_after: None,
                });
            }
            _ => {}
        }
        if let Some(signature) = self.pending_signature.take() {
            // Keep a trailing signature in history even without a call to carry it.
            send(
                tx,
                ResponseEvent::OutputItemDone(reasoning_item("", Some(&signature))?),
            )
            .await?;
        }
        let response_id = self
            .response_id
            .clone()
            .unwrap_or_else(|| format!("gemini-{}", random_id()));
        send(
            tx,
            ResponseEvent::Completed {
                interrupted: false,
                response_id,
                cyber_access_program: None,
                engine_timing: None,
                token_usage: self.usage.as_ref().map(token_usage),
                usage_metadata: None,
                reasoning_removals: None,
                end_turn: Some(!self.saw_call),
            },
        )
        .await
    }
}

fn random_id() -> String {
    format!(
        "{:016x}{:016x}",
        rand::random::<u64>(),
        rand::random::<u64>()
    )
}

async fn send(tx: &EventSender, event: ResponseEvent) -> Result<(), ApiError> {
    tx.send(Ok(event))
        .await
        .map_err(|_| ApiError::Stream("Gemini stream consumer dropped".into()))
}

fn parse_item(item: Value) -> Result<ResponseItem, ApiError> {
    serde_json::from_value(item).map_err(|error| {
        ApiError::Stream(format!("failed to build item from Gemini reply: {error}"))
    })
}

fn message_item(text: &str) -> Result<ResponseItem, ApiError> {
    let content = if text.is_empty() {
        json!([])
    } else {
        json!([{ "type": "output_text", "text": text }])
    };
    parse_item(json!({
        "type": "message",
        "role": "assistant",
        "content": content,
    }))
}

fn reasoning_item(summary: &str, signature: Option<&str>) -> Result<ResponseItem, ApiError> {
    let summary = if summary.is_empty() {
        json!([])
    } else {
        json!([{ "type": "summary_text", "text": summary }])
    };
    parse_item(json!({
        "type": "reasoning",
        "summary": summary,
        "encrypted_content": signature.map(|signature| format!("{SIGNATURE_PREFIX}{signature}")),
    }))
}

fn token_usage(usage: &Value) -> TokenUsage {
    let count = |key: &str| usage.get(key).and_then(Value::as_i64).unwrap_or(0);
    let thoughts = count("thoughtsTokenCount");
    let output = count("candidatesTokenCount") + thoughts;
    let input = count("promptTokenCount") + count("toolUsePromptTokenCount");
    let total = match count("totalTokenCount") {
        0 => input + output,
        total => total,
    };
    TokenUsage {
        input_tokens: input,
        cached_input_tokens: count("cachedContentTokenCount"),
        output_tokens: output,
        reasoning_output_tokens: thoughts,
        total_tokens: total,
        ..TokenUsage::default()
    }
}

fn api_error_from_body(error: &Value) -> ApiError {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Gemini returned an error")
        .to_owned();
    match error.get("status").and_then(Value::as_str) {
        Some("RESOURCE_EXHAUSTED") => ApiError::RateLimitExceeded {
            message,
            retry_after: None,
        },
        Some("UNAVAILABLE" | "INTERNAL" | "DEADLINE_EXCEEDED") => ApiError::Retryable {
            message,
            retry_after: None,
        },
        Some("INVALID_ARGUMENT" | "FAILED_PRECONDITION") => ApiError::InvalidRequest { message },
        _ => ApiError::Stream(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::TransportError;
    use bytes::Bytes;
    use pretty_assertions::assert_eq;

    async fn run(chunks: &[Value]) -> Vec<Result<ResponseEvent, ApiError>> {
        let body: String = chunks
            .iter()
            .map(|chunk| format!("data: {chunk}\r\n\r\n"))
            .collect();
        let stream = futures::stream::iter([Ok::<_, TransportError>(Bytes::from(body))]);
        let response = StreamResponse {
            status: http::StatusCode::OK,
            headers: http::HeaderMap::new(),
            bytes: Box::pin(stream),
        };
        let mut stream =
            spawn_gemini_stream(response, Duration::from_secs(5), None, ToolNames::default());
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event);
        }
        events
    }

    #[tokio::test]
    async fn text_and_tool_call_stream_to_items() {
        let events = run(&[
            json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "plan", "thought": true}]}}]}),
            json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "Hello"}]}}]}),
            json!({"candidates": [{"content": {"role": "model", "parts": [{"functionCall": {"name": "shell", "args": {"command": ["ls"]}}, "thoughtSignature": "sig"}]}, "finishReason": "STOP"}],
                   "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 5, "thoughtsTokenCount": 3, "totalTokenCount": 18},
                   "responseId": "r1"}),
        ])
        .await;
        let events: Vec<ResponseEvent> = events
            .into_iter()
            .map(|event| event.expect("event"))
            .collect();
        assert!(matches!(events[0], ResponseEvent::Created { .. }));
        assert!(events.iter().any(|event| matches!(event, ResponseEvent::ReasoningSummaryDelta { delta, .. } if delta == "plan")));
        assert!(events.iter().any(
            |event| matches!(event, ResponseEvent::OutputTextDelta(delta) if delta == "Hello")
        ));
        let call = events
            .iter()
            .find_map(|event| match event {
                ResponseEvent::OutputItemDone(ResponseItem::FunctionCall {
                    name,
                    arguments,
                    encrypted_content,
                    ..
                }) => Some((name.clone(), arguments.clone(), encrypted_content.clone())),
                _ => None,
            })
            .expect("function call");
        assert_eq!(
            call,
            (
                "shell".to_string(),
                "{\"command\":[\"ls\"]}".to_string(),
                Some(format!("{SIGNATURE_PREFIX}sig"))
            )
        );
        match events.last() {
            Some(ResponseEvent::Completed {
                response_id,
                token_usage: Some(usage),
                end_turn,
                ..
            }) => {
                assert_eq!(response_id, "r1");
                assert_eq!(usage.output_tokens, 8);
                assert_eq!(usage.reasoning_output_tokens, 3);
                assert_eq!(*end_turn, Some(false));
            }
            other => panic!("expected completion, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn safety_finish_is_content_filter() {
        let events = run(&[json!({"candidates": [{"finishReason": "SAFETY"}]})]).await;
        assert!(matches!(events.last(), Some(Err(ApiError::ContentFilter))));
    }
}
