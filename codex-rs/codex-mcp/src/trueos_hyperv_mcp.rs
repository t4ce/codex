//! Kernel-owned HyperVMCP loopback endpoint.
//!
//! HyperVMCP is a host service that is already listening when the kernel boots;
//! Codex only needs to reach it over the VM-local loopback without treating it
//! as a remote OAuth MCP server.

use codex_config::McpServerConfig;
use codex_config::McpServerTransportConfig;

pub const SERVER: &str = "hyperv-mcp";
const URL: &str = "http://127.0.0.1:42129/mcp";

pub fn is_builtin_endpoint(config: &McpServerConfig) -> bool {
    config.is_local_environment()
        && matches!(
            &config.transport,
            McpServerTransportConfig::StreamableHttp { url, .. } if url == URL
        )
}
