//! meridian-keyring: the session's secret store. Apps reach it through the
//! Secret Service on the session bus, ssh through its agent socket, and
//! the login through its control socket.

#![expect(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    reason = "a library for the daemon and its tests only, not published"
)]

pub mod agent;
pub mod askpass;
pub mod control;
pub mod crypto;
pub mod dh;
pub mod exchange;
pub mod format;
pub mod keyring;
mod prompt;
pub mod prompter;
pub mod service;
pub mod sessions;
pub mod ssh;
pub mod store;
pub mod sys;
mod unlocking;
