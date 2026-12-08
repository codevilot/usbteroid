use crate::{backend::Support, model::Device};
use std::{fs, path::Path};

pub(super) fn port_power(root: &Path, device: Option<&Device>) -> Support {
    let Some(device) = device else {
        return Support::Unknown;
    };
    if device.protected {
        return Support::Unsafe;
    }
    let Some(parent) = &device.parent else {
        return Support::Unsupported;
    };
    let Some(port) = device.path.rsplit(['-', '.']).next() else {
        return Support::Unsupported;
    };
    let hub = root.join(parent);
    let interface = parent
        .strip_prefix("usb")
        .map_or_else(|| parent.clone(), |bus| format!("{bus}-0"));
    let control = hub.join(format!("{interface}:1.0/{parent}-port{port}/disable"));
    match fs::metadata(control) {
        Ok(_) => Support::Unverified,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Support::PermissionRequired,
        Err(_) => Support::Unsupported,
    }
}

pub(super) fn xhci_formats() -> Support {
    for base in ["/sys/kernel/tracing", "/sys/kernel/debug/tracing"] {
        let root = Path::new(base).join("events/xhci-hcd");
        for event in [
            "xhci_urb_enqueue",
            "xhci_urb_giveback",
            "xhci_urb_dequeue",
            "xhci_handle_transfer",
            "xhci_handle_port_status",
        ] {
            match fs::read_to_string(root.join(event).join("format")) {
                Ok(format) if format.contains("field:") => return Support::Unverified,
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    return Support::PermissionRequired;
                }
                _ => {}
            }
        }
    }
    Support::Unsupported
}

pub(super) fn communication_fault(stats: &crate::telemetry::TransferStats) -> bool {
    let candidates = ["EPROTO", "ETIMEDOUT", "EOVERFLOW"]
        .into_iter()
        .map(|code| stats.error_codes.get(code).copied().unwrap_or_default())
        .sum::<u64>();
    candidates >= 3 && candidates >= stats.completions.div_ceil(2)
}
