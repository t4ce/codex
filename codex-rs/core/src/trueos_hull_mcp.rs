//! Discover live, account-bound Hull browser MCP endpoints on TRUEOS.

use codex_config::{DEFAULT_MCP_SERVER_ENVIRONMENT_ID, McpServerConfig};
use codex_mcp::{McpConfig, McpServerRegistration};
use serde::Deserialize;

const LIST: &[u8] = b"vFile:hull-mcp/list";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub(crate) struct HullMcpServer {
    pub name: String,
    pub url: String,
    pub matrix_slot: String,
    pub lifetime: u64,
    pub vm_slot: u8,
}

#[derive(Deserialize)]
struct Listing {
    servers: Vec<HullMcpServer>,
}

pub(crate) async fn discover() -> Vec<HullMcpServer> {
    let Ok(bytes) = trueos_v::vfs_async::read_file(LIST).await else {
        return Vec::new();
    };
    serde_json::from_slice::<Listing>(&bytes)
        .map(|listing| listing.servers)
        .unwrap_or_default()
}

fn server_config(server: &HullMcpServer) -> Option<McpServerConfig> {
    let value = serde_json::json!({
        "url": server.url,
        "environment_id": DEFAULT_MCP_SERVER_ENVIRONMENT_ID,
        "enabled": true,
        "required": false,
        "supports_parallel_tool_calls": true,
    });
    serde_json::from_value(value).ok()
}

/// Add this turn's live instance endpoints to the immutable runtime projection.
/// A configured server with the same name keeps host configuration precedence.
pub(crate) fn apply(mut config: McpConfig, servers: &[HullMcpServer]) -> McpConfig {
    if servers.is_empty() {
        return config;
    }
    let mut catalog = config.mcp_server_catalog.to_builder();
    for server in servers {
        if config.mcp_server_catalog.server_by_name(&server.name).is_some() {
            continue;
        }
        let Some(server_config) = server_config(server) else {
            continue;
        };
        catalog.register(McpServerRegistration::from_config(
            server.name.clone(),
            server_config,
        ));
    }
    config.mcp_server_catalog = catalog.build();
    config
}
