use super::{Args, Result, audit, display, emit, label};
use clap::ValueEnum;
use serde::Serialize;
use serde_json::json;
use std::time::{Duration, Instant};
use usbteroid::{
    backend::{Backend, Error, Support},
    diagnostics::assess,
    model::{Device, Speed},
    recovery::{Action, Outcome, Plan, Recovery, Request},
};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(super) enum Method {
    DeviceReset,
    DriverRebind,
    PortReset,
    PowerCycle,
}

impl Method {
    fn action(self) -> Action {
        match self {
            Self::DeviceReset => Action::DeviceReset,
            Self::DriverRebind => Action::DriverRebind,
            Self::PortReset => Action::PortReset,
            Self::PowerCycle => Action::PowerCycle,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Environment {
    Unspecified,
    Ubuntu,
    Jetson,
    Qemu,
}

fn status(support: Support) -> &'static str {
    match support {
        Support::Supported => "Supported",
        Support::PermissionRequired => "RequiresPermission",
        Support::RequiresUserApproval => "RequiresApproval",
        Support::Unverified | Support::Unknown => "HardwareUnverified",
        Support::Unsupported | Support::Unsafe => "Unsupported",
    }
}

pub(super) fn run(
    args: &Args,
    backend: &mut dyn Backend,
    snapshot: &[Device],
    devices: &[&Device],
    method: Option<Method>,
    apply: bool,
    environment: Environment,
) -> Result {
    let mut rows = Vec::new();
    let mut failed = false;
    if !args.json && !args.quiet {
        println!("USBteroid Hardware Test");
    }
    for &device in devices {
        let assessment = assess(device, snapshot, None, args.expected);
        let expected = args.expected.or(assessment.expected);
        let caps = backend.capabilities(Some(device));
        let methods = [
            ("Device Reset", status(caps.device_reset)),
            ("Driver Rebind", status(caps.driver_rebind)),
            ("Port Reset", status(caps.port_reset)),
            ("Power Cycle", status(caps.power_cycle)),
        ];
        let start = Instant::now();
        let mut engine = Recovery::default();
        let mut reason = "Explicit approval required";
        let mut failure = None;
        let mut outcome = None;
        let mut payload_bytes = None;
        if apply && let Some(method) = method {
            let supported = match method {
                Method::DeviceReset => caps.device_reset == Support::Supported,
                Method::DriverRebind => caps.driver_rebind == Support::Supported,
                Method::PortReset => caps.port_reset == Support::Supported,
                Method::PowerCycle => {
                    caps.power_cycle == Support::Unverified
                        && expected.is_some_and(|speed| speed >= Speed::Super)
                }
            };
            if supported {
                reason = "Approved single-device experiment";
                let plan = Plan {
                    action: method.action(),
                    impact: vec![device.path.clone()],
                    reason,
                };
                match engine.execute(
                    backend,
                    Request {
                        device,
                        plan: &plan,
                        expected,
                        now: Duration::ZERO,
                        dry_run: false,
                        health: None,
                    },
                ) {
                    Ok(result) => outcome = Some(result),
                    Err(error) => {
                        failed = true;
                        failure = Some(match error {
                            Error::TargetChanged => "target_changed",
                            Error::Unsupported(reason) => reason,
                            Error::Io(ref e)
                                if e.kind() == std::io::ErrorKind::PermissionDenied =>
                            {
                                "permission_denied"
                            }
                            Error::Io(_) => "kernel_or_sysfs_operation_failed",
                        });
                        if !args.quiet {
                            eprintln!("usbteroid: {error}");
                        }
                    }
                }
            } else {
                failed = true;
                reason = "Method unavailable or required link target missing";
                failure = Some("preconditions_not_met");
                outcome = Some(Outcome::Unsupported);
            }
            if engine.evidence.stable_samples >= 3
                && engine.evidence.urb_activity
                && let Ok(after) = backend.snapshot()
                && let Some(observed) = after.iter().find(|d| {
                    d.speed == engine.evidence.final_speed
                        && usbteroid::model::same_physical_device(device, d, &after)
                })
            {
                payload_bytes = backend.sample_payload(observed).ok().flatten();
            }
            if matches!(outcome, Some(Outcome::UsbVerified))
                && expected.is_some_and(|speed| speed >= Speed::Super)
                && device.speed.is_some_and(|initial| initial < Speed::Super)
                && payload_bytes.unwrap_or_default() == 0
            {
                outcome = Some(Outcome::PartiallyRecovered);
                failure = Some("payload_not_observed");
            }
            if engine.evidence.fault_recurred == Some(true) {
                failure = Some("communication_fault_recurred");
            } else if matches!(outcome, Some(Outcome::Unverified)) {
                failure = Some(if engine.evidence.vbus_confirmed == Some(false) {
                    "physical_vbus_not_confirmed"
                } else {
                    "link_or_identity_not_verified"
                });
            }
            let hub = device
                .parent
                .as_ref()
                .and_then(|p| snapshot.iter().find(|d| &d.path == p));
            let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .ok()
                .and_then(|version| {
                    let numeric = version.trim().split('-').next()?;
                    (!numeric.is_empty() && numeric.chars().all(|c| c.is_ascii_digit() || c == '.'))
                        .then(|| numeric.to_owned())
                });
            let result = match &outcome {
                Some(Outcome::UsbVerified | Outcome::ApplicationVerified) => "recovered",
                Some(Outcome::PartiallyRecovered) => "partially_recovered",
                Some(Outcome::Unsupported) => "unsupported",
                None if failure.is_some() => "failed",
                _ => "unverified",
            };
            audit::experiment(
                &json!({"schema_version": 1, "event": "hardware_test", "device": "redacted",
                "usb_class": device.class, "interface_classes": device.interface_classes,
                "kernel_version": kernel, "controller_kind": backend.controller_kind(device),
                "hub_vid": hub.map(|h| h.vid), "hub_pid": hub.map(|h| h.pid),
                "initial_speed_mbps": device.speed.map(Speed::mbps), "expected_speed_mbps": expected.map(Speed::mbps),
                "final_speed_mbps": engine.evidence.final_speed.map(Speed::mbps),
                "method": method.action(), "result": result, "evidence": engine.evidence,
                "observed_payload_bytes": payload_bytes, "duration_ms": start.elapsed().as_millis(), "failure_reason": failure, "environment": environment}),
            )?;
        }
        if args.json {
            rows.push(json!({"path": device.path, "device": label(device), "current_mbps": device.speed.map(Speed::mbps),
                "expected_mbps": expected.map(Speed::mbps), "methods": methods, "protected": device.protected,
                "recovery": outcome, "reason": reason, "evidence": engine.evidence, "failure_reason": failure, "observed_payload_bytes": payload_bytes}));
        } else if !args.quiet {
            println!(
                "\nDevice: {} ({})\nCurrent: {}\nExpected: {}",
                label(device),
                device.path,
                display(device.speed),
                display(expected)
            );
            for (name, value) in methods {
                println!("{name}: {value}");
            }
            let recovery = outcome.as_ref().map_or_else(
                || {
                    if failure.is_some() {
                        "Failed".into()
                    } else {
                        "Not attempted".into()
                    }
                },
                |value| format!("{value:?}"),
            );
            println!("Recovery: {recovery}\nReason: {reason}");
        }
    }
    if args.json {
        emit("hardware_test", rows)?;
    }
    if failed {
        return Err("hardware experiment did not complete; see the reported result".into());
    }
    Ok(())
}
