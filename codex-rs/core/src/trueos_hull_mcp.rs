//! Discover live, account-bound Hull browser MCP endpoints on TRUEOS
//! through the direct kernel registry query ABI (no filesystem path).

use codex_config::{DEFAULT_MCP_SERVER_ENVIRONMENT_ID, McpServerConfig};
use codex_mcp::{McpConfig, McpServerRegistration};
use serde::Deserialize;

const DISCOVERY_BUF_CAP: usize = 16 * 1024;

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

fn query_kernel_registry() -> Result<Vec<u8>, isize> {
    let mut buf = vec![0u8; DISCOVERY_BUF_CAP];
    let rc = unsafe {
        trueos_v::bp_abi::trueos_cabi_hull_mcp_list_v1(buf.as_mut_ptr(), buf.len())
    };
    if rc < 0 {
        return Err(rc);
    }
    buf.truncate(rc as usize);
    Ok(buf)
}

pub(crate) async fn discover() -> Vec<HullMcpServer> {
    let bytes = match query_kernel_registry() {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::warn!(error = err, "Hull MCP discovery failed");
            return Vec::new();
        }
    };
    match serde_json::from_slice::<Listing>(&bytes) {
        Ok(listing) => listing.servers,
        Err(err) => {
            tracing::warn!(error = %err, "Hull MCP discovery returned invalid JSON");
            Vec::new()
        }
    }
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
