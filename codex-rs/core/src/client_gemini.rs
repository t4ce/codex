//! TRUEOS: Gemini turns (`googleauth` feature).
//!
//! Gemini requests reuse Codex's Responses request construction, budget checks,
//! interceptors, telemetry, and stream mapping. Only the wire call differs.

use super::*;
use codex_transport::api::GeminiClient as ApiGeminiClient;

/// Gemini over HTTP. There is no WebSocket transport and no ChatGPT routing.
#[allow(clippy::too_many_arguments)]
pub(super) async fn stream_gemini(
    client: &ModelClient,
    prompt: &Arc<Prompt>,
    model_info: &ModelInfo,
    session_telemetry: &SessionTelemetry,
    effort: Option<ReasoningEffortConfig>,
    summary: ReasoningSummaryConfig,
    responses_metadata: &CodexResponsesMetadata,
    inference_trace: &InferenceTraceContext,
) -> Result<OpenedModelResponse> {
    let path = ApiGeminiClient::<ReqwestTransport>::path_for_model(&model_info.slug);
    let mut refreshed_after_unauthorized = false;
    loop {
        let client_setup = client
            .current_client_setup(ClientRouting::ConfiguredProvider)
            .await?;
        let transport = client_setup.http_transport(&path)?;
        let request_auth_context = AuthRequestTelemetryContext::new(
            /*auth_mode*/ None,
            client_setup.api_auth.as_ref(),
            /*agent_identity_telemetry*/ None,
            PendingUnauthorizedRetry::default(),
        )
        .map_err(|error| client.state.provider.map_api_error(error))?;
        let (request_telemetry, sse_telemetry) = ModelClientSession::build_streaming_telemetry(
            session_telemetry,
            request_auth_context,
            RequestRouteTelemetry::for_endpoint("/models:streamGenerateContent"),
            client.state.auth_env_telemetry.clone(),
        );

        let mut request = client.build_responses_request(
            prompt,
            model_info,
            effort.clone(),
            summary,
            /*service_tier*/ None,
            responses_metadata,
            /*include_internal*/ false,
        )?;
        let history_ids = inference_trace.stripped_output_ids(&request.input);
        client.prepare_response_items_for_request(&mut request.input);
        let request_session_telemetry = session_telemetry_for_request(session_telemetry, &request);

        let thread_id = client.state.thread_id.to_string();
        let kind = codex_extension_api::ModelRequestKind::Generation;
        crate::model_request::check_budget(&client.request_contributors, &thread_id, kind).await?;
        let interceptors = crate::model_request::prepare(
            &client.request_contributors,
            &thread_id,
            &model_info.slug,
            kind,
            &mut request.client_metadata,
        );

        let inference_trace_attempt = inference_trace.start_attempt();
        let outgoing = serde_json::to_vec(&request)
            .map_err(|error| client.state.provider.map_api_error(ApiError::Stream(error.to_string())))?;
        inference_trace_attempt.record_started(
            outgoing,
            client.prepared_prompt_for_trace(&inference_trace_attempt, prompt),
            history_ids,
            || Ok(None),
        );
        let api_auth = client_setup.api_auth.clone();
        let gemini = ApiGeminiClient::new(transport, client_setup.api_provider, api_auth.clone())
            .with_telemetry(Some(request_telemetry), Some(sse_telemetry));

        match gemini.stream_request(&request, ApiHeaderMap::new()).await {
            Ok(stream) => {
                return Ok(OpenedModelResponse {
                    stream,
                    wait_for_output: false,
                    telemetry: request_session_telemetry,
                    trace: inference_trace_attempt,
                    client: Arc::clone(&client.state),
                    interceptors,
                    continuation: None,
                    http_completed: None,
                });
            }
            Err(ApiError::Transport(transport_error))
                if !refreshed_after_unauthorized
                    && client
                        .state
                        .provider
                        .is_recoverable_auth_error(&transport_error) =>
            {
                inference_trace_attempt.record_failed(
                    &transport_error,
                    /*upstream_request_id*/ None,
                    /*output_items*/ &[],
                );
                refreshed_after_unauthorized = true;
                if api_auth
                    .refresh_after_unauthorized(ApiHeaderMap::new())
                    .await
                {
                    continue;
                }
                return Err(client
                    .state
                    .provider
                    .map_api_error(ApiError::Transport(transport_error)));
            }
            Err(err) => {
                let err = client.state.provider.map_api_error(err);
                inference_trace_attempt.record_failed(
                    &err,
                    /*upstream_request_id*/ None,
                    /*output_items*/ &[],
                );
                return Err(err);
            }
        }
    }
}
