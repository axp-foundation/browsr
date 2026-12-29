//! Cross-OS isolation policy and post-apply isolation report contracts.

use crate::backend::SandboxBackendKind;
use crate::error::SandboxError;

/// Process isolation model used to run untrusted renderer pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessModel {
    /// Each site runs in a dedicated OS renderer child process.
    MultiProcess,
    /// Explicit unsafe dev or benchmark mode running pages inside the host process.
    InProcessUnsafe,
}

impl ProcessModel {
    /// Return the stable lowercase string identifier for this process model.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MultiProcess => "multi-process",
            Self::InProcessUnsafe => "in-process-unsafe",
        }
    }
}

/// Explicit process and OS sandbox policy enforced by `RuntimeFactory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsolationPolicy {
    /// Default for all production entry points. Fails closed if multi-process
    /// isolation or OS sandbox enforcement is absent.
    Required {
        /// Permit W^X JIT compilation inside sandboxed renderer processes.
        allow_jit: bool,
    },
    /// Requires multi-process isolation. Accepts degraded OS sandbox (for example
    /// missing Landlock ABI) with an explicit warning and degraded report flag.
    BestEffort {
        /// Permit W^X JIT compilation inside sandboxed renderer processes.
        allow_jit: bool,
    },
    /// Explicit unsafe dev or benchmark override. Never selected by silent fallback.
    UnsafeInProcessDevOnly {
        /// Permit running pages inside the host process.
        in_process: bool,
        /// Permit spawning renderer children without applying the OS sandbox.
        disable_sandbox: bool,
        /// Permit JIT compilation inside renderer processes.
        allow_jit: bool,
    },
}

impl Default for IsolationPolicy {
    fn default() -> Self {
        Self::Required { allow_jit: false }
    }
}

impl IsolationPolicy {
    /// Strict production default (`Required { allow_jit: false }`).
    #[must_use]
    pub const fn required() -> Self {
        Self::Required { allow_jit: false }
    }

    /// Best-effort sandbox policy (`BestEffort { allow_jit: false }`).
    #[must_use]
    pub const fn best_effort() -> Self {
        Self::BestEffort { allow_jit: false }
    }

    /// Return whether JIT compilation is permitted under this policy.
    #[must_use]
    pub const fn allow_jit(self) -> bool {
        match self {
            Self::Required { allow_jit }
            | Self::BestEffort { allow_jit }
            | Self::UnsafeInProcessDevOnly { allow_jit, .. } => allow_jit,
        }
    }

    /// Return whether in-process execution is explicitly permitted.
    #[must_use]
    pub const fn allows_in_process(self) -> bool {
        matches!(
            self,
            Self::UnsafeInProcessDevOnly {
                in_process: true,
                ..
            }
        )
    }

    /// Return whether degraded sandbox enforcement is permitted.
    #[must_use]
    pub const fn allows_degraded(self) -> bool {
        matches!(self, Self::BestEffort { .. })
            || matches!(
                self,
                Self::UnsafeInProcessDevOnly {
                    disable_sandbox: true,
                    ..
                }
            )
    }

    /// Return whether renderer child processes may run with sandboxing disabled.
    #[must_use]
    pub const fn allows_unsandboxed_child(self) -> bool {
        matches!(
            self,
            Self::UnsafeInProcessDevOnly {
                disable_sandbox: true,
                ..
            }
        )
    }

    /// Return whether the host must apply the OS sandbox inside child processes.
    #[must_use]
    pub const fn should_apply_sandbox(self) -> bool {
        !self.allows_unsandboxed_child()
    }
}

/// Authoritative isolation report built from a child process's post-apply attestation
/// (or explicitly marked `InProcessUnsafe` under [`IsolationPolicy::UnsafeInProcessDevOnly`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedIsolationReport {
    /// Active process isolation model.
    pub process_model: ProcessModel,
    /// OS sandbox backend reported by the child process.
    pub backend: SandboxBackendKind,
    /// `true` only when the child process attested active OS sandbox enforcement.
    pub enforced: bool,
    /// `true` when isolation proceeded in a weaker or degraded mode.
    pub degraded: bool,
    /// Optional human-readable reason when `degraded` is `true` or `enforced` is `false`.
    pub degraded_reason: Option<String>,
    /// Whether JIT compilation is enabled inside the renderer process.
    pub allow_jit: bool,
    /// Ordered sandbox stage labels applied inside the child process.
    pub stages_applied: Vec<String>,
    /// Number of compiled `seccomp-bpf` instructions installed (Linux).
    pub seccomp_instructions: usize,
    /// Landlock ABI version enforced, if available (Linux).
    pub landlock_abi: Option<u8>,
    /// Whether macOS Seatbelt enforcement is active.
    pub seatbelt_enforced: bool,
    /// Whether Windows AppContainer token isolation is active.
    pub appcontainer_enforced: bool,
}

impl AppliedIsolationReport {
    /// Construct an explicit unsafe in-process report (never claims enforcement).
    #[must_use]
    pub fn in_process_unsafe(allow_jit: bool, reason: impl Into<String>) -> Self {
        Self {
            process_model: ProcessModel::InProcessUnsafe,
            backend: SandboxBackendKind::Unsupported,
            enforced: false,
            degraded: true,
            degraded_reason: Some(reason.into()),
            allow_jit,
            stages_applied: Vec::new(),
            seccomp_instructions: 0,
            landlock_abi: None,
            seatbelt_enforced: false,
            appcontainer_enforced: false,
        }
    }

    /// Check that this applied report satisfies `policy`, failing closed on mismatch.
    pub fn check_against_policy(&self, policy: IsolationPolicy) -> Result<(), SandboxError> {
        match policy {
            IsolationPolicy::Required { .. } => {
                if self.process_model != ProcessModel::MultiProcess {
                    return Err(SandboxError::InvalidProfile(
                        "IsolationPolicy::Required forbids in-process execution",
                    ));
                }
                if !self.enforced || self.degraded {
                    return Err(SandboxError::InvalidProfile(
                        "IsolationPolicy::Required requires non-degraded child sandbox enforcement",
                    ));
                }
                Ok(())
            }
            IsolationPolicy::BestEffort { .. } => {
                if self.process_model != ProcessModel::MultiProcess {
                    return Err(SandboxError::InvalidProfile(
                        "IsolationPolicy::BestEffort requires multi-process execution",
                    ));
                }
                Ok(())
            }
            IsolationPolicy::UnsafeInProcessDevOnly {
                in_process,
                disable_sandbox,
                ..
            } => {
                if self.process_model == ProcessModel::InProcessUnsafe && !in_process {
                    return Err(SandboxError::InvalidProfile(
                        "in-process execution not permitted by UnsafeInProcessDevOnly config",
                    ));
                }
                if !self.enforced && !disable_sandbox && !in_process {
                    return Err(SandboxError::InvalidProfile(
                        "unsandboxed child not permitted by UnsafeInProcessDevOnly config",
                    ));
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enforced_linux_report() -> AppliedIsolationReport {
        AppliedIsolationReport {
            process_model: ProcessModel::MultiProcess,
            backend: SandboxBackendKind::Linux,
            enforced: true,
            degraded: false,
            degraded_reason: None,
            allow_jit: false,
            stages_applied: vec![
                "unshare_namespaces".to_owned(),
                "install_seccomp".to_owned(),
            ],
            seccomp_instructions: 64,
            landlock_abi: Some(5),
            seatbelt_enforced: false,
            appcontainer_enforced: false,
        }
    }

    #[test]
    fn default_policy_is_required_without_jit() {
        let policy = IsolationPolicy::default();
        assert_eq!(policy, IsolationPolicy::Required { allow_jit: false });
        assert!(!policy.allow_jit());
        assert!(!policy.allows_degraded());
        assert!(!policy.allows_in_process());
        assert!(policy.should_apply_sandbox());
    }

    #[test]
    fn required_rejects_degraded_unenforced_and_in_process_reports() {
        let required = IsolationPolicy::required();
        assert!(
            enforced_linux_report()
                .check_against_policy(required)
                .is_ok()
        );

        let mut degraded = enforced_linux_report();
        degraded.degraded = true;
        degraded.degraded_reason = Some("landlock unavailable".to_owned());
        assert!(degraded.check_against_policy(required).is_err());

        let mut unenforced = enforced_linux_report();
        unenforced.enforced = false;
        assert!(unenforced.check_against_policy(required).is_err());

        let in_proc = AppliedIsolationReport::in_process_unsafe(false, "dev override");
        assert!(in_proc.check_against_policy(required).is_err());
    }

    #[test]
    fn best_effort_and_unsafe_override_matrix() {
        let best_effort = IsolationPolicy::best_effort();
        let mut degraded = enforced_linux_report();
        degraded.enforced = false;
        degraded.degraded = true;
        assert!(degraded.check_against_policy(best_effort).is_ok());

        let in_proc = AppliedIsolationReport::in_process_unsafe(false, "bench");
        assert!(in_proc.check_against_policy(best_effort).is_err());

        let unsafe_in_proc = IsolationPolicy::UnsafeInProcessDevOnly {
            in_process: true,
            disable_sandbox: true,
            allow_jit: false,
        };
        assert!(in_proc.check_against_policy(unsafe_in_proc).is_ok());
        assert!(degraded.check_against_policy(unsafe_in_proc).is_ok());
    }
}
