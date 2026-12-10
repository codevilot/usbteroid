use crate::{
    backend::{Support, TraceFormat},
    model::Device,
};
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
    let control = super::ports::port_dir(root, parent, port).join("disable");
    match fs::metadata(&control) {
        Ok(_) => match super::path_access(&control, libc::W_OK) {
            Ok(()) => Support::Unverified,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
                ) =>
            {
                Support::PermissionRequired
            }
            Err(_) => Support::Unverified,
        },
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Support::PermissionRequired,
        Err(_) => Support::Unsupported,
    }
}

const TRACE_EVENTS: [&str; 5] = [
    "xhci_urb_enqueue",
    "xhci_urb_giveback",
    "xhci_urb_dequeue",
    "xhci_handle_transfer",
    "xhci_handle_port_status",
];

pub(super) fn xhci_formats() -> (Support, Vec<TraceFormat>) {
    let mut denied = false;
    let mut formats = Vec::new();
    for event in TRACE_EVENTS {
        for base in ["/sys/kernel/tracing", "/sys/kernel/debug/tracing"] {
            let path = Path::new(base)
                .join("events/xhci-hcd")
                .join(event)
                .join("format");
            match fs::read_to_string(path) {
                Ok(format) => {
                    let fields = format_fields(&format);
                    if !fields.is_empty() {
                        formats.push(TraceFormat { event, fields });
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => denied = true,
                Err(_) => {}
            }
        }
    }
    let support = if !formats.is_empty() {
        Support::Unverified
    } else if denied {
        Support::PermissionRequired
    } else {
        Support::Unsupported
    };
    (support, formats)
}

fn format_fields(format: &str) -> Vec<String> {
    format
        .lines()
        .filter_map(|line| {
            let declaration = line.trim_start().strip_prefix("field:")?.split_once(';')?.0;
            let field = declaration
                .split_whitespace()
                .last()?
                .trim_start_matches('*')
                .split('[')
                .next()?;
            (!field.is_empty()).then(|| field.to_owned())
        })
        .collect()
}

pub(super) fn communication_fault(stats: &crate::telemetry::TransferStats) -> bool {
    let candidates = ["EPROTO", "EPIPE", "ETIMEDOUT", "EOVERFLOW"]
        .into_iter()
        .map(|code| stats.error_codes.get(code).copied().unwrap_or_default())
        .sum::<u64>();
    candidates >= 3 && candidates >= stats.completions.div_ceil(2)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_declared_trace_fields_without_assuming_kernel_layout() {
        let format = "field:unsigned short common_type; offset:0; size:2;
	field:u32 status[2]; offset:4; size:8;
	field:void *urb; offset:16; size:8;
print fmt: ignored";
        assert_eq!(format_fields(format), ["common_type", "status", "urb"]);
    }
}
