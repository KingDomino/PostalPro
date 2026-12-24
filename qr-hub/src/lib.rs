//! Core library for Postal Pro — PostalMate Companion & QR Hub.
//!
//! Exposes pure domain logic, QR encoding & animation math, persistent configuration,
//! clipboard retry helper, Win32/cross-platform thermal printing, PostalMate automation,
//! icon rendering, self-install/shortcut management, and the architecture-aware GitHub
//! Releases auto-updater.

pub mod clipboard;
pub mod config;
pub mod domain;
pub mod icon;
pub mod installer;
pub mod postalmate;
pub mod printer;
pub mod qr;
pub mod updater;
#[cfg(windows)]
pub mod wide;
