//! Cross-OS `winit` application handler and coalesced event-loop launcher for the desktop shell.

mod file_dialogs;
mod handler;
mod lifecycle;
mod overlay_click;
mod page_area;
mod page_focus;
mod page_mouse;
mod pointer;

pub use crate::app_windows::ShellLaunchConfig;
pub use handler::{ShellApp, run_desktop_shell};
