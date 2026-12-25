//! Executor registration auth providers.

#[cfg(feature = "bedrock")]
use codex_aws_auth::AwsAuthConfig;
#[cfg(feature = "bedrock")]
use codex_aws_auth::AwsAuthContext;
#[cfg(feature = "bedrock")]
use codex_aws_auth::AwsAuthError;
#[cfg(feature = "bedrock")]
use codex_aws_auth::AwsRequestToSign;
pub(super) use codex_exec_server::chatgpt_auth_provider;
#[cfg(test)]
use codex_login::AuthManager;
#[cfg(test)]
use codex_login::CodexAuth;
#[cfg(feature = "bedrock")]
use codex_transport::api::AuthError;
#[cfg(feature = "bedrock")]
use codex_transport::api::AuthProvider;
#[cfg(feature = "bedrock")]
use codex_transport::api::SharedAuthProvider;
#[cfg(feature = "bedrock")]
use codex_transport::http::Request;
#[cfg(feature = "bedrock")]
use codex_transport::http::RequestBody;
#[cfg(feature = "bedrock")]
use codex_transport::http::RequestCompression;
#[cfg(feature = "bedrock")]
use http::HeaderMap;
#[cfg(feature = "bedrock")]
use std::sync::Arc;

/// Creates a SigV4 provider, preferring an explicit profile over the default credential chain.
#[cfg(feature = "bedrock")]
pub(super) async fn aws_sigv4_auth_provider(
    mut config: AwsAuthConfig,
    http_client_factory: codex_transport::http::HttpClientFactory,
) -> Result<SharedAuthProvider, AwsAuthError> {
    config.profile = config
        .profile
        .map(|profile| profile.trim().to_string())
        .filter(|profile| !profile.is_empty());
    config.region = config
        .region
        .map(|region| region.trim().to_string())
        .filter(|region| !region.is_empty());
    let context = if config.profile.is_some() {
        AwsAuthContext::load_profile(config, http_client_factory).await
    } else {
        AwsAuthContext::load(config, http_client_factory).await
    }?;
    Ok(Arc::new(AwsSigV4AuthProvider { context }))
}

#[derive(Debug)]
#[cfg(feature = "bedrock")]
struct AwsSigV4AuthProvider {
    context: AwsAuthContext,
}

#[cfg(feature = "bedrock")]
impl AuthProvider for AwsSigV4AuthProvider {
    fn add_auth_headers(&self, _headers: &mut HeaderMap) -> Result<(), AuthError> {
        Ok(())
    }

    fn apply_auth(&self, mut request: Request) -> codex_transport::api::AuthProviderFuture<'_> {
        Box::pin(async move {
            let prepared = request.prepare_body_for_send().map_err(AuthError::Build)?;
            let signed = self
                .context
                .sign(AwsRequestToSign {
                    method: request.method.clone(),
                    url: request.url.clone(),
                    headers: prepared.headers.clone(),
                    body: prepared.body_bytes(),
                })
                .await
                .map_err(|error| {
                    if error.is_retryable() {
                        AuthError::Transient(error.to_string())
                    } else {
                        AuthError::Build(error.to_string())
                    }
                })?;
            request.url = signed.url;
            request.headers = signed.headers;
            request.body = prepared.body.map(RequestBody::Raw);
            request.compression = RequestCompression::None;
            Ok(request)
        })
    }
}

#[cfg(test)]
#[path = "exec_server_auth_tests.rs"]
mod tests;
