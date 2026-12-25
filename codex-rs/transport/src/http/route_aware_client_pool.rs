mod execution;

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use http::HeaderMap;
use http::Method;
use reqwest::IntoUrl;

use crate::http::BuildRouteAwareHttpClientError;
use crate::http::ClientRouteClass;
use crate::http::HttpClient;
use crate::http::HttpClientBuilder;
use crate::http::HttpClientFactory;
use crate::http::NetworkPolicy;
use crate::http::OutboundProxyPolicy;
use crate::http::OutboundProxyRoute;
use crate::http::RequestBuilder;
use crate::http::client::HttpClientBackend;
use crate::http::client::TransportClient;
use crate::http::client_builder::ProxyRouting;
use crate::http::tls_backend_fallback::RustlsClientCache;

const MAX_CACHED_ROUTES: usize = 16;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum CustomCaFallback {
    LegacyDirect,
    #[default]
    Disabled,
    LegacyTransportDefault,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SelectedTlsBackend {
    TransportDefault,
    RustlsFallback,
}

#[derive(Default)]
struct ClientBuildState {
    #[cfg(unix)]
    socket_identity: Option<(u64, u64, i64, i64)>,
}

/// Reuses transport clients by resolved route while selecting a route for every request URL.
///
/// Resolves the initial route from the complete input URL, before reqwest handles URL credentials.
/// Redirects are followed through the pool as new requests, so
/// each hop gets its own route decision while connections are still reused by route.
#[derive(Clone)]
pub struct RouteAwareClientPool {
    http_client_factory: HttpClientFactory,
    route_class: ClientRouteClass,
    pub(crate) client_builder: HttpClientBuilder,
    pub(super) default_headers: HeaderMap,
    custom_ca_fallback: CustomCaFallback,
    direct_proxy: bool,
    clients: Arc<Mutex<HashMap<OutboundProxyRoute, TransportClient>>>,
    client_build: Arc<tokio::sync::Mutex<ClientBuildState>>,
    rustls_clients: Option<RustlsClientCache>,
}

impl fmt::Debug for RouteAwareClientPool {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RouteAwareClientPool")
            .field("http_client_factory", &self.http_client_factory)
            .field("route_class", &self.route_class)
            .finish_non_exhaustive()
    }
}

pub use codex_network_foundation::RouteAwareClientPoolError;
pub use codex_network_foundation::RouteAwareRequestError;

impl RouteAwareClientPool {
    pub(crate) fn request_logging_enabled(&self) -> bool {
        self.client_builder.request_logging_enabled()
    }

    pub(crate) fn protects_sensitive_headers(&self) -> bool {
        self.http_client_factory.protects_sensitive_headers()
    }

    pub fn outbound_proxy_policy(&self) -> OutboundProxyPolicy {
        self.http_client_factory.outbound_proxy_policy()
    }

    pub fn allows_system_proxy_fallback(&self) -> bool {
        self.http_client_factory.allows_system_proxy_fallback()
    }

    /// Changes routing while preserving transport settings and clients cached by resolved route.
    pub fn with_outbound_proxy_policy(mut self, policy: OutboundProxyPolicy) -> Self {
        self.http_client_factory = self.http_client_factory.with_outbound_proxy_policy(policy);
        self
    }

    /// Exposes the ordinary request builder while sending through this policy-aware pool.
    pub fn into_client(self) -> HttpClient {
        HttpClient {
            backend: HttpClientBackend::Routed(Arc::new(self)),
        }
    }

    /// Creates a pool with the shared default HTTP transport settings.
    pub fn new(http_client_factory: HttpClientFactory, route_class: ClientRouteClass) -> Self {
        Self::with_builder(http_client_factory, route_class, HttpClientBuilder::new())
    }

    /// A Unix socket supplies the peer, so neither proxies nor redirects apply.
    #[cfg(unix)]
    pub fn for_unix_socket(factory: HttpClientFactory, path: std::path::PathBuf) -> Self {
        let mut pool =
            Self::new_without_redirects_or_request_logging(factory, ClientRouteClass::Other)
                .with_direct_proxy();
        pool.client_builder.unix_socket = Some(path);
        pool
    }

    /// Creates a pool that returns redirect responses without following them.
    ///
    /// This applies both when reqwest owns redirect handling and when the pool follows redirects
    /// manually so each hop can receive its own proxy-route decision.
    pub fn new_without_redirects(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
    ) -> Self {
        Self::with_builder(
            http_client_factory,
            route_class,
            HttpClientBuilder::new().without_redirects(),
        )
    }

    /// Creates a no-redirect pool without request URL or response-header diagnostics.
    pub fn new_without_redirects_or_request_logging(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
    ) -> Self {
        Self::with_builder(
            http_client_factory,
            route_class,
            HttpClientBuilder::new()
                .without_redirects()
                .without_request_logging(),
        )
    }

    /// Creates a pool whose clients limit only connection establishment.
    ///
    /// The timeout applies to every client built for a resolved route, including redirect hops.
    pub fn with_connect_timeout(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
        connect_timeout: Duration,
    ) -> Self {
        Self::with_builder(
            http_client_factory,
            route_class,
            HttpClientBuilder::new().connect_timeout(connect_timeout),
        )
    }

    /// Configures protocol-specific transport behavior without bypassing destination checks.
    pub fn with_builder(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
        mut client_builder: HttpClientBuilder,
    ) -> Self {
        let default_headers = client_builder.default_headers.take().unwrap_or_default();
        Self {
            http_client_factory,
            route_class,
            client_builder,
            default_headers,
            custom_ca_fallback: CustomCaFallback::Disabled,
            direct_proxy: false,
            clients: Arc::new(Mutex::new(HashMap::new())),
            client_build: Arc::default(),
            rustls_clients: None,
        }
    }

    /// Builds the first transport now so fixed-destination callers still receive setup errors.
    #[cfg(windows)]
    pub(crate) fn with_builder_and_initial_route(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
        client_builder: HttpClientBuilder,
        route: OutboundProxyRoute,
    ) -> Result<Self, BuildRouteAwareHttpClientError> {
        let mut pool = Self::with_builder(http_client_factory, route_class, client_builder);
        let client = pool.client_builder_for_route().build_for_resolved_route(
            &pool.http_client_factory,
            pool.route_class,
            &route,
        )?;
        pool.clients = Arc::new(Mutex::new(HashMap::from([(route, client)])));
        Ok(pool)
    }

    /// Starts a new account-scoped operation while sharing the existing connection cache.
    /// Capture this before resolving credentials or reading account-specific content.
    pub fn for_current_account(&self) -> Self {
        let mut pool = self.clone();
        pool.http_client_factory = pool.http_client_factory.clone().with_network_policy(
            pool.http_client_factory
                .network_policy()
                .clone()
                .for_current_account(),
        );
        pool
    }

    /// Bind an operation to the account that supplied its credentials while retaining the
    /// caller's restrictions and the existing transport cache.
    pub fn with_account_binding(&self, binding: &NetworkPolicy) -> Option<Self> {
        let policy = self
            .http_client_factory
            .network_policy()
            .clone()
            .with_account_binding(binding)?;
        let mut pool = self.clone();
        pool.http_client_factory = pool.http_client_factory.with_network_policy(policy);
        Some(pool)
    }

    /// Retries recognized TLS protocol-negotiation failures once using rustls.
    ///
    /// Successful fallback is remembered for each HTTPS origin and resolved outbound route.
    /// Rustls clients are reused across fallback destinations that share a route, while other
    /// destinations retain the existing transport-default backend.
    pub fn with_tls_backend_fallback(mut self) -> Self {
        self.rustls_clients = Some(RustlsClientCache::default());
        self
    }

    /// Creates a pool with the shared defaults but without URL or response-header diagnostics.
    pub fn new_without_request_logging(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
    ) -> Self {
        Self::with_builder(
            http_client_factory,
            route_class,
            HttpClientBuilder::new().without_request_logging(),
        )
    }

    /// Preserves the legacy custom-CA fallback for transport-default proxy routes.
    ///
    /// Use this only when migrating a client that already continued with system roots after a
    /// custom-CA construction failure. System-proxy routes still propagate construction errors.
    pub fn with_legacy_custom_ca_fallback(mut self) -> Self {
        self.custom_ca_fallback = CustomCaFallback::LegacyTransportDefault;
        self
    }

    /// Uses direct routing without changing destination policy or TLS configuration.
    pub fn with_direct_proxy(mut self) -> Self {
        self.direct_proxy = true;
        self
    }

    /// Preserves the legacy sandbox client's direct routing and custom-CA fallback.
    pub fn with_legacy_direct_proxy_and_custom_ca_fallback(mut self) -> Self {
        self.custom_ca_fallback = CustomCaFallback::LegacyDirect;
        self
    }

    /// Creates a pool that retains the Cloudflare cookies required by ChatGPT endpoints.
    pub fn with_chatgpt_cloudflare_cookies(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
    ) -> Self {
        Self::with_chatgpt_cloudflare_cookies_and_default_headers(
            http_client_factory,
            route_class,
            HeaderMap::new(),
        )
    }

    /// Creates a pool with ChatGPT Cloudflare cookies and default headers on every route.
    pub fn with_chatgpt_cloudflare_cookies_and_default_headers(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
        default_headers: HeaderMap,
    ) -> Self {
        Self::with_builder(
            http_client_factory,
            route_class,
            HttpClientBuilder::new()
                .default_headers(default_headers)
                .with_chatgpt_cloudflare_cookie_store(),
        )
    }

    /// Creates a no-redirect ChatGPT Cloudflare-cookie pool without request diagnostics.
    pub fn with_chatgpt_cloudflare_cookies_without_redirects_or_request_logging(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
    ) -> Self {
        Self::with_builder(
            http_client_factory,
            route_class,
            HttpClientBuilder::new()
                .with_chatgpt_cloudflare_cookie_store()
                .without_redirects()
                .without_request_logging(),
        )
    }

    /// Creates a ChatGPT Cloudflare-cookie pool without URL or response-header diagnostics.
    pub fn with_chatgpt_cloudflare_cookies_without_request_logging(
        http_client_factory: HttpClientFactory,
        route_class: ClientRouteClass,
    ) -> Self {
        Self::with_builder(
            http_client_factory,
            route_class,
            HttpClientBuilder::new()
                .with_chatgpt_cloudflare_cookie_store()
                .without_request_logging(),
        )
    }

    pub fn get<U>(&self, url: U) -> RequestBuilder
    where
        U: IntoUrl,
    {
        self.request(Method::GET, url)
    }

    pub fn post<U>(&self, url: U) -> RequestBuilder
    where
        U: IntoUrl,
    {
        self.request(Method::POST, url)
    }

    pub fn put<U>(&self, url: U) -> RequestBuilder
    where
        U: IntoUrl,
    {
        self.request(Method::PUT, url)
    }

    pub fn delete<U>(&self, url: U) -> RequestBuilder
    where
        U: IntoUrl,
    {
        self.request(Method::DELETE, url)
    }

    pub fn request<U>(&self, method: Method, url: U) -> RequestBuilder
    where
        U: IntoUrl,
    {
        RequestBuilder::routed(Arc::new(self.clone()), method, url)
    }

    async fn client_for_url_with_resolver<F, Fut>(
        &self,
        request_url: &str,
        resolve_route: F,
    ) -> Result<(OutboundProxyRoute, TransportClient, SelectedTlsBackend), RouteAwareClientPoolError>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = io::Result<OutboundProxyRoute>>,
    {
        let route =
            if self.direct_proxy || self.custom_ca_fallback == CustomCaFallback::LegacyDirect {
                OutboundProxyRoute::Direct
            } else {
                resolve_route(request_url.to_string())
                    .await
                    .map_err(RouteAwareClientPoolError::Resolve)?
            };
        #[cfg(unix)]
        if let Some(path) = self.client_builder.unix_socket.clone() {
            // SSH can replace the listener while the old keep-alive connection stays
            // open. Serialize the identity check and eviction with transport builds.
            let mut build = Arc::clone(&self.client_build).lock_owned().await;
            let clients = Arc::clone(&self.clients);
            tokio::task::spawn_blocking(move || {
                #[cfg(not(target_os = "trueos"))]
                use std::os::unix::fs::MetadataExt;
                // Include ctime in case the filesystem recycles the inode.
                #[cfg(not(target_os = "trueos"))]
                let identity = std::fs::metadata(path)
                    .ok()
                    .map(|meta| (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()));
                #[cfg(target_os = "trueos")]
                let identity = std::fs::metadata(path).ok().map(|meta| {
                    let modified = meta
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .unwrap_or_default();
                    (
                        meta.len(),
                        meta.len(),
                        i64::try_from(modified.as_secs()).unwrap_or(i64::MAX),
                        i64::from(modified.subsec_nanos()),
                    )
                });
                if identity.is_none() || identity != build.socket_identity {
                    clients
                        .lock()
                        .unwrap_or_else(|error| {
                            panic!("route-aware client cache lock should not be poisoned: {error}")
                        })
                        .clear();
                    build.socket_identity = identity;
                }
            })
            .await
            .map_err(RouteAwareClientPoolError::BuildTask)?;
        }
        if let Some(rustls_clients) = self.rustls_clients.as_ref()
            && let Ok(url) = reqwest::Url::parse(request_url)
            && rustls_clients.requires_rustls(&url, &route)
            && let Some(client) = rustls_clients.client_for_route(&route)
        {
            return Ok((route, client, SelectedTlsBackend::RustlsFallback));
        }
        {
            let clients = match self.clients.lock() {
                Ok(clients) => clients,
                Err(error) => {
                    panic!("route-aware client cache lock should not be poisoned: {error}")
                }
            };
            if let Some(client) = clients.get(&route) {
                return Ok((route, client.clone(), SelectedTlsBackend::TransportDefault));
            }
        }

        let build_permit = Arc::clone(&self.client_build).lock_owned().await;
        {
            let clients = self.clients.lock().unwrap_or_else(|error| {
                panic!("route-aware client cache lock should not be poisoned: {error}")
            });
            if let Some(client) = clients.get(&route) {
                return Ok((route, client.clone(), SelectedTlsBackend::TransportDefault));
            }
        }
        let client_builder = self.client_builder_for_route();
        let pool = self.clone();
        let build_route = route.clone();
        let client = tokio::task::spawn_blocking(move || {
            // A timed-out caller must not release the slot or discard a successful build.
            let _build_permit = build_permit;
            let client = match (
                pool.http_client_factory.outbound_proxy_policy(),
                pool.custom_ca_fallback,
            ) {
                (_, CustomCaFallback::LegacyDirect) => {
                    Ok(client_builder.build_with_custom_ca_fallback(ProxyRouting::Direct))
                }
                (OutboundProxyPolicy::ReqwestDefault, CustomCaFallback::LegacyTransportDefault) => {
                    Ok(
                        client_builder
                            .build_with_custom_ca_fallback(ProxyRouting::TransportDefault),
                    )
                }
                (OutboundProxyPolicy::ReqwestDefault, CustomCaFallback::Disabled)
                | (OutboundProxyPolicy::RespectSystemProxy, CustomCaFallback::Disabled)
                | (
                    OutboundProxyPolicy::RespectSystemProxy,
                    CustomCaFallback::LegacyTransportDefault,
                ) => client_builder.build_for_resolved_route(
                    &pool.http_client_factory,
                    pool.route_class,
                    &build_route,
                ),
            }?;
            let mut clients = pool.clients.lock().unwrap_or_else(|error| {
                panic!("route-aware client cache lock should not be poisoned: {error}")
            });
            if clients.len() >= MAX_CACHED_ROUTES
                && let Some(route_to_evict) = clients.keys().next().cloned()
            {
                clients.remove(&route_to_evict);
            }
            clients.insert(build_route, client.clone());
            Ok::<_, BuildRouteAwareHttpClientError>(client)
        })
        .await
        .map_err(RouteAwareClientPoolError::BuildTask)??;
        Ok((route, client, SelectedTlsBackend::TransportDefault))
    }

    fn follows_redirects_manually(&self) -> bool {
        self.client_builder.follows_redirects()
            && (self.http_client_factory.outbound_proxy_policy()
                == OutboundProxyPolicy::RespectSystemProxy
                || self.http_client_factory.network_policy().is_managed()
                || self.http_client_factory.protects_sensitive_headers()
                || self.rustls_clients.is_some())
    }

    fn client_builder_for_route(&self) -> HttpClientBuilder {
        if self.follows_redirects_manually() {
            self.client_builder.clone().without_redirects()
        } else {
            self.client_builder.clone()
        }
    }

    fn rustls_client_for_route(
        &self,
        route: &OutboundProxyRoute,
    ) -> Result<TransportClient, RouteAwareClientPoolError> {
        let mut client_builder = self.client_builder.clone().with_rustls_tls();
        if self.follows_redirects_manually() {
            client_builder = client_builder.without_redirects();
        }
        client_builder
            .build_for_resolved_route(&self.http_client_factory, self.route_class, route)
            .map_err(Into::into)
    }
}

#[cfg(test)]
#[path = "route_aware_client_pool_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "route_aware_tls_fallback_tests.rs"]
mod tls_fallback_tests;

#[cfg(test)]
#[path = "route_aware_policy_tests.rs"]
mod policy_tests;
