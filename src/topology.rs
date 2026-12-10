use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Mapping {
    Verified,
    Inferred,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Link {
    U0,
    U1,
    U2,
    U3,
    Disabled,
    RxDetect,
    Inactive,
    Polling,
    Recovery,
    Other(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PortStatus {
    pub connected: bool,
    pub enabled: bool,
    pub powered: bool,
    pub link: Option<Link>,
    pub change: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Port {
    pub path: String,
    pub hub: String,
    pub companion: Option<String>,
    pub mapping: Mapping,
    pub individual_power: Option<bool>,
    pub status: Option<PortStatus>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WarmReset {
    pub before: PortStatus,
    pub after: Option<PortStatus>,
    pub completion_observed: bool,
    pub link_operational: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct PowerTiming {
    pub off: std::time::Duration,
    pub settle: std::time::Duration,
    pub usb3_first: bool,
}

impl Default for PowerTiming {
    fn default() -> Self {
        Self {
            off: std::time::Duration::from_secs(15),
            settle: std::time::Duration::from_secs(10),
            usb3_first: true,
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct PowerEvidence {
    pub off_observed: bool,
    pub on_observed: bool,
    pub affected_ports: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PowerStep {
    Usb2Off,
    Usb3Off,
    Hold,
    Usb3On,
    Usb2On,
}

pub(crate) fn cycle<E>(
    usb3_first: bool,
    mut apply: impl FnMut(PowerStep) -> Result<(), E>,
) -> Result<(), E> {
    use PowerStep::*;
    let off = apply(Usb2Off)
        .and_then(|()| apply(Usb3Off))
        .and_then(|()| apply(Hold));
    let (first, second) = if usb3_first {
        (Usb3On, Usb2On)
    } else {
        (Usb2On, Usb3On)
    };
    let first = apply(first);
    let second = apply(second);
    first.and(second).and(off)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentAction {
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttachmentEvent {
    pub path: String,
    pub action: AttachmentAction,
}

pub trait AttachmentEvents {
    /// Drain a bounded batch. Errors indicate missing or incomplete evidence.
    fn drain(&self) -> Result<Vec<AttachmentEvent>, crate::backend::Error>;
}

pub(crate) fn downstream(hub: &str, path: &str) -> bool {
    if let Some(bus) = hub.strip_prefix("usb") {
        return path
            .split_once('-')
            .is_some_and(|(prefix, _)| prefix == bus);
    }
    path.strip_prefix(hub)
        .is_some_and(|suffix| suffix.starts_with('.'))
}

#[derive(Debug, Serialize)]
pub struct Attachment {
    pub path: String,
    pub hub: Option<String>,
    pub root: String,
    pub bus: u16,
    pub device_number: u16,
    pub vid: u16,
    pub pid: u16,
    pub speed_mbps: Option<f64>,
    pub advertised_mbps: Option<f64>,
}

impl From<&crate::model::Device> for Attachment {
    fn from(device: &crate::model::Device) -> Self {
        Self {
            path: device.path.clone(),
            hub: device.parent.clone(),
            root: device.root.clone(),
            bus: device.bus,
            device_number: device.address,
            vid: device.vid,
            pid: device.pid,
            speed_mbps: device.speed.map(crate::model::Speed::mbps),
            advertised_mbps: device.advertised.map(crate::model::Speed::mbps),
        }
    }
}
