#![cfg(all(target_os = "linux", feature = "linux-native"))]

use std::{path::Path, time::Duration};
use usbteroid::backend::{Backend, linux::Linux};

#[test]
fn sysfs_inventory_and_netlink_are_read_only() {
    if !Path::new("/sys/bus/usb/devices").is_dir() {
        eprintln!("SKIP: kernel USB sysfs is unavailable");
        return;
    }
    let mut backend = Linux::default();
    let devices = backend.snapshot().expect("USB sysfs snapshot");
    for device in &devices {
        assert!(device.bus > 0);
        assert!(device.address > 0);
        assert_eq!(device.root, format!("usb{}", device.bus));
    }
    match backend.subscribe() {
        Ok(()) => {
            backend
                .wait(Duration::from_millis(10))
                .expect("netlink wait");
        }
        Err(error) => eprintln!("SKIP: Linux netlink subscription unavailable: {error}"),
    }
    eprintln!("Linux native inventory count: {}", devices.len());
}
