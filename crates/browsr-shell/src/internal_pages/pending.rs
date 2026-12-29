//! Authoritative pending-command tracking for `browsr://` internal pages.

use std::time::Instant;

use browsr_proto::ShellControlCommand;

use super::actions::InternalHitTarget;

/// Tracks an in-flight authoritative host command awaiting `HostEvent` reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCommand {
    /// Monotonic command identifier assigned by the shell control sender.
    pub command_id: u64,
    /// Internal page target that originated the command.
    pub target: InternalHitTarget,
    /// Optional URI expected once the host acknowledges navigation.
    pub expected_uri: Option<String>,
    /// Authoritative host state revision when the command was dispatched.
    pub base_revision: u64,
    /// Monotonic timestamp when the command was queued.
    pub sent_at: Instant,
}

/// Authoritative result of dispatching an internal-page user action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalActionOutcome {
    /// Whether the internal page or chrome needs a redraw.
    pub redraw: bool,
    /// Privileged host command to send over `ControlSender`, if host-owned.
    pub command: Option<ShellControlCommand>,
    /// Additional follow-up host commands to send after `command` (e.g. onboarding completion navigate).
    pub extra_commands: Vec<ShellControlCommand>,
    /// In-flight pending tracker for host-owned commands (zero pre-ack shadow mutation).
    pub pending: Option<PendingCommand>,
}
