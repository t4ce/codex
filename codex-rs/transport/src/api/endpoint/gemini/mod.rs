//! TRUEOS: Gemini `generateContent` endpoint (`googleauth` feature).
//!
//! Codex keeps building Responses API requests. This endpoint translates them to
//! Gemini's `streamGenerateContent` and translates the streamed reply back into
//! [`ResponseEvent`](crate::api::common::ResponseEvent)s, so the rest of Codex is
//! unchanged. The translation follows the genai crate's Gemini adapter.

mod request;
mod stream;

use crate::api::auth::SharedAuthProvider;
use crate::api::common::ResponseStream;
use crate::api::common::ResponsesApiRequest;
use crate::api::endpoint::session::EndpointSession;
use crate::api::error::ApiError;
use crate::api::provider::Provider;
use crate::api::telemetry::SseTelemetry;
use crate::client::EncodedJsonBody;
use crate::client::HttpTransport;
use crate::client::RequestTelemetry;
use http::HeaderMap;
use http::HeaderValue;
use http::Method;
use std::sync::Arc;

pub struct GeminiClient<T: HttpTransport> {
    session: EndpointSession<T>,
    sse_telemetry: Option<Arc<dyn SseTelemetry>>,
}

impl<T: HttpTransport> GeminiClient<T> {
    pub fn new(transport: T, mut provider: Provider, auth: SharedAuthProvider) -> Self {
        provider
            .query_params
            .get_or_insert_default()
            .insert("alt".to_string(), "sse".to_string());
        Self {
            session: EndpointSession::new(transport, provider, auth),
            sse_telemetry: None,
        }
    }

    pub fn with_telemetry(
        self,
        request: Option<Arc<dyn RequestTelemetry>>,
        sse: Option<Arc<dyn SseTelemetry>>,
    ) -> Self {
        Self {
            session: self.session.with_request_telemetry(request),
            sse_telemetry: sse,
        }
    }

    /// Endpoint path for `model`, relative to the provider base URL.
    pub fn path_for_model(model: &str) -> String {
        let model = model.strip_prefix("models/").unwrap_or(model);
        format!("/models/{model}:streamGenerateContent")
    }

    pub async fn stream_request(
        &self,
        request: &ResponsesApiRequest,
        extra_headers: HeaderMap,
    ) -> Result<ResponseStream, ApiError> {
        let converted = request::convert(request)?;
        let body = EncodedJsonBody::encode(&converted.body)
            .map_err(|e| ApiError::Stream(format!("failed to encode Gemini request: {e}")))?;
        let path = Self::path_for_model(&request.model);
        let stream_response = self
            .session
            .stream_encoded_json_with(Method::POST, &path, extra_headers, Some(body), |req| {
                req.headers.insert(
                    http::header::ACCEPT,
                    HeaderValue::from_static("text/event-stream"),
                );
            })
            .await?;
        Ok(stream::spawn_gemini_stream(
            stream_response,
            self.session.provider().stream_idle_timeout,
            self.sse_telemetry.clone(),
            converted.tools,
        ))
    }
}
