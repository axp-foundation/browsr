//! Object-safe persistence and dispatcher ports decouple `browsr-app` from `browsr-store`.

use std::future::Future;
use std::pin::Pin;

use serde_json::Value;

use crate::command::{BrowserCommand, BrowserQuery, CommandContext, QueryResponse};
use crate::error::AppError;
use crate::receipt::ExecutionReceipt;

/// Narrow persistence port implemented by `browsr-host` over `browsr-store`.
///
/// `browsr-app` never depends on `browsr-store` or writes durable files directly.
pub trait PersistencePort: Send + Sync {
    /// Persist a validated setting key/value pair inside an atomic transaction.
    fn put_setting(&self, key: &str, value: &Value) -> Result<(), AppError>;
    /// Reset all persisted setting overrides.
    fn clear_settings(&self) -> Result<(), AppError>;
    /// Enable or disable a persisted extension record by `id`.
    fn set_extension_enabled(&self, id: &str, enabled: bool) -> Result<(), AppError>;
}

/// Boxed `Send` future returned by object-safe [`AppDispatcher`] methods.
pub type AppFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, AppError>> + Send + 'a>>;

/// Unified command/query execution boundary shared by GUI, AXP, and CLI adapters.
pub trait AppDispatcher: Send + Sync {
    /// Execute a single typed [`BrowserCommand`] under `ctx` guards.
    fn execute<'a>(
        &'a self,
        cmd: BrowserCommand,
        ctx: CommandContext,
    ) -> AppFuture<'a, ExecutionReceipt>;

    /// Execute a side-effect-free [`BrowserQuery`].
    fn query<'a>(&'a self, q: BrowserQuery) -> AppFuture<'a, QueryResponse>;
}
