use std::{io, time::Duration};
use usbteroid::{
    backend::Error,
    model::{Device, Speed},
    recovery::{Action, Outcome},
};

pub(super) fn record(
    device: &Device,
    expected: Option<Speed>,
    action: Action,
    result: &Result<Outcome, Error>,
    duration: Duration,
) -> io::Result<()> {
    let method = match action {
        Action::DeviceReset => "device_reset",
        Action::DriverRebind => "driver_rebind",
        Action::PortReset => "port_reset",
        Action::PowerCycle => "port_power_cycle",
        _ => return Ok(()),
    };
    let result = match result {
        Ok(Outcome::UsbVerified | Outcome::ApplicationVerified) => "recovered",
        Ok(Outcome::PartiallyRecovered | Outcome::ApplicationFailed) => "partially_recovered",
        Ok(_) => "unverified",
        Err(Error::TargetChanged) => "unsafe",
        Err(Error::Unsupported(_)) => "unsupported",
        Err(_) => "failed",
    };
    let record = serde_json::json!({"schema_version": 1, "event": "usb_recovery", "device": "redacted",
        "previous_speed_mbps": device.speed.map(Speed::mbps), "expected_speed_mbps": expected.map(Speed::mbps),
        "method": method, "result": result, "duration_ms": duration.as_millis()});
    storage::write(&record.to_string())
}

pub(super) use storage::read;

#[cfg(not(all(target_os = "linux", feature = "linux-native")))]
mod storage {
    pub fn write(_: &str) -> std::io::Result<()> {
        Ok(())
    }
    pub fn read() -> std::io::Result<Option<Vec<serde_json::Value>>> {
        Ok(None)
    }
}

#[cfg(all(target_os = "linux", feature = "linux-native"))]
mod storage {
    use std::{
        fs::{self, File, OpenOptions},
        io::{self, BufRead, BufReader, Read, Write},
        os::{
            fd::AsRawFd,
            unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        },
        path::{Path, PathBuf},
    };
    const LIMIT: u64 = 256 * 1024;

    fn directory() -> io::Result<PathBuf> {
        let base = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| PathBuf::from(home).join(".local/state"))
                    .filter(|p| p.is_absolute())
            })
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "user state directory unavailable")
            })?;
        Ok(base.join("usbteroid"))
    }

    fn owner() -> u32 {
        // geteuid has no pointer or lifetime requirements.
        unsafe { libc::geteuid() }
    }

    fn validate(path: &Path) -> io::Result<()> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_dir() || meta.uid() != owner() || meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "audit directory must be private",
            ));
        }
        Ok(())
    }

    fn open(path: &Path, append: bool) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .append(append)
            .create(append)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.uid() != owner() || meta.mode() & 0o077 != 0 || meta.nlink() != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "audit file must be private",
            ));
        }
        Ok(file)
    }

    pub fn write(record: &str) -> io::Result<()> {
        let dir = directory()?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        validate(&dir)?;
        let lock = open(&dir.join("lock"), true)?;
        // Hold the descriptor until the append and any rotation are finished.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let active = dir.join("recovery.jsonl");
        let mut file = open(&active, true)?;
        if file.metadata()?.len() + record.len() as u64 + 1 > LIMIT {
            fs::rename(&active, dir.join("recovery.jsonl.1"))?;
            file = open(&active, true)?;
        }
        writeln!(file, "{record}")
    }

    pub fn read() -> io::Result<Option<Vec<serde_json::Value>>> {
        let dir = match directory().and_then(|dir| validate(&dir).map(|()| dir)) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut events = Vec::new();
        for filename in ["recovery.jsonl.1", "recovery.jsonl"] {
            let file = match open(&dir.join(filename), false) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for line in BufReader::new(file.take(LIMIT)).lines() {
                if let Ok(value) = serde_json::from_str(&line?) {
                    events.push(value);
                }
            }
        }
        Ok(Some(events))
    }
}
