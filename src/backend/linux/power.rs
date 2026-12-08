use super::{Linux, lock, open_usb, read};
use crate::{
    backend::{Backend, Error},
    model::{Device, Speed, same_physical_device},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) fn port_dir(root: &Path, hub: &str, port: &str) -> PathBuf {
    let interface = hub
        .strip_prefix("usb")
        .map_or_else(|| hub.to_owned(), |bus| format!("{bus}-0"));
    root.join(hub)
        .join(format!("{interface}:1.0/{hub}-port{port}"))
}

fn split_port(path: &str) -> Option<(String, &str)> {
    let (bus, _) = path.split_once('-')?;
    let (parent, port) = if let Some((hub, port)) = path.rsplit_once('.') {
        (hub.to_owned(), port)
    } else {
        (format!("usb{bus}"), path.split_once('-')?.1)
    };
    port.parse::<u8>().ok().filter(|&p| p > 0)?;
    Some((parent, port))
}

#[repr(C)]
struct Control {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    timeout_ms: u32,
    data: *mut libc::c_void,
}

fn per_port(descriptor: &[u8], kind: u8, port: u8) -> bool {
    descriptor.len() >= 7
        && usize::from(descriptor[0]) <= descriptor.len()
        && descriptor[0] >= 7
        && descriptor[1] == kind
        && port <= descriptor[2]
        && u16::from_le_bytes([descriptor[3], descriptor[4]]) & 3 == 1
}

fn verify_hub(file: &File, kind: u8, port: &str) -> Result<(), Error> {
    let mut descriptor = [0u8; 64];
    let mut transfer = Control {
        request_type: 0xa0,
        request: 6,
        value: u16::from(kind) << 8,
        index: 0,
        length: descriptor.len() as u16,
        timeout_ms: 1000,
        data: descriptor.as_mut_ptr().cast(),
    };
    // USBDEVFS_CONTROL uses a 24-byte usbdevfs_ctrltransfer on both supported 64-bit ABIs.
    // The transfer and writable buffer remain alive through the synchronous request.
    let count = unsafe { libc::ioctl(file.as_raw_fd(), 0xc0185500u32 as _, &mut transfer) };
    if count < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let port = port.parse::<u8>().map_err(io::Error::other)?;
    if !descriptor
        .get(..count as usize)
        .is_some_and(|bytes| per_port(bytes, kind, port))
    {
        return Err(Error::Unsupported(
            "hub does not advertise individual port power switching",
        ));
    }
    Ok(())
}

struct SignalMask(libc::sigset_t);

impl SignalMask {
    fn block() -> io::Result<Self> {
        // Both sets are initialized by the libc calls before they are used.
        unsafe {
            let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
            if libc::sigemptyset(set.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            let mut set = set.assume_init();
            for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
                if libc::sigaddset(&mut set, signal) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            let mut previous = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
            let result = libc::pthread_sigmask(libc::SIG_BLOCK, &set, previous.as_mut_ptr());
            if result != 0 {
                return Err(io::Error::from_raw_os_error(result));
            }
            Ok(Self(previous.assume_init()))
        }
    }
}

impl Drop for SignalMask {
    fn drop(&mut self) {
        // Restore the original mask on the same calling thread.
        unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, std::ptr::null_mut());
        }
    }
}

struct Switch {
    disable: File,
    enable: File,
    changed: bool,
}

impl Switch {
    fn open(port: &Path) -> io::Result<Self> {
        if read(port, "disable").as_deref() != Some("0") {
            return Err(io::Error::other(
                "port must be enabled before the experiment",
            ));
        }
        let open = || {
            OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(port.join("disable"))
        };
        Ok(Self {
            disable: open()?,
            enable: open()?,
            changed: false,
        })
    }

    fn disable(&mut self) -> io::Result<()> {
        self.changed = true;
        self.disable.write_all(b"1")
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.changed {
            self.enable.write_all(b"0")?;
            self.changed = false;
        }
        Ok(())
    }
}

impl Drop for Switch {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

fn dedicated(hub: &Path, name: &str, allowed: Option<&str>) -> io::Result<bool> {
    let prefix = format!("{name}.");
    for entry in fs::read_dir(hub)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with(&prefix) && !name.contains(':') && allowed != Some(name) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn run(backend: &Linux, target: &Device) -> Result<(), Error> {
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
        || target.speed != Some(Speed::High)
    {
        return Err(Error::Unsupported(
            "power experiment requires a 480 Mbps fallback target",
        ));
    }
    let attachment = File::open(backend.root.join(&target.path))?;
    lock(&attachment)?;
    let snapshot = backend.snapshot()?;
    let current = snapshot
        .iter()
        .find(|d| {
            d.path == target.path
                && d.address == target.address
                && d.speed == target.speed
                && !d.protected
                && same_physical_device(target, d, &snapshot)
        })
        .ok_or(Error::TargetChanged)?;
    let peer = current
        .companion
        .as_deref()
        .ok_or(Error::Unsupported("companion port is unknown"))?;
    let (high_hub, high_number) = split_port(&current.path).ok_or(Error::TargetChanged)?;
    let (super_hub, super_number) = split_port(peer).ok_or(Error::TargetChanged)?;
    let hub = |name: &str, minimum, maximum| {
        snapshot.iter().find(|d| {
            d.path == name
                && d.parent.is_some()
                && d.class == 9
                && d.controller.is_some()
                && d.controller == current.controller
                && d.speed.is_some_and(|s| s >= minimum && s <= maximum)
        })
    };
    let high = hub(&high_hub, Speed::High, Speed::High).ok_or(Error::Unsupported(
        "dedicated external high-speed hub required",
    ))?;
    let superspeed = hub(&super_hub, Speed::Super, Speed::SuperPlus2x2).ok_or(
        Error::Unsupported("external SuperSpeed companion hub required"),
    )?;
    let high_dir = fs::canonicalize(port_dir(&backend.root, &high_hub, high_number))?;
    let super_dir = fs::canonicalize(port_dir(&backend.root, &super_hub, super_number))?;
    if high_dir == super_dir
        || fs::canonicalize(high_dir.join("peer"))? != super_dir
        || fs::canonicalize(super_dir.join("peer"))? != high_dir
    {
        return Err(Error::TargetChanged);
    }
    let isolated = |devices: &[Device]| {
        !devices.iter().any(|d| {
            d.path != current.path
                && (d.parent.as_deref() == Some(&high_hub)
                    || d.parent.as_deref() == Some(&super_hub))
        })
    };
    if !isolated(&snapshot)
        || !dedicated(
            &backend.root.join(&high_hub),
            &high_hub,
            Some(&current.path),
        )?
        || !dedicated(&backend.root.join(&super_hub), &super_hub, None)?
    {
        return Err(Error::Unsupported(
            "both logical hubs must be dedicated to this target",
        ));
    }
    let high_file = open_usb(high)?;
    let super_file = open_usb(superspeed)?;
    lock(&high_file)?;
    lock(&super_file)?;
    verify_hub(&high_file, 0x29, high_number)?;
    verify_hub(&super_file, 0x2a, super_number)?;
    let _signals = SignalMask::block()?;
    let mut high_switch = Switch::open(&high_dir)?;
    let mut super_switch = Switch::open(&super_dir)?;
    let after_probe = backend.snapshot()?;
    if fs::canonicalize(high_dir.join("peer"))? != super_dir
        || fs::canonicalize(super_dir.join("peer"))? != high_dir
        || !isolated(&after_probe)
        || !dedicated(
            &backend.root.join(&high_hub),
            &high_hub,
            Some(&current.path),
        )?
        || !dedicated(&backend.root.join(&super_hub), &super_hub, None)?
        || ![high, superspeed].into_iter().all(|hub| {
            after_probe.iter().any(|d| {
                d.path == hub.path
                    && d.address == hub.address
                    && d.bus == hub.bus
                    && d.vid == hub.vid
                    && d.pid == hub.pid
            })
        })
        || !after_probe.iter().any(|d| {
            d.path == current.path
                && d.bus == current.bus
                && d.speed == current.speed
                && d.address == current.address
                && !d.protected
                && d.companion == current.companion
                && same_physical_device(current, d, &after_probe)
        })
    {
        return Err(Error::TargetChanged);
    }
    let switched = high_switch.disable().and_then(|()| super_switch.disable());
    if switched.is_ok() {
        std::thread::sleep(Duration::from_millis(250));
    }
    let super_restore = super_switch.restore();
    let high_restore = high_switch.restore();
    super_restore.and(high_restore).and(switched)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_usb2_and_superspeed_descriptors_and_rejects_ganged_switching() {
        assert!(per_port(&[7, 0x29, 4, 1, 0, 0, 0], 0x29, 4));
        assert!(per_port(&[7, 0x2a, 4, 1, 0, 0, 0], 0x2a, 4));
        assert!(!per_port(&[7, 0x29, 4, 0, 0, 0, 0], 0x29, 4));
        assert!(!per_port(&[7, 0x29, 4, 1, 0, 0], 0x29, 4));
        assert!(!per_port(&[7, 0x29, 4, 1, 0, 0, 0], 0x29, 5));
    }
    #[test]
    fn restores_the_preopened_control_on_drop() -> io::Result<()> {
        let dir =
            std::env::temp_dir().join(format!("usbteroid-power-switch-{}", std::process::id()));
        fs::create_dir(&dir)?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        fs::write(dir.join("disable"), b"0")?;
        {
            let mut switch = Switch::open(&dir)?;
            switch.disable()?;
            assert_eq!(fs::read(dir.join("disable"))?, b"1");
        }
        assert_eq!(fs::read(dir.join("disable"))?, b"0");
        Ok(())
    }
}
