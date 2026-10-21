//! What the Control Center drawn by the toolkit shares with the rest of
//! the shell: the system services it reads over D-Bus, its layout, the
//! OSD, alerts, and the notification server with its banners.

pub(crate) mod alerts;
pub(crate) mod bus;
pub(crate) mod layout;
pub mod notifications;
pub(crate) mod osd;
