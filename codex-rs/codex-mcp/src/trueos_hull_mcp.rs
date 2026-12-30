//! Kernel-protected, per-instance Hull browser MCP endpoints.

use codex_config::McpServerConfig;
use codex_config::McpServerTransportConfig;

const PORT_BASE: u16 = 43_000;
const PORT_COUNT: u16 = 64;

pub fn is_instance_endpoint(config: &McpServerConfig) -> bool {
    config.is_local_environment()
        && matches!(
            &config.transport,
            McpServerTransportConfig::StreamableHttp { url, .. }
                if is_instance_url(url)
        )
}

fn is_instance_url(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/mcp"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.port().is_some_and(|port| {
            port >= PORT_BASE && port < PORT_BASE + PORT_COUNT
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(url: &str) -> McpServerConfig {
        serde_json::from_value(serde_json::json!({"url": url})).unwrap()
    }

    #[test]
    fn recognizes_only_the_kernel_hull_instance_range() {
        assert!(is_instance_endpoint(&config("http://127.0.0.1:43000/mcp")));
        assert!(is_instance_endpoint(&config("http://127.0.0.1:43063/mcp")));
        assert!(!is_instance_endpoint(&config("http://127.0.0.1:42999/mcp")));
        assert!(!is_instance_endpoint(&config("http://127.0.0.1:43064/mcp")));
        assert!(!is_instance_endpoint(&config("http://localhost:43000/mcp")));
        assert!(!is_instance_endpoint(&config("http://127.0.0.1:43000/other")));
    }
}
