use super::{Linux, link_name, lock, path_access, read};
use crate::{
    backend::{Backend, Error, Support},
    model::{Device, same_physical_device},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const DRIVER: &str = "/sys/bus/usb/drivers/uvcvideo";

fn interfaces(path: &Path, name: &str) -> io::Result<Vec<PathBuf>> {
    let prefix = format!("{name}:");
    let mut result = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(&prefix))
        {
            continue;
        }
        if read(&entry.path(), "bInterfaceClass").as_deref() != Some("0e")
            || link_name(&entry.path().join("driver")).as_deref() != Some("uvcvideo")
        {
            return Err(io::Error::other(
                "interface binding is outside the approved USB video scope",
            ));
        }
        result.push(entry.path());
    }
    result.sort_unstable();
    Ok(result)
}

pub(super) fn support(device: Option<&Device>) -> Support {
    match device {
        None => Support::Unknown,
        Some(device) if device.protected || device.identity().is_none() => Support::Unsafe,
        Some(_) => {
            for field in ["bind", "unbind"] {
                if let Err(error) = path_access(&Path::new(DRIVER).join(field), libc::W_OK) {
                    return match error.kind() {
                        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                            Support::PermissionRequired
                        }
                        io::ErrorKind::NotFound => Support::Unsupported,
                        _ => Support::Unverified,
                    };
                }
            }
            Support::Supported
        }
    }
}

fn write(field: &str, name: &str) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(Path::new(DRIVER).join(field))?
        .write_all(name.as_bytes())
}

fn same_inode(handle: &File, path: &Path) -> bool {
    handle
        .metadata()
        .ok()
        .zip(fs::metadata(path).ok())
        .is_some_and(|(a, b)| a.ino() == b.ino() && a.dev() == b.dev())
}

pub(super) fn run(backend: &Linux, target: &Device) -> Result<(), Error> {
    let path = backend.root.join(&target.path);
    let attachment = File::open(&path)?;
    lock(&attachment)?;
    let snapshot = backend.snapshot()?;
    if !same_inode(&attachment, &path)
        || !snapshot.iter().any(|d| {
            !d.protected
                && d.path == target.path
                && d.address == target.address
                && d.bus == target.bus
                && same_physical_device(target, d, &snapshot)
        })
    {
        return Err(Error::TargetChanged);
    }
    let interfaces = interfaces(&path, &target.path)?;
    if interfaces.is_empty() {
        return Err(Error::TargetChanged);
    }
    let mut failure = None;
    for interface in &interfaces {
        if !same_inode(&attachment, &path) {
            return Err(Error::TargetChanged);
        }
        let binding = link_name(&interface.join("driver"));
        // uvcvideo can claim and release multiple interfaces for one function.
        if binding.as_deref() != Some("uvcvideo") {
            continue;
        }
        let name = interface
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::TargetChanged)?;
        if let Err(error) = write("unbind", name) {
            failure = Some(error);
            break;
        }
    }
    for interface in &interfaces {
        if !same_inode(&attachment, &path) {
            return Err(Error::TargetChanged);
        }
        if link_name(&interface.join("driver")).is_some() {
            continue;
        }
        let name = interface
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::TargetChanged)?;
        if let Err(error) = write("bind", name) {
            failure.get_or_insert(error);
        }
    }
    if let Some(error) = failure {
        return Err(error.into());
    }
    if interfaces
        .iter()
        .any(|interface| link_name(&interface.join("driver")).as_deref() != Some("uvcvideo"))
    {
        return Err(io::Error::other("original interface binding was not restored").into());
    }
    Ok(())
}
