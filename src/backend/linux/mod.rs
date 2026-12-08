mod uevent;
pub mod usbmon;

use crate::{
    backend::{Backend, Capabilities, Error, Support},
    model::{Device, Speed, same_physical_device},
    recovery::Action,
};
use std::{
    fs, io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub struct Linux {
    root: PathBuf,
    events: Option<uevent::Socket>,
}

impl Default for Linux {
    fn default() -> Self {
        Self {
            root: "/sys/bus/usb/devices".into(),
            events: None,
        }
    }
}

impl Linux {
    pub fn subscribe(&mut self) -> Result<(), Error> {
        self.events = Some(uevent::Socket::open()?);
        Ok(())
    }
}

fn read(path: &Path, name: &str) -> Option<String> {
    fs::read_to_string(path.join(name))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn decimal<T: std::str::FromStr>(path: &Path, name: &str) -> Option<T> {
    read(path, name)?.parse().ok()
}

fn hex(path: &Path, name: &str) -> Option<u16> {
    u16::from_str_radix(&read(path, name)?, 16).ok()
}

fn link_name(path: &Path) -> Option<String> {
    Some(fs::read_link(path).ok()?.file_name()?.to_str()?.to_owned())
}

fn device(path: &Path) -> Option<Device> {
    let name = path.file_name()?.to_str()?.to_owned();
    let bus = decimal(path, "busnum")?;
    let address = decimal(path, "devnum")?;
    let root = format!("usb{bus}");
    let parent = if name == root {
        None
    } else {
        Some(
            name.rsplit_once('.')
                .map_or_else(|| root.clone(), |(p, _)| p.to_owned()),
        )
    };
    let class = u8::try_from(hex(path, "bDeviceClass")?).ok()?;
    let mut drivers = Vec::new();
    let mut interface_classes = Vec::new();
    let mut video_only = true;
    let interface_prefix = format!("{name}:");
    for entry in fs::read_dir(path).ok()?.flatten() {
        let interface = entry.path();
        if !interface
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(&interface_prefix))
        {
            continue;
        }
        let interface_class = hex(&interface, "bInterfaceClass").and_then(|c| u8::try_from(c).ok());
        let driver = link_name(&interface.join("driver"));
        video_only &= interface_class == Some(14) && driver.as_deref() == Some("uvcvideo");
        if let Some(class) = interface_class {
            interface_classes.push(class);
        }
        if let Some(driver) = driver {
            drivers.push(driver);
        }
    }
    drivers.sort_unstable();
    drivers.dedup();
    interface_classes.sort_unstable();
    interface_classes.dedup();
    let companion = fs::canonicalize(path).ok().and_then(|canonical| {
        let parent = canonical.parent()?;
        let port = name.rsplit(['-', '.']).next()?;
        let peer = fs::canonicalize(parent.join(format!(
            "{parent_name}:1.0/{parent_name}-port{port}/peer",
            parent_name = parent.file_name()?.to_str()?
        )))
        .ok()?;
        let peer_port = peer.file_name()?.to_str()?;
        let (hub, port) = peer_port.rsplit_once("-port")?;
        Some(if let Some(bus) = hub.strip_prefix("usb") {
            format!("{bus}-{port}")
        } else {
            format!("{hub}.{port}")
        })
    });
    let controller = fs::canonicalize(path).ok().and_then(|p| {
        let root = p
            .ancestors()
            .find(|a| a.file_name().is_some_and(|n| n == root.as_str()))?;
        Some(root.parent()?.file_name()?.to_str()?.to_owned())
    });
    let usb_release =
        fs::read(path.join("descriptors"))
            .ok()
            .and_then(|bytes| match bytes.as_slice() {
                [18, 1, low, high, ..] => Some(u16::from_le_bytes([*low, *high])),
                _ => None,
            });
    Some(Device {
        path: name,
        bus,
        address,
        root,
        parent,
        controller,
        class,
        usb_release,
        companion,
        vid: hex(path, "idVendor")?,
        pid: hex(path, "idProduct")?,
        manufacturer: read(path, "manufacturer"),
        product: read(path, "product"),
        serial: read(path, "serial"),
        speed: read(path, "speed").as_deref().and_then(Speed::parse),
        subclass: hex(path, "bDeviceSubClass").and_then(|c| u8::try_from(c).ok()),
        protocol: hex(path, "bDeviceProtocol").and_then(|c| u8::try_from(c).ok()),
        protected: !matches!(class, 0 | 14) || !video_only || interface_classes.is_empty(),
        interface_classes,
        drivers,
        power_state: read(path, "power/runtime_status"),
        urb_count: decimal(path, "urbnum"),
        advertised: None,
    })
}

fn open_usb(device: &Device) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(format!(
            "/dev/bus/usb/{:03}/{:03}",
            device.bus, device.address
        ))
}

impl Backend for Linux {
    fn snapshot(&self) -> Result<Vec<Device>, Error> {
        let mut devices: Vec<_> = fs::read_dir(&self.root)?
            .filter_map(Result::ok)
            .filter_map(|entry| device(&entry.path()))
            .collect();
        devices.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Ok(devices)
    }

    fn capabilities(&self, device: Option<&Device>) -> Capabilities {
        use Support::*;
        Capabilities {
            discovery: if self.root.is_dir() {
                Supported
            } else {
                Unsupported
            },
            events: if self.events.is_some() {
                Supported
            } else {
                match uevent::Socket::open() {
                    Ok(_) => Supported,
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => PermissionRequired,
                    Err(_) => Unknown,
                }
            },
            device_reset: match device {
                Some(d) if d.protected => Unsupported,
                Some(d) => match open_usb(d) {
                    Ok(_) => Supported,
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => PermissionRequired,
                    Err(_) => Unknown,
                },
                None => Unknown,
            },
            port_reset: Unsupported,
            power_cycle: Unsupported,
            urb_counter: if device.is_some_and(|d| d.urb_count.is_some()) {
                Supported
            } else {
                Unknown
            },
            usbmon: usbmon::support(),
            kernel_log: Unsupported,
            ftrace: Unsupported,
            xhci_trace: Unsupported,
        }
    }

    fn wait(&mut self, timeout: Duration) -> Result<bool, Error> {
        let events = self
            .events
            .as_ref()
            .ok_or(Error::Unsupported("netlink subscription"))?;
        let start = Instant::now();
        if !events.wait(timeout)? {
            return Ok(false);
        }
        // Removal uevents precede sysfs teardown. Coalesce the USB/interface burst
        // for a fixed interval while respecting the caller's observation deadline.
        let window = timeout
            .saturating_sub(start.elapsed())
            .min(Duration::from_millis(35));
        let settle = Instant::now();
        while let Some(remaining) = window.checked_sub(settle.elapsed()) {
            if !events.wait(remaining)? {
                break;
            }
        }
        Ok(true)
    }

    fn recover(&mut self, target: &Device, action: Action) -> Result<(), Error> {
        if action != Action::DeviceReset || target.protected {
            return Err(Error::Unsupported("native recovery action"));
        }
        let file = open_usb(target)?;
        // flock uses a borrowed descriptor. Closing it releases this cross-process lock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let snapshot = self.snapshot()?;
        if !snapshot.iter().any(|d| {
            !d.protected
                && d.bus == target.bus
                && d.address == target.address
                && d.path == target.path
                && same_physical_device(target, d, &snapshot)
        }) {
            return Err(Error::TargetChanged);
        }
        // USBDEVFS_RESET is _IO('U', 20) on Linux x86_64 and aarch64.
        // The file owns a valid usbfs descriptor throughout the argument-free ioctl.
        let result = unsafe { libc::ioctl(file.as_raw_fd(), 0x5514) };
        if result < 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
}
