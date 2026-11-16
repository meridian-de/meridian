//! The desktop's groups of settings, read by its parts and written by
//! Settings and `meridian settings`.

use serde::{Deserialize, Serialize};

use crate::Group;

/// The workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Workspaces {
    /// One empty workspace always waits after the others, and an empty
    /// one goes once it is left. Otherwise there are `count`.
    pub dynamic: bool,
    pub count: u32,
}

impl Default for Workspaces {
    fn default() -> Self {
        Self {
            dynamic: true,
            count: 4,
        }
    }
}

impl Group for Workspaces {
    const NAME: &'static str = "workspaces";
}

/// Streaming this PC to a device, and another PC here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Stream {
    /// On top of pairing and the password, someone at this PC allows each
    /// device that connects. While the session is already with a stream
    /// nobody can, so reconnecting then needs unlocking here first.
    pub confirm_connections: bool,
    /// The key of the paired PC a stream last played from, which the
    /// Control Center's Stream tile connects to.
    pub last_pc: String,
    /// A stream from a PC whose workspace is not the one shown goes on
    /// playing in its preview in the overview, a few pictures a second.
    /// Without a hardware decoder, they are decoded on the processor.
    pub live_previews: bool,
}

impl Group for Stream {
    const NAME: &'static str = "stream";
}

/// Mobile data.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct MobileNetwork {
    /// The access points added in Settings. Those an operator gives out
    /// are read from the operator database and not kept here.
    pub access_points: Vec<AccessPoint>,
}

impl Group for MobileNetwork {
    const NAME: &'static str = "mobile-network";
}

/// An access point added by hand.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct AccessPoint {
    /// The country and network code of the operator it is for.
    pub operator: String,
    /// What it is listed by.
    pub name: String,
    pub apn: String,
    /// Empty for none, as the password.
    pub username: String,
    pub password: String,
}

/// What the records service keeps on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Records {
    /// The text and attachments of mail that came within this many days
    /// are kept to read without a network, up to a year; older mail's are
    /// fetched as it is opened. Every mail's headers are kept.
    pub mail_days: u32,
}

impl Records {
    pub const MOST_MAIL_DAYS: u32 = 365;
}

impl Default for Records {
    fn default() -> Self {
        Self { mail_days: 30 }
    }
}

impl Group for Records {
    const NAME: &'static str = "records";
}
