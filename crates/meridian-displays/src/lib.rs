//! How Meridian's displays are laid out and kept: the layouts kept for each
//! set of displays, how a new setup of them is worked out, a client that
//! sets them up, and the command that drives it.

pub mod arrangement;
pub mod client;
pub mod command;
pub mod eight_bit;
pub mod hdr_peak;
pub mod layouts;
mod protocols;
