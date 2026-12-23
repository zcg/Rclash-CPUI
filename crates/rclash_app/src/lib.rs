//! Rclash desktop application built on CPUI (CPU-rendered immediate-mode UI).
//!
//! The legacy GPUI and Rune UI stacks have been removed; all desktop rendering now
//! goes through CPUI while business logic stays in `rclash_state` / `rclash_core`
//! and I/O stays in `rclash_backend`.

pub mod app;
pub mod client;
pub mod managed;
pub mod platform;
pub mod theme;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod updater;
pub mod views;

#[cfg(any(target_os = "android", target_os = "ios"))]
pub mod mobile;
