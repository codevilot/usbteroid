use super::{
    Linux, lock, open_usb,
    ports::{port_dir, split_port},
    usbfs::{control, hub_descriptor},
};
use crate::{
    backend::{Backend, Error},
    model::{Device, Speed, same_physical_device},
    topology::{PowerEvidence, PowerStep, cycle, downstream},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::Duration,
};

fn verify_hub(file: &File, kind: u8, port: &str) -> Result<(), Error> {
    let port = port.parse::<u8>().map_err(io::Error::other)?;
    if !hub_descriptor(file, kind)?.is_some_and(|hub| hub.individual_power && port <= hub.ports) {
        return Err(Error::Unsupported(
            "hub does not advertise individual port power switching",
        ));
    }
    Ok(())
}

pub(super) struct SignalMask(libc::sigset_t);

impl SignalMask {
    pub(super) fn block() -> io::Result<Self> {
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

pub(super) fn interrupted() -> bool {
    // sigpending initializes the pending signal set before sigismember reads it.
    unsafe {
        let mut pending = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        libc::sigpending(pending.as_mut_ptr()) == 0
            && [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT]
                .into_iter()
                .any(|signal| libc::sigismember(pending.as_ptr(), signal) == 1)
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

enum PortControl<'a> {
    Sysfs { disable: File, enable: File },
    Usbfs { hub: &'a File, number: u16 },
}

struct Switch<'a> {
    control: PortControl<'a>,
    changed: bool,
}

impl<'a> Switch<'a> {
    fn open(port: &Path) -> io::Result<Self> {
        if fs::read_to_string(port.join("disable"))?.trim() != "0" {
            return Err(io::Error::other("port must be enabled before recovery"));
        }
        let open = || {
            OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(port.join("disable"))
        };
        Ok(Self {
            control: PortControl::Sysfs {
                disable: open()?,
                enable: open()?,
            },
            changed: false,
        })
    }

    fn with_usbfs_fallback(
        port: &Path,
        file: &'a File,
        number: &str,
        fallback: bool,
    ) -> Result<Self, Error> {
        match Self::open(port) {
            Ok(switch) => Ok(switch),
            Err(error) if fallback && error.kind() == io::ErrorKind::NotFound && port.is_dir() => {
                let number = u16::from(number.parse::<u8>().map_err(io::Error::other)?);
                Ok(Self {
                    control: PortControl::Usbfs { hub: file, number },
                    changed: false,
                })
            }
            Err(error) => Err(error.into()),
        }
    }

    fn disable(&mut self) -> Result<(), Error> {
        self.changed = true;
        match &mut self.control {
            PortControl::Sysfs { disable, .. } => disable.write_all(b"1")?,
            PortControl::Usbfs { hub, number } => {
                control(hub, 0x23, 1, 8, *number, &mut [])?;
            }
        }
        Ok(())
    }

    fn restore(&mut self) -> Result<(), Error> {
        if self.changed {
            match &mut self.control {
                PortControl::Sysfs { enable, .. } => enable.write_all(b"0")?,
                PortControl::Usbfs { hub, number } => {
                    control(hub, 0x23, 3, 8, *number, &mut [])?;
                }
            }
            self.changed = false;
        }
        Ok(())
    }
}

impl Drop for Switch<'_> {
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

pub(super) fn run(
    backend: &Linux,
    target: &Device,
    timing: crate::topology::PowerTiming,
    mut evidence: Option<&mut PowerEvidence>,
) -> Result<(), Error> {
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
        || target.speed != Some(Speed::High)
    {
        return Err(Error::Unsupported(
            "power experiment requires a 480 Mbps fallback target",
        ));
    }
    let isolated_only = evidence.is_none();
    if timing.off > Duration::from_secs(120) || timing.settle > Duration::from_secs(120) {
        return Err(Error::Unsupported("power timing exceeds 120 seconds"));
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
        || !super::ports::location_agrees(&high_dir, &super_dir)
    {
        return Err(Error::TargetChanged);
    }
    let isolated = |devices: &[Device]| {
        !devices.iter().any(|d| {
            d.path != current.path
                && (isolated_only || d.protected || d.path == peer)
                && (d.parent.as_deref() == Some(&high_hub)
                    || d.parent.as_deref() == Some(&super_hub))
        })
    };
    if !isolated(&snapshot)
        || isolated_only
            && !dedicated(
                &backend.root.join(&high_hub),
                &high_hub,
                Some(&current.path),
            )?
        || isolated_only && !dedicated(&backend.root.join(&super_hub), &super_hub, None)?
    {
        return Err(Error::Unsupported(
            "both logical hubs must be dedicated to this target",
        ));
    }
    let high_file = open_usb(high)?;
    let super_file = open_usb(superspeed)?;
    let _high_guard = backend.lock_hub(high)?;
    let _super_guard = backend.lock_hub(superspeed)?;
    verify_hub(&high_file, 0x29, high_number)?;
    verify_hub(&super_file, 0x2a, super_number)?;
    let _signals = SignalMask::block()?;
    let mut high_switch =
        Switch::with_usbfs_fallback(&high_dir, &high_file, high_number, !isolated_only)?;
    let mut super_switch =
        Switch::with_usbfs_fallback(&super_dir, &super_file, super_number, !isolated_only)?;
    let after_probe = backend.snapshot()?;
    if fs::canonicalize(high_dir.join("peer"))? != super_dir
        || fs::canonicalize(super_dir.join("peer"))? != high_dir
        || !super::ports::location_agrees(&high_dir, &super_dir)
        || !isolated(&after_probe)
        || isolated_only
            && !dedicated(
                &backend.root.join(&high_hub),
                &high_hub,
                Some(&current.path),
            )?
        || isolated_only && !dedicated(&backend.root.join(&super_hub), &super_hub, None)?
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
    let port_status = || -> Result<[bool; 2], Error> {
        let high_number = high_number.parse::<u8>().map_err(io::Error::other)?;
        let super_number = super_number.parse::<u8>().map_err(io::Error::other)?;
        Ok([
            super::ports::status(&high_file, high_number.into(), false)?.powered,
            super::ports::status(&super_file, super_number.into(), true)?.powered,
        ])
    };
    if !isolated_only && port_status()? != [true, true] {
        return Err(Error::Unsupported(
            "both hub ports must initially report power on",
        ));
    }
    let neighbors = Neighbors {
        backend,
        before: &after_probe,
        hubs: &[&high_hub, &super_hub],
        targets: &[&current.path, peer],
        events: backend.attachment_events().ok(),
    };
    let switched = cycle(timing.usb3_first, |step| -> Result<(), Error> {
        match step {
            PowerStep::Usb2Off => high_switch.disable()?,
            PowerStep::Usb3Off => super_switch.disable()?,
            PowerStep::Usb2On => high_switch.restore()?,
            PowerStep::Usb3On => super_switch.restore()?,
            PowerStep::Hold => neighbors.hold(
                timing.off,
                evidence.as_deref_mut(),
                |devices| {
                    isolated(devices)
                        && [high, superspeed].iter().all(|hub| {
                            devices
                                .iter()
                                .any(|device| crate::model::same_attachment(hub, device))
                        })
                },
                || port_status().map(|states| states == [false, false]),
            )?,
        }
        Ok(())
    });
    finish_cycle(switched, timing.settle, evidence, || {
        port_status().is_ok_and(|states| states == [true, true])
    })
}

pub(super) fn single(
    backend: &Linux,
    target: &Device,
    timing: crate::topology::PowerTiming,
    evidence: &mut PowerEvidence,
) -> Result<(), Error> {
    if target.protected
        || target.class == 9
        || target.controller.is_none()
        || timing.off > Duration::from_secs(120)
        || timing.settle > Duration::from_secs(120)
    {
        return Err(Error::Unsupported(
            "unsafe single-port recovery target or timing",
        ));
    }
    let (parent, number) = split_port(&target.path).ok_or(Error::TargetChanged)?;
    let baseline = backend.snapshot()?;
    let hub = baseline
        .iter()
        .find(|d| {
            d.path == parent
                && d.class == 9
                && d.parent.is_some()
                && d.speed.is_some_and(|speed| speed <= Speed::High)
        })
        .ok_or(Error::Unsupported(
            "single-port recovery requires an external USB2 hub",
        ))?;
    let scope_valid = |devices: &[Device]| {
        devices
            .iter()
            .any(|d| crate::model::same_attachment(hub, d))
            && !devices.iter().any(|d| {
                (d.path != target.path && d.parent.as_deref() == Some(&parent) && d.protected)
                    || (d.parent.is_none()
                        && d.class == 9
                        && d.controller == hub.controller
                        && d.speed.is_none_or(|speed| speed >= Speed::Super))
            })
    };
    if !scope_valid(&baseline) {
        return Err(Error::Unsupported(
            "single-port recovery requires a USB2-only controller and no protected siblings",
        ));
    }
    let _hub_guard = backend.lock_hub(hub)?;
    let file = open_usb(hub)?;
    let attachment = File::open(backend.root.join(&target.path))?;
    lock(&attachment)?;
    verify_hub(&file, 0x29, number)?;
    let number_value = number.parse::<u8>().map_err(io::Error::other)?;
    let powered = || super::ports::status(&file, number_value.into(), false).map(|s| s.powered);
    let dir = port_dir(&backend.root, &parent, number);
    let _signals = SignalMask::block()?;
    let mut switch = Switch::with_usbfs_fallback(&dir, &file, number, true)?;
    let fresh = backend.snapshot()?;
    if fs::symlink_metadata(dir.join("peer")).is_ok()
        || !scope_valid(&fresh)
        || !fresh.iter().any(|d| {
            !d.protected
                && crate::model::same_attachment(target, d)
                && same_physical_device(target, d, &fresh)
        })
        || !powered()?
    {
        return Err(Error::TargetChanged);
    }
    let neighbors = Neighbors {
        backend,
        before: &fresh,
        hubs: &[&parent],
        targets: &[&target.path],
        events: backend.attachment_events().ok(),
    };
    let operation = switch.disable().and_then(|()| {
        neighbors.hold(timing.off, Some(evidence), scope_valid, || {
            powered().map(|on| !on)
        })
    });
    switch.restore()?;
    finish_cycle(operation, timing.settle, Some(evidence), || {
        powered().unwrap_or(false)
    })
}

struct Neighbors<'a> {
    backend: &'a Linux,
    before: &'a [Device],
    hubs: &'a [&'a str],
    targets: &'a [&'a str],
    events: Option<Box<dyn crate::topology::AttachmentEvents>>,
}

impl Neighbors<'_> {
    fn contains(&self, path: &str) -> bool {
        !self.targets.contains(&path) && self.hubs.iter().any(|hub| downstream(hub, path))
    }

    fn hold(
        &self,
        duration: Duration,
        mut evidence: Option<&mut PowerEvidence>,
        scope_valid: impl Fn(&[Device]) -> bool,
        off: impl Fn() -> Result<bool, Error>,
    ) -> Result<(), Error> {
        let start = std::time::Instant::now();
        while let Some(remaining) = duration.checked_sub(start.elapsed()) {
            if interrupted() {
                return Err(
                    io::Error::new(io::ErrorKind::Interrupted, "power cycle interrupted").into(),
                );
            }
            let mut affected = std::collections::BTreeSet::new();
            if let Some(events) = &self.events {
                affected.extend(
                    events
                        .drain()?
                        .into_iter()
                        .filter(|event| self.contains(&event.path))
                        .map(|event| event.path),
                );
            }
            let observed = self.backend.snapshot()?;
            affected.extend(crate::model::changed_attachments(
                self.before,
                &observed,
                |device| self.contains(&device.path),
            ));
            if !affected.is_empty() || !scope_valid(&observed) {
                if let Some(evidence) = evidence {
                    evidence.affected_ports.extend(affected);
                }
                return Err(Error::Unsupported("neighbor changed during power cycle"));
            }
            if let Some(evidence) = evidence.as_deref_mut() {
                evidence.off_observed |= off()?;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(250)));
        }
        Ok(())
    }
}

fn finish_cycle(
    operation: Result<(), Error>,
    settle: Duration,
    evidence: Option<&mut PowerEvidence>,
    on: impl FnOnce() -> bool,
) -> Result<(), Error> {
    if let Some(evidence) = evidence {
        evidence.on_observed = on();
        operation?;
        if !evidence.off_observed || !evidence.on_observed {
            return Err(Error::Unsupported(
                "logical port power transition unverified",
            ));
        }
    } else {
        operation?;
    }
    if !interrupted() {
        std::thread::sleep(settle);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_the_preopened_control_on_drop() -> Result<(), Error> {
        let dir =
            std::env::temp_dir().join(format!("usbteroid-power-switch-{}", std::process::id()));
        fs::create_dir(&dir)?;
        struct Cleanup(std::path::PathBuf);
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
