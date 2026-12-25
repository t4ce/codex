//! Executor-local paths and trusted startup settings used when preparing execution.

use std::path::PathBuf;

use codex_sandboxing::LinuxSandboxPidNamespace;
use codex_utils_paths::absolute_path::AbsolutePathBuf;

/// Paths and sandbox settings initialized when creating an executor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecServerRuntimeOptions {
    /// Stable path to the Codex executable used to launch hidden helper modes.
    #[cfg(not(target_os = "trueos"))]
    pub codex_self_exe: AbsolutePathBuf,
    /// Native command sessions do not have a Unix re-executable file.
    #[cfg(target_os = "trueos")]
    pub codex_self_exe: Option<AbsolutePathBuf>,
    /// Path to the Linux sandbox helper alias used when the platform sandbox
    /// needs to re-enter Codex by argv0.
    pub codex_linux_sandbox_exe: Option<AbsolutePathBuf>,
    /// Trusted startup policy; requests and repository config cannot change PID isolation.
    pub linux_sandbox_pid_namespace: LinuxSandboxPidNamespace,
    /// Enable transparent TCP for managed Linux command launches.
    pub linux_sandbox_transparent_tcp: bool,
    /// Trusted startup routing; request policy still controls destination access.
    pub proxy_private_ips_via_upstream: bool,
    /// Mandatory next hop for opaque SOCKS TCP when set by provisioning.
    pub tcp_upstream_proxy: Option<codex_network_proxy::TcpUpstreamProxy>,
    /// Only the sandbox preference from CLI flags, never other startup config or secrets.
    pub prefer_mxc: Option<bool>,
    /// User-config opt-out of writable-root symlink checks beneath this host's home.
    #[cfg(target_os = "macos")]
    pub allowed_symlinked_codex_home: Option<AbsolutePathBuf>,
}

impl ExecServerRuntimeOptions {
    pub fn from_optional_paths(
        codex_self_exe: Option<PathBuf>,
        codex_linux_sandbox_exe: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        #[cfg(target_os = "trueos")]
        if codex_self_exe.is_none() {
            if codex_linux_sandbox_exe.is_some() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "native command sessions cannot use a Unix sandbox executable",
                ));
            }
            return Ok(Self {
                codex_self_exe: None,
                codex_linux_sandbox_exe: None,
                linux_sandbox_pid_namespace: LinuxSandboxPidNamespace::default(),
                linux_sandbox_transparent_tcp: false,
                proxy_private_ips_via_upstream: false,
                tcp_upstream_proxy: None,
                prefer_mxc: None,
            });
        }
        let codex_self_exe = codex_self_exe.ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Codex executable path is not configured",
            )
        })?;
        Self::new(codex_self_exe, codex_linux_sandbox_exe)
    }

    pub fn new(
        codex_self_exe: PathBuf,
        codex_linux_sandbox_exe: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        Ok(Self {
            linux_sandbox_pid_namespace: LinuxSandboxPidNamespace::default(),
            linux_sandbox_transparent_tcp: false,
            proxy_private_ips_via_upstream: false,
            tcp_upstream_proxy: None,
            prefer_mxc: None,
            #[cfg(not(target_os = "trueos"))]
            codex_self_exe: absolute_path(codex_self_exe)?,
            #[cfg(target_os = "trueos")]
            codex_self_exe: Some(absolute_path(codex_self_exe)?),
            codex_linux_sandbox_exe: codex_linux_sandbox_exe.map(absolute_path).transpose()?,
            #[cfg(target_os = "macos")]
            allowed_symlinked_codex_home: None,
        })
    }

    /// The actual executable capability, when this executor can re-enter Codex.
    /// Native in-process filesystem and Shell3 sessions require no such path.
    pub fn helper_executable(&self) -> Option<&AbsolutePathBuf> {
        #[cfg(target_os = "trueos")]
        {
            self.codex_self_exe.as_ref()
        }
        #[cfg(not(target_os = "trueos"))]
        {
            Some(&self.codex_self_exe)
        }
    }

    /// Applies the PID namespace policy chosen by trusted executor provisioning.
    pub fn with_linux_sandbox_pid_namespace(mut self, mode: LinuxSandboxPidNamespace) -> Self {
        self.linux_sandbox_pid_namespace = mode;
        self
    }

    pub fn with_linux_sandbox_transparent_tcp(mut self, enabled: bool) -> Self {
        self.linux_sandbox_transparent_tcp = enabled;
        self
    }

    /// Routes permitted private IPs through the executor's configured upstream proxy.
    pub fn with_proxy_private_ips_via_upstream(mut self, enabled: bool) -> Self {
        self.proxy_private_ips_via_upstream = enabled;
        self
    }

    /// Applies the symlink opt-in resolved by the execution host's config loader.
    #[cfg(target_os = "macos")]
    pub fn with_allowed_symlinked_codex_home(
        mut self,
        allowed_symlinked_codex_home: Option<AbsolutePathBuf>,
    ) -> Self {
        self.allowed_symlinked_codex_home = allowed_symlinked_codex_home;
        self
    }
}

fn absolute_path(path: PathBuf) -> std::io::Result<AbsolutePathBuf> {
    AbsolutePathBuf::from_absolute_path(path.as_path())
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidInput, err))
}
