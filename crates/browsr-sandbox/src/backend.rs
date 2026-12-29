//! Cross-OS trait boundary for renderer sandbox backends.

#[cfg(target_os = "linux")]
use crate::apply::apply_renderer_sandbox;
use crate::apply::{SandboxApplyOptions, SandboxReport};
use crate::error::SandboxError;
use crate::profile::SandboxProfile;

/// Platform identifier reported by a [`SandboxBackend`] and stored in [`SandboxReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxBackendKind {
    /// Linux namespaces, `pivot_root`, Landlock, and `seccomp-bpf` backend.
    Linux,
    /// macOS Seatbelt backend enforced via `sandboxr`.
    MacOs,
    /// Windows AppContainer and Job Object backend enforced via `sandboxr` and Win32.
    Windows,
    /// Platform without an implemented renderer sandbox backend.
    Unsupported,
}

impl SandboxBackendKind {
    /// Return the stable lowercase string identifier for this backend kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::MacOs => "macos",
            Self::Windows => "windows",
            Self::Unsupported => "unsupported",
        }
    }

    /// Parse a lowercase backend identifier string into [`SandboxBackendKind`].
    #[must_use]
    pub fn parse_str(raw: &str) -> Self {
        match raw {
            "linux" => Self::Linux,
            "macos" => Self::MacOs,
            "windows" => Self::Windows,
            _ => Self::Unsupported,
        }
    }
}

/// Platform-agnostic interface for applying renderer process isolation.
pub trait SandboxBackend {
    /// Return the backend kind implemented by this instance.
    fn kind(&self) -> SandboxBackendKind;

    /// Apply `profile` using `options`, preserving descriptors `0..=max_kept_fd`.
    fn apply(
        &self,
        profile: &SandboxProfile,
        options: &SandboxApplyOptions,
        max_kept_fd: u32,
    ) -> Result<SandboxReport, SandboxError>;
}

/// Linux sandbox backend delegating to [`apply_renderer_sandbox`].
#[cfg(target_os = "linux")]
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxSandboxBackend;

#[cfg(target_os = "linux")]
impl SandboxBackend for LinuxSandboxBackend {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Linux
    }

    fn apply(
        &self,
        profile: &SandboxProfile,
        options: &SandboxApplyOptions,
        max_kept_fd: u32,
    ) -> Result<SandboxReport, SandboxError> {
        apply_renderer_sandbox(profile, options, max_kept_fd)
    }
}

/// macOS Seatbelt sandbox backend delegating to [`crate::apply_cross_os_sandbox`].
#[cfg(target_os = "macos")]
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsSandboxBackend;

#[cfg(target_os = "macos")]
impl SandboxBackend for MacOsSandboxBackend {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::MacOs
    }

    fn apply(
        &self,
        profile: &SandboxProfile,
        _options: &SandboxApplyOptions,
        _max_kept_fd: u32,
    ) -> Result<SandboxReport, SandboxError> {
        let report = crate::sandboxr_bridge::apply_cross_os_sandbox(profile)?;
        Ok(SandboxReport {
            backend: SandboxBackendKind::MacOs,
            degraded: !report.is_enforced(),
            stages_applied: if report.seatbelt_enforced {
                vec!["seatbelt"]
            } else {
                Vec::new()
            },
            landlock_status: None,
            seccomp_instructions: 0,
        })
    }
}

/// Windows AppContainer and Job Object sandbox backend delegating to [`crate::apply_cross_os_sandbox`].
#[cfg(target_os = "windows")]
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsSandboxBackend;

#[cfg(target_os = "windows")]
impl SandboxBackend for WindowsSandboxBackend {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Windows
    }

    fn apply(
        &self,
        profile: &SandboxProfile,
        _options: &SandboxApplyOptions,
        _max_kept_fd: u32,
    ) -> Result<SandboxReport, SandboxError> {
        let report = crate::sandboxr_bridge::apply_cross_os_sandbox(profile)?;
        Ok(SandboxReport {
            backend: SandboxBackendKind::Windows,
            degraded: !report.is_enforced(),
            stages_applied: if report.appcontainer_enforced {
                vec!["appcontainer", "job_object"]
            } else {
                vec!["job_object"]
            },
            landlock_status: None,
            seccomp_instructions: 0,
        })
    }
}

/// Fail-closed sandbox backend for platforms without native isolation support.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedSandboxBackend;

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
impl SandboxBackend for UnsupportedSandboxBackend {
    fn kind(&self) -> SandboxBackendKind {
        SandboxBackendKind::Unsupported
    }

    fn apply(
        &self,
        _profile: &SandboxProfile,
        _options: &SandboxApplyOptions,
        _max_kept_fd: u32,
    ) -> Result<SandboxReport, SandboxError> {
        Err(SandboxError::UnsupportedPlatform)
    }
}

/// Return the default [`SandboxBackend`] for the current target operating system.
#[must_use]
pub fn default_sandbox_backend() -> Box<dyn SandboxBackend> {
    #[cfg(target_os = "linux")]
    {
        Box::new(LinuxSandboxBackend)
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(MacOsSandboxBackend)
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(WindowsSandboxBackend)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Box::new(UnsupportedSandboxBackend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_backend_matches_target_os() {
        let backend = default_sandbox_backend();
        #[cfg(target_os = "linux")]
        assert_eq!(backend.kind(), SandboxBackendKind::Linux);
        #[cfg(target_os = "macos")]
        assert_eq!(backend.kind(), SandboxBackendKind::MacOs);
        #[cfg(target_os = "windows")]
        assert_eq!(backend.kind(), SandboxBackendKind::Windows);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        assert_eq!(backend.kind(), SandboxBackendKind::Unsupported);
    }
}
