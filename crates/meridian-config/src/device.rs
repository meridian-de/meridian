/// The kind of device Meridian runs on, which some defaults differ by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Device {
    Tablet,
    Laptop,
    #[default]
    Desktop,
}

impl Device {
    /// Held in the hand, with a power button that turns the screen off and
    /// on.
    pub fn handheld(self) -> bool {
        self == Self::Tablet
    }

    pub const ALL: [Self; 3] = [Self::Tablet, Self::Laptop, Self::Desktop];

    pub fn name(self) -> &'static str {
        match self {
            Self::Tablet => "tablet",
            Self::Laptop => "laptop",
            Self::Desktop => "desktop",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|device| device.name() == name)
    }

    /// What a machine is whose chassis hostnamed tells as `chassis`: a
    /// handset counts as a tablet, a convertible as a laptop, and a server,
    /// a virtual machine or anything not told as a desktop.
    pub fn of_chassis(chassis: &str) -> Self {
        match chassis {
            "handset" | "tablet" => Self::Tablet,
            "laptop" | "convertible" => Self::Laptop,
            _ => Self::Desktop,
        }
    }
}
