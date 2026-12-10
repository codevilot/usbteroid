use super::{
    Linux, open_usb, read,
    usbfs::{control, hub_descriptor},
};
use crate::{
    backend::{Backend, Error},
    model::{Device, Speed, same_physical_device},
    topology::{Link, Mapping, Port, PortStatus, WarmReset},
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) fn port_dir(root: &Path, hub: &str, port: &str) -> PathBuf {
    let interface = hub
        .strip_prefix("usb")
        .map_or_else(|| hub.to_owned(), |bus| format!("{bus}-0"));
    root.join(hub)
        .join(format!("{interface}:1.0/{hub}-port{port}"))
}

pub(super) fn split_port(path: &str) -> Option<(String, &str)> {
    let (bus, _) = path.split_once('-')?;
    let (parent, port) = if let Some((hub, port)) = path.rsplit_once('.') {
        (hub.to_owned(), port)
    } else {
        (format!("usb{bus}"), path.split_once('-')?.1)
    };
    port.parse::<u8>().ok().filter(|&p| p > 0)?;
    Some((parent, port))
}

const WARM_RESET: (u8, u8, u16) = (0x23, 3, 28);
const WARM_RESET_CHANGE: u16 = 0x20;

fn decode(bytes: [u8; 4], superspeed: bool) -> PortStatus {
    let status = u16::from_le_bytes([bytes[0], bytes[1]]);
    PortStatus {
        connected: status & 1 != 0,
        enabled: status & 2 != 0,
        powered: status & if superspeed { 0x200 } else { 0x100 } != 0,
        link: superspeed.then_some(match ((status >> 5) & 15) as u8 {
            0 => Link::U0,
            1 => Link::U1,
            2 => Link::U2,
            3 => Link::U3,
            4 => Link::Disabled,
            5 => Link::RxDetect,
            6 => Link::Inactive,
            7 => Link::Polling,
            8 => Link::Recovery,
            value => Link::Other(value),
        }),
        change: u16::from_le_bytes([bytes[2], bytes[3]]),
    }
}

pub(super) fn status(file: &File, number: u16, superspeed: bool) -> Result<PortStatus, Error> {
    let mut bytes = [0; 4];
    if control(file, 0xa3, 0, 0, number, &mut bytes)? != bytes.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "USB port status").into());
    }
    Ok(decode(bytes, superspeed))
}

struct Entry<'a> {
    hub: &'a Device,
    sysfs: PathBuf,
    peer: Option<PathBuf>,
    superspeed: bool,
    power: Option<bool>,
    status: Option<PortStatus>,
}

pub(super) fn inventory(backend: &Linux, devices: &[Device]) -> Vec<Port> {
    let mut entries = BTreeMap::new();
    let started = Instant::now();
    for hub in devices.iter().filter(|d| d.class == 9) {
        let Some(max) = read(&backend.root.join(&hub.path), "maxchild")
            .and_then(|count| count.parse::<u8>().ok())
        else {
            continue;
        };
        let superspeed = hub.speed.is_some_and(|speed| speed >= Speed::Super);
        let file = if started.elapsed() < Duration::from_secs(2) {
            open_usb(hub).ok()
        } else {
            None
        };
        let kind = if superspeed { 0x2a } else { 0x29 };
        let power = file
            .as_ref()
            .and_then(|file| hub_descriptor(file, kind).ok().flatten());
        for number in 1..=max {
            let dir = port_dir(&backend.root, &hub.path, &number.to_string());
            let Ok(sysfs) = fs::canonicalize(dir) else {
                continue;
            };
            let path = match hub.path.strip_prefix("usb") {
                Some(bus) => format!("{bus}-{number}"),
                None => format!("{}.{number}", hub.path),
            };
            entries.insert(
                path,
                Entry {
                    peer: fs::canonicalize(sysfs.join("peer")).ok(),
                    sysfs,
                    hub,
                    superspeed,
                    power: power
                        .as_ref()
                        .filter(|hub| number <= hub.ports)
                        .map(|hub| hub.individual_power),
                    status: file
                        .as_ref()
                        .filter(|_| started.elapsed() < Duration::from_secs(2))
                        .and_then(|file| status(file, number.into(), superspeed).ok()),
                },
            );
        }
    }
    let by_directory: BTreeMap<_, _> = entries
        .iter()
        .map(|(path, entry)| (&entry.sysfs, path))
        .collect();
    entries
        .iter()
        .map(|(path, entry)| {
            let companion = entry
                .peer
                .as_ref()
                .and_then(|peer| by_directory.get(peer))
                .copied();
            let mapping = match companion.and_then(|path| entries.get(path)) {
                Some(peer) if verified(entry, peer) => Mapping::Verified,
                Some(_) => Mapping::Inferred,
                None => Mapping::Unknown,
            };
            Port {
                path: path.clone(),
                hub: entry.hub.path.clone(),
                companion: companion.cloned(),
                mapping,
                individual_power: entry.power,
                status: entry.status,
            }
        })
        .collect()
}

fn verified(entry: &Entry<'_>, peer: &Entry<'_>) -> bool {
    peer.peer.as_ref() == Some(&entry.sysfs)
        && entry.peer.as_ref() == Some(&peer.sysfs)
        && location_agrees(&entry.sysfs, &peer.sysfs)
        && entry.hub.controller.is_some()
        && entry.hub.controller == peer.hub.controller
        && entry.hub.speed.is_some()
        && peer.hub.speed.is_some()
        && entry.superspeed != peer.superspeed
}

pub(super) fn location_agrees(first: &Path, second: &Path) -> bool {
    let location = |path| {
        read(path, "location")
            .and_then(|value| u32::from_str_radix(value.trim_start_matches("0x"), 16).ok())
            .unwrap_or(0)
    };
    location(first) == location(second)
}

pub(super) fn reset(
    backend: &Linux,
    path: &str,
    target: Option<&Device>,
) -> Result<WarmReset, Error> {
    let (parent, number) = split_port(path).ok_or(Error::TargetChanged)?;
    let index = number.parse::<u8>().map_err(io::Error::other)?;
    let snapshot = backend.snapshot()?;
    let hub = snapshot
        .iter()
        .find(|d| {
            d.path == parent && d.class == 9 && d.speed.is_some_and(|speed| speed >= Speed::Super)
        })
        .ok_or(Error::Unsupported("SuperSpeed hub required"))?;
    let _guard = backend.lock_hub(hub)?;
    let file = open_usb(hub)?;
    let dir = port_dir(&backend.root, &parent, number);
    if !dir.is_dir() {
        return Err(Error::TargetChanged);
    }
    let fresh = backend.snapshot()?;
    if !fresh.iter().any(|d| {
        d.path == hub.path
            && d.bus == hub.bus
            && d.address == hub.address
            && d.vid == hub.vid
            && d.pid == hub.pid
    }) {
        return Err(Error::TargetChanged);
    }
    let occupant = fresh.iter().find(|d| d.path == path);
    match (occupant, target) {
        (Some(current), Some(target))
            if !current.protected
                && current.bus == target.bus
                && current.address == target.address
                && same_physical_device(target, current, &fresh) => {}
        (None, None) => {}
        _ => {
            return Err(Error::Unsupported(
                "warm reset target is occupied or changed",
            ));
        }
    }
    if fresh
        .iter()
        .any(|d| d.parent.as_deref() == Some(&parent) && d.path != path && d.protected)
    {
        return Err(Error::Unsupported("protected device on the SuperSpeed hub"));
    }
    let before = status(&file, index.into(), true)?;
    if !before.powered || (target.is_none() && before.connected) {
        return Err(Error::Unsupported(
            "warm reset requires a powered, validated port",
        ));
    }
    if before.change & WARM_RESET_CHANGE != 0 {
        return Err(Error::Unsupported(
            "previous warm reset change is pending in the kernel",
        ));
    }
    let (request_type, request, feature) = WARM_RESET;
    control(&file, request_type, request, feature, index.into(), &mut [])?;
    let mut after = None;
    let mut completion_observed = false;
    for _ in 0..25 {
        std::thread::sleep(Duration::from_millis(20));
        let Ok(observed) = status(&file, index.into(), true) else {
            after = None;
            break;
        };
        after = Some(observed);
        completion_observed |= observed.change & WARM_RESET_CHANGE != 0;
        if completion_observed && operational(observed) {
            break;
        }
    }
    Ok(WarmReset {
        before,
        after,
        completion_observed,
        link_operational: after.is_some_and(operational),
    })
}

fn operational(port: PortStatus) -> bool {
    port.connected
        && port.enabled
        && matches!(port.link, Some(Link::U0 | Link::U1 | Link::U2 | Link::U3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_reciprocal_ports_even_if_numbers_differ() -> io::Result<()> {
        use std::os::unix::fs::symlink;
        let root =
            std::env::temp_dir().join(format!("usbteroid-peer-fixture-{}", std::process::id()));
        fs::create_dir(&root)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let backend = Linux {
            root,
            ..Linux::default()
        };
        let hub = |bus, path: &str, speed| Device {
            bus,
            path: path.into(),
            speed: Some(speed),
            class: 9,
            controller: Some("fixture-controller".into()),
            ..Device::default()
        };
        let hubs = [hub(1, "1-4", Speed::High), hub(2, "2-3", Speed::Super)];
        for hub in &hubs {
            fs::create_dir(backend.root.join(&hub.path))?;
            fs::write(backend.root.join(&hub.path).join("maxchild"), "5")?;
        }
        let primary = port_dir(&backend.root, "1-4", "4");
        let same_number = port_dir(&backend.root, "2-3", "4");
        let actual_peer = port_dir(&backend.root, "2-3", "5");
        for directory in [&primary, &same_number, &actual_peer] {
            fs::create_dir_all(directory)?;
        }
        symlink(&actual_peer, primary.join("peer"))?;
        assert_eq!(inventory(&backend, &hubs)[0].mapping, Mapping::Inferred);
        symlink(&primary, actual_peer.join("peer"))?;
        let ports = inventory(&backend, &hubs);
        assert_eq!(ports[0].mapping, Mapping::Verified);
        assert_eq!(ports[0].companion.as_deref(), Some("2-3.5"));
        assert_eq!(ports[1].mapping, Mapping::Unknown);
        fs::write(actual_peer.join("location"), "0x100")?;
        assert_eq!(inventory(&backend, &hubs)[0].mapping, Mapping::Inferred);
        Ok(())
    }

    #[test]
    fn warm_reset_request_and_status_are_independent() {
        assert_eq!(WARM_RESET, (0x23, 3, 28));
        let waiting = decode([0xa0, 2, 0x20, 0], true);
        assert_eq!(waiting.link, Some(Link::RxDetect));
        assert!(waiting.powered);
        assert_eq!(waiting.change & WARM_RESET_CHANGE, WARM_RESET_CHANGE);
        assert!(!operational(waiting));
        assert!(operational(decode([3, 2, 0, 0], true)));
    }
}
