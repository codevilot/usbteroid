use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Speed {
    Low,
    Full,
    High,
    Super,
    SuperPlus,
    SuperPlus2x2,
}

impl Speed {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "1.5" => Some(Self::Low),
            "12" => Some(Self::Full),
            "480" => Some(Self::High),
            "5000" => Some(Self::Super),
            "10000" => Some(Self::SuperPlus),
            "20000" => Some(Self::SuperPlus2x2),
            _ => None,
        }
    }

    pub fn mbps(self) -> f64 {
        match self {
            Self::Low => 1.5,
            Self::Full => 12.,
            Self::High => 480.,
            Self::Super => 5000.,
            Self::SuperPlus => 10000.,
            Self::SuperPlus2x2 => 20000.,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Device {
    pub path: String,
    pub bus: u16,
    pub address: u16,
    pub vid: u16,
    pub pid: u16,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    #[serde(skip)]
    pub serial: Option<String>,
    pub class: u8,
    pub subclass: Option<u8>,
    pub protocol: Option<u8>,
    pub usb_release: Option<u16>,
    pub interface_classes: Vec<u8>,
    pub speed: Option<Speed>,
    pub advertised: Option<Speed>,
    pub parent: Option<String>,
    pub companion: Option<String>,
    pub root: String,
    pub controller: Option<String>,
    pub drivers: Vec<String>,
    pub power_state: Option<String>,
    pub urb_count: Option<u64>,
    pub protected: bool,
}

impl Device {
    pub(crate) fn identity(&self) -> Option<(u16, u16, &str)> {
        Some((
            self.vid,
            self.pid,
            self.serial.as_deref().filter(|s| !s.is_empty())?,
        ))
    }

    pub(crate) fn tracks(&self, after: &Device) -> bool {
        self.identity().is_some()
            && self.identity() == after.identity()
            && (self.path == after.path
                || (self.controller.is_some()
                    && self.controller == after.controller
                    && self.companion.as_deref() == Some(&after.path)))
    }
}

pub fn same_physical_device(before: &Device, after: &Device, snapshot: &[Device]) -> bool {
    before.tracks(after)
        && snapshot
            .iter()
            .filter(|d| d.identity() == after.identity())
            .take(2)
            .count()
            == 1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    Healthy,
    Degraded,
    Disconnected,
    Unstable,
    Recovering,
    Recovered,
    Protected,
    Unsupported,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Confidence {
    Unknown,
    Low,
    Medium,
    High,
    Confirmed,
}
