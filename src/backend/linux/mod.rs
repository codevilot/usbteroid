mod descriptors;
mod ports;
mod power;
mod probe;
mod rebind;
mod uevent;
mod usbfs;
pub mod usbmon;

use crate::{
    backend::{Backend, Capabilities, Error, Support},
    model::{Device, Speed, same_physical_device},
    recovery::Action,
};
use std::{
    collections::BTreeMap,
    ffi::CString,
    fs, io,
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant},
};

const REALSENSE_D405: (u16, u16) = (0x8086, 0x0b5b);
type D405SerialLookup = Box<dyn Fn() -> BTreeMap<String, String> + Send + Sync>;

/// Defer common termination signals on the calling thread until scoped cleanup completes.
pub fn with_recovery_signals_blocked<T>(operation: impl FnOnce() -> T) -> io::Result<T> {
    let _signals = power::SignalMask::block()?;
    Ok(operation())
}

pub struct Linux {
    root: PathBuf,
    events: Option<uevent::Socket>,
    power_target: Option<String>,
    trace: OnceLock<(Support, Vec<crate::backend::TraceFormat>)>,
    d405_serial_lookup: Option<D405SerialLookup>,
    recovery_vendor: Option<(String, u16, u16)>,
}

impl Default for Linux {
    fn default() -> Self {
        Self {
            root: "/sys/bus/usb/devices".into(),
            events: None,
            power_target: None,
            trace: OnceLock::new(),
            d405_serial_lookup: None,
            recovery_vendor: None,
        }
    }
}

impl Linux {
    /// Use an optional RealSense SDK serial lookup keyed by Linux USB port path.
    ///
    /// The callback must return a fresh mapping and omit ambiguous devices.
    /// It is called only when an eligible D405 has no USB serial.
    pub fn with_d405_serial_lookup(
        mut self,
        lookup: impl Fn() -> BTreeMap<String, String> + Send + Sync + 'static,
    ) -> Self {
        self.d405_serial_lookup = Some(Box::new(lookup));
        self
    }

    /// Authorize a single isolated experiment selected by the caller.
    pub fn authorize_power_experiment(&mut self, path: &str) {
        self.power_target = Some(path.to_owned());
    }

    fn fill_d405_serials(&self, devices: &mut [Device]) {
        let Some(lookup) = self.d405_serial_lookup.as_ref() else {
            return;
        };
        if !devices.iter().any(needs_d405_serial) {
            return;
        }
        let serials = lookup();
        for device in devices
            .iter_mut()
            .filter(|device| needs_d405_serial(device))
        {
            if let Some(serial) = serials.get(&device.path).map(|s| s.trim())
                && !serial.is_empty()
            {
                device.serial = Some(format!("realsense-sdk:{serial}"));
            }
        }
    }

    pub fn allow_unbound_vendor_device(&mut self, path: String, vid: u16, pid: u16) {
        self.recovery_vendor = Some((path, vid, pid));
    }

    fn apply_vendor_opt_in(&self, devices: &mut [Device]) {
        let Some((path, vid, pid)) = &self.recovery_vendor else {
            return;
        };
        if let Some(device) = devices
            .iter_mut()
            .find(|d| &d.path == path && (d.vid, d.pid) == (*vid, *pid))
            && matches!(device.class, 0 | 0xff)
            && device.interface_classes == [0xff]
            && device.drivers.is_empty()
        {
            // Also reject an interface for which the class could not be read.
            let sysfs = self.root.join(path);
            if let Ok(mut entries) = fs::read_dir(sysfs) {
                let prefix = format!("{path}:");
                let valid = entries.all(|entry| {
                    entry.is_ok_and(|entry| {
                        !entry.file_name().to_string_lossy().starts_with(&prefix)
                            || (hex(&entry.path(), "bInterfaceClass") == Some(0xff)
                                && !entry.path().join("driver").is_symlink())
                    })
                });
                device.protected = !valid;
            }
        }
    }

    fn lock_hub(&self, hub: &Device) -> io::Result<fs::File> {
        let directory = fs::File::open(self.root.join(&hub.path))?;
        lock(&directory)?;
        Ok(directory)
    }

    pub fn subscribe(&mut self) -> Result<(), Error> {
        self.events = Some(uevent::Socket::open()?);
        Ok(())
    }
}

fn needs_d405_serial(device: &Device) -> bool {
    (device.vid, device.pid) == REALSENSE_D405 && !device.protected && device.serial.is_none()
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
    let vid = hex(path, "idVendor")?;
    let pid = hex(path, "idProduct")?;
    // The D405 uses a composite device descriptor for its UVC interfaces.
    let supported_video_class =
        matches!(class, 0 | 14) || (class == 0xef && (vid, pid) == REALSENSE_D405);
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
        let hub = parent.file_name()?.to_str()?;
        let interface = hub
            .strip_prefix("usb")
            .map_or_else(|| hub.to_owned(), |bus| format!("{bus}-0"));
        let peer =
            fs::canonicalize(parent.join(format!("{interface}:1.0/{hub}-port{port}/peer"))).ok()?;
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
        vid,
        pid,
        manufacturer: read(path, "manufacturer"),
        product: read(path, "product"),
        serial: read(path, "serial"),
        speed: read(path, "speed").as_deref().and_then(Speed::parse),
        subclass: hex(path, "bDeviceSubClass").and_then(|c| u8::try_from(c).ok()),
        protocol: hex(path, "bDeviceProtocol").and_then(|c| u8::try_from(c).ok()),
        protected: !supported_video_class || !video_only || interface_classes.is_empty(),
        interface_classes,
        drivers,
        power_state: read(path, "power/runtime_status"),
        urb_count: decimal(path, "urbnum"),
        advertised: fs::read(path.join("bos_descriptors"))
            .ok()
            .as_deref()
            .and_then(descriptors::advertised_speed),
    })
}

fn usb_path(device: &Device) -> String {
    format!("/dev/bus/usb/{:03}/{:03}", device.bus, device.address)
}

fn usb_access(device: &Device) -> io::Result<()> {
    path_access(Path::new(&usb_path(device)), libc::R_OK | libc::W_OK)
}

fn path_access(path: &Path, mode: libc::c_int) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
    // Checking access without opening usbfs avoids waking a suspended device.
    // The NUL-terminated path remains valid throughout faccessat.
    if unsafe { libc::faccessat(libc::AT_FDCWD, path.as_ptr(), mode, libc::AT_EACCESS) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn open_usb(device: &Device) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(usb_path(device))
}

fn lock(file: &fs::File) -> io::Result<()> {
    // Closing the owned descriptor releases this advisory cross-process lock.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Backend for Linux {
    fn recovery_interrupted(&self) -> bool {
        power::interrupted()
    }

    fn attachment_events(&self) -> Result<Box<dyn crate::topology::AttachmentEvents>, Error> {
        Ok(Box::new(uevent::Socket::open()?))
    }

    fn ports(&self, devices: &[Device]) -> Result<Vec<crate::topology::Port>, Error> {
        Ok(ports::inventory(self, devices))
    }

    fn warm_reset_supported(&self, device: &Device) -> bool {
        cfg!(any(target_arch = "aarch64", target_arch = "x86_64"))
            && !device.protected
            && device.identity().is_some()
            && device.speed.is_some_and(|speed| speed >= Speed::Super)
    }

    fn warm_reset(
        &mut self,
        path: &str,
        target: Option<&Device>,
    ) -> Result<crate::topology::WarmReset, Error> {
        ports::reset(self, path, target)
    }

    fn single_port_cycle(
        &mut self,
        target: &Device,
        timing: crate::topology::PowerTiming,
        evidence: &mut crate::topology::PowerEvidence,
    ) -> Result<(), Error> {
        power::single(self, target, timing, evidence)
    }

    fn companion_cycle(
        &mut self,
        target: &Device,
        timing: crate::topology::PowerTiming,
        evidence: &mut crate::topology::PowerEvidence,
    ) -> Result<(), Error> {
        if target.protected {
            return Err(Error::Unsupported("protected USB device"));
        }
        power::run(self, target, timing, Some(evidence))
    }

    fn communication_errors(
        &self,
        device: &Device,
        duration: Duration,
    ) -> Result<Option<u64>, Error> {
        if usbmon::support() != Support::Supported {
            return Ok(None);
        }
        let (capture, _, truncated) = usbmon::capture_recovery(duration)?;
        if truncated || capture.address_limit_reached {
            return Ok(None);
        }
        let after = self.snapshot()?;
        if !after.iter().any(|d| {
            d.path == device.path
                && d.bus == device.bus
                && d.address == device.address
                && d.speed == device.speed
                && same_physical_device(device, d, &after)
        }) {
            return Ok(None);
        }
        Ok(capture
            .finish()
            .get(&(device.bus, device.address))
            .map(|stats| stats.errors))
    }

    fn advertised_speed(&self, device: &Device) -> Option<Speed> {
        device.advertised.or_else(|| {
            if device.usb_release.is_none_or(|release| release < 0x0201) {
                return None;
            }
            let file = open_usb(device).ok()?;
            let mut header = [0; 5];
            if usbfs::control(&file, 0x80, 6, 15 << 8, 0, &mut header).ok()? != header.len() {
                return None;
            }
            let length = u16::from_le_bytes([header[2], header[3]]) as usize;
            if header[..2] != [5, 15] || !(5..=4096).contains(&length) {
                return None;
            }
            let mut bos = vec![0; length];
            let bytes = usbfs::control(&file, 0x80, 6, 15 << 8, 0, &mut bos).ok()?;
            let fresh = self.snapshot().ok()?;
            if !fresh
                .iter()
                .any(|d| crate::model::same_attachment(device, d))
            {
                return None;
            }
            descriptors::advertised_speed(bos.get(..bytes)?)
        })
    }

    fn snapshot(&self) -> Result<Vec<Device>, Error> {
        let mut devices: Vec<_> = fs::read_dir(&self.root)?
            .filter_map(Result::ok)
            .filter_map(|entry| device(&entry.path()))
            .collect();
        self.fill_d405_serials(&mut devices);
        self.apply_vendor_opt_in(&mut devices);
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
                _ if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) => Unsupported,
                Some(d) if d.protected || d.identity().is_none() => Unsafe,
                Some(d) => match usb_access(d) {
                    Ok(_) => Supported,
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => PermissionRequired,
                    Err(_) => Unknown,
                },
                None => Unknown,
            },
            driver_rebind: rebind::support(device),
            hub_recovery: Unsafe,
            port_reset: Unsupported,
            power_cycle: probe::port_power(&self.root, device),
            urb_counter: if device.is_some_and(|d| d.urb_count.is_some()) {
                Supported
            } else {
                Unknown
            },
            usbmon: usbmon::support(),
            kernel_log: Unsupported,
            ftrace: Unsupported,
            xhci_trace: self.trace.get_or_init(probe::xhci_formats).0,
        }
    }

    fn sample_payload(&self, device: &Device) -> Result<Option<u64>, Error> {
        if usbmon::support() != Support::Supported {
            return Ok(None);
        }
        let (capture, _, truncated) = usbmon::capture(Duration::from_secs(1))?;
        let after = self.snapshot()?;
        let stable = after.iter().any(|d| {
            d.path == device.path
                && d.bus == device.bus
                && d.address == device.address
                && d.speed == device.speed
                && same_physical_device(device, d, &after)
        });
        if !stable || truncated || capture.address_limit_reached {
            return Ok(None);
        }
        Ok(capture
            .finish()
            .get(&(device.bus, device.address))
            .map(|stats| stats.payload_bytes))
    }

    fn controller_kind(&self, device: &Device) -> Option<&'static str> {
        let root = fs::canonicalize(self.root.join(&device.root)).ok()?;
        let driver = link_name(&root.parent()?.join("driver"))?;
        Some(match driver.as_str() {
            "xhci_hcd" | "xhci-pci" => "xhci",
            "tegra-xusb" => "tegra-xusb",
            "ehci-pci" | "ehci-platform" => "ehci",
            "vhci_hcd" => "usbip-vhci",
            "dummy_hcd" => "dummy-hcd",
            _ => "other",
        })
    }

    fn trace_formats(&self) -> Vec<crate::backend::TraceFormat> {
        self.trace.get_or_init(probe::xhci_formats).1.clone()
    }

    fn wait(&mut self, timeout: Duration) -> Result<bool, Error> {
        let Some(events) = &self.events else {
            let interval = Duration::from_secs(2);
            std::thread::sleep(timeout.min(interval));
            return Ok(timeout >= interval);
        };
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

    fn communication_fault(&self, device: &Device, duration: Duration) -> Result<bool, Error> {
        if usbmon::support() != Support::Supported {
            return Ok(false);
        }
        let (capture, _, truncated) = usbmon::capture_recovery(duration)?;
        if truncated || capture.address_limit_reached {
            return Ok(false);
        }
        let after = self.snapshot()?;
        let stable = after.iter().any(|d| {
            d.speed == device.speed
                && d.path == device.path
                && d.bus == device.bus
                && d.address == device.address
                && !d.protected
                && same_physical_device(device, d, &after)
        });
        let stats = capture.finish();
        let has_fault = |d: &Device| {
            stats
                .get(&(d.bus, d.address))
                .is_some_and(probe::communication_fault)
        };
        let shared_fault = after.iter().any(|d| {
            d.path != device.path && d.parent.is_some() && d.parent == device.parent && has_fault(d)
        });
        Ok(stable && has_fault(device) && !shared_fault)
    }

    fn recover(&mut self, target: &Device, action: Action) -> Result<(), Error> {
        if target.protected {
            return Err(Error::Unsupported("protected USB device"));
        }
        if action == Action::PowerCycle {
            if self.power_target.as_deref() != Some(&target.path) {
                return Err(Error::Unsupported(
                    "isolated port power experiment requires approval",
                ));
            }
            return power::run(
                self,
                target,
                crate::topology::PowerTiming {
                    off: Duration::from_millis(250),
                    settle: Duration::ZERO,
                    usb3_first: true,
                },
                None,
            );
        }
        let hubs = self.snapshot()?;
        let _hub_lock = target
            .parent
            .as_ref()
            .and_then(|parent| hubs.iter().find(|d| &d.path == parent))
            .map(|hub| self.lock_hub(hub))
            .transpose()?;
        if action == Action::DriverRebind {
            return rebind::run(self, target);
        }
        if action != Action::DeviceReset
            || !cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
        {
            return Err(Error::Unsupported("native recovery action"));
        }
        let attachment = fs::File::open(self.root.join(&target.path))?;
        lock(&attachment)?;
        let file = open_usb(target)?;
        lock(&file)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::assess;

    #[test]
    fn reads_virtual_sysfs_inventory_and_flags_fallback() -> Result<(), Box<dyn std::error::Error>>
    {
        let fixture =
            std::env::temp_dir().join(format!("usbteroid-sysfs-test-{}", std::process::id()));
        fs::create_dir(&fixture)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(fixture.clone());
        for (path, class, addr, speed) in [("usb1", "09", "1", "480"), ("1-2", "00", "2", "480")] {
            let device = fixture.join(path);
            fs::create_dir(&device)?;
            for (key, value) in [
                ("busnum", "1"),
                ("devnum", addr),
                ("bDeviceClass", class),
                ("speed", speed),
                ("idVendor", "1d6b"),
                ("idProduct", "0104"),
                ("urbnum", "42"),
            ] {
                fs::write(device.join(key), value)?;
            }
        }
        fs::write(
            fixture.join("1-2/bos_descriptors"),
            [5, 15, 15, 0, 1, 10, 16, 3, 0, 14, 0, 0, 0, 0, 0],
        )?;
        let devices = Linux {
            root: fixture.clone(),
            events: None,
            power_target: None,
            trace: OnceLock::new(),
            d405_serial_lookup: None,
            recovery_vendor: None,
        }
        .snapshot()?;
        let target = devices
            .iter()
            .find(|d| d.path == "1-2")
            .ok_or(Error::TargetChanged)?;
        assert_eq!(target.parent.as_deref(), Some("usb1"));
        assert_eq!(target.speed, Some(Speed::High));
        assert_eq!(target.advertised, Some(Speed::Super));
        assert_eq!(target.urb_count, Some(42));
        assert!(target.protected);
        assert!(assess(target, &devices, None, None).suspected_fallback);

        let path = fixture.join("1-2");
        let interface = path.join("1-2:1.0");
        fs::create_dir(&interface)?;
        fs::write(path.join("bDeviceClass"), "ef")?;
        fs::write(interface.join("bInterfaceClass"), "0e")?;
        std::os::unix::fs::symlink("/mock/uvcvideo", interface.join("driver"))?;
        assert!(device(&path).ok_or(Error::TargetChanged)?.protected);

        fs::write(path.join("idVendor"), "8086")?;
        fs::write(path.join("idProduct"), "0b5b")?;
        assert!(!device(&path).ok_or(Error::TargetChanged)?.protected);

        let mut eligible = device(&path).ok_or(Error::TargetChanged)?;
        let mut backend = Linux::default()
            .with_d405_serial_lookup(|| BTreeMap::from([("1-2".into(), "sdk-serial".into())]));
        backend.root = fixture;
        backend.fill_d405_serials(std::slice::from_mut(&mut eligible));
        assert_eq!(eligible.serial.as_deref(), Some("realsense-sdk:sdk-serial"));
        eligible.serial = Some("usb-serial".into());
        backend.fill_d405_serials(std::slice::from_mut(&mut eligible));
        assert_eq!(eligible.serial.as_deref(), Some("usb-serial"));

        let nonvideo = path.join("1-2:1.1");
        fs::create_dir(&nonvideo)?;
        fs::write(nonvideo.join("bInterfaceClass"), "03")?;
        assert!(device(&path).ok_or(Error::TargetChanged)?.protected);
        Ok(())
    }
}
