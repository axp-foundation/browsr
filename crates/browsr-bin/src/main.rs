//! Standalone AXP-native browser CLI entrypoint.

#![cfg_attr(
    all(feature = "desktop", not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

fn main() -> std::process::ExitCode {
    browsr_bin::run()
}
