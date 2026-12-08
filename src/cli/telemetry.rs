use super::{Args, Result, emit};
use std::{collections::BTreeMap, time::Duration};
use usbteroid::{
    backend::{Backend, linux::usbmon::capture},
    diagnostics::ancestors,
    model::{Device, same_physical_device},
};

pub(super) fn bandwidth(
    args: &Args,
    backend: &mut dyn Backend,
    before: &[Device],
    devices: &[&Device],
) -> Result {
    let duration = Duration::from_secs(args.timeout.unwrap_or(1).clamp(1, 60));
    let (capture, elapsed, truncated) = match capture(duration) {
        Ok(sample) => sample,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            if !args.quiet {
                eprintln!("usbteroid: usbmon unavailable ({error}); using sysfs URB counters");
            }
            return super::bandwidth(args, backend, devices);
        }
        Err(error) => return Err(error.into()),
    };
    let pending_limit_reached = capture.pending_limit_reached;
    let address_limit_reached = capture.address_limit_reached;
    let stats = capture.finish();
    let after = backend.snapshot()?;
    let mut hubs = BTreeMap::<&str, u64>::new();
    let rows: Vec<_> = devices
        .iter()
        .filter_map(|device| {
            let stable = after.iter().any(|d| {
                d.bus == device.bus
                    && d.address == device.address
                    && d.path == device.path
                    && same_physical_device(device, d, &after)
            });
            if !stable {
                return None;
            }
            let stats = stats.get(&(device.bus, device.address))?;
            for hub in ancestors(device, before) {
                let bytes = hubs.entry(&hub.path).or_default();
                *bytes = bytes.saturating_add(stats.payload_bytes);
            }
            Some(serde_json::json!({"path": device.path, "observed": stats,
            "observed_payload_bytes_per_second": stats.payload_bytes as f64 / elapsed.as_secs_f64(),
            "observed_error_rate": stats.errors as f64 / stats.completions as f64}))
        })
        .collect();
    if args.json {
        emit(
            "usbmon_sample",
            serde_json::json!({"duration_ms": elapsed.as_millis(), "record_limit_reached": truncated,
            "pending_limit_reached": pending_limit_reached, "address_limit_reached": address_limit_reached, "devices": rows, "hub_observed_payload_bytes": hubs}),
        )
    } else {
        println!(
            "usbmon bulk/interrupt sample {:.3}s, record limit reached: {truncated}, pending limit reached: {pending_limit_reached}, address limit reached: {address_limit_reached}",
            elapsed.as_secs_f64()
        );
        for row in rows {
            println!("{row}");
        }
        for (hub, bytes) in hubs {
            println!("{hub}  observed payload {bytes} bytes");
        }
        Ok(())
    }
}
