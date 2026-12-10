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

pub(crate) fn same_attachment(a: &Device, b: &Device) -> bool {
    a.path == b.path
        && a.bus == b.bus
        && a.address == b.address
        && (a.vid, a.pid, &a.serial, a.speed, &a.drivers)
            == (b.vid, b.pid, &b.serial, b.speed, &b.drivers)
}

pub(crate) fn changed_attachments(
    before: &[Device],
    after: &[Device],
    includes: impl Fn(&Device) -> bool,
) -> std::collections::BTreeSet<String> {
    fn index<'a>(
        devices: &'a [Device],
        includes: &impl Fn(&Device) -> bool,
    ) -> std::collections::BTreeMap<&'a str, &'a Device> {
        devices
            .iter()
            .filter(|d| includes(d))
            .map(|d| (d.path.as_str(), d))
            .collect()
    }
    let before = index(before, &includes);
    let after = index(after, &includes);
    before
        .keys()
        .chain(after.keys())
        .filter(|path| {
            !before
                .get(*path)
                .zip(after.get(*path))
                .is_some_and(|(a, b)| same_attachment(a, b))
        })
        .map(|path| (*path).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_diff_detects_replacement_and_reenumeration() {
        let device = |path: &str, address, serial: &str| Device {
            path: path.into(),
            address,
            serial: Some(serial.into()),
            ..Device::default()
        };
        let before = [
            device("1-1", 2, "original"),
            device("1-2", 3, "same"),
            device("1-3", 4, "removed"),
        ];
        let after = [
            device("1-1", 2, "replacement"),
            device("1-2", 5, "same"),
            device("1-4", 6, "added"),
        ];
        let changes = changed_attachments(&before, &after, |d| d.path != "1-1");
        assert_eq!(
            changes.into_iter().collect::<Vec<_>>(),
            ["1-2", "1-3", "1-4"]
        );
        assert!(changed_attachments(&before, &after, |_| true).contains("1-1"));
        assert!(changed_attachments(&before, &before, |_| true).is_empty());
    }
}
