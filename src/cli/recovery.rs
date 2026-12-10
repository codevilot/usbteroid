#[path = "recovery/output.rs"]
mod output;
#[path = "recovery/profile.rs"]
mod profile;

use super::{Args, Result, audit, emit};
use clap::{Args as ClapArgs, ValueEnum};
pub(super) use output::{output, public_device};
use profile::Profile;
use serde_json::json;
use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use usbteroid::{
    backend::Backend,
    diagnostics::assess,
    model::{Device, Speed},
    scoped::{self, Strategy},
    topology::PowerTiming,
};

#[derive(Clone, Copy, ValueEnum)]
enum Method {
    Auto,
    DeviceReset,
    InterfaceRebind,
    WarmReset,
    CompanionPowerCycle,
    SinglePortPowerCycle,
}

#[derive(ClapArgs)]
pub(super) struct Options {
    #[arg(long, requires = "device")]
    pub apply: bool,
    #[arg(long, value_enum, default_value = "auto")]
    strategy: Method,
    /// JSON profile with optional paired application hooks and a health check.
    #[arg(long)]
    profile: Option<PathBuf>,
    #[arg(long, default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=120))]
    off_seconds: u64,
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u64).range(0..=120))]
    settle_seconds: u64,
    #[arg(long)]
    usb2_first: bool,
    /// Allow the selected, unbound vendor-only device with this exact hexadecimal VID:PID.
    #[arg(long, requires = "device", value_parser = parse_vid_pid)]
    pub vendor_device: Option<(u16, u16)>,
    #[arg(long = "protect-port")]
    protected_paths: Vec<String>,
}

fn parse_vid_pid(value: &str) -> std::result::Result<(u16, u16), String> {
    let parse = |hex: &str| {
        (hex.len() == 4)
            .then(|| u16::from_str_radix(hex, 16).ok())
            .flatten()
    };
    value
        .split_once(':')
        .and_then(|(vid, pid)| parse(vid).zip(parse(pid)))
        .ok_or_else(|| "expected four hexadecimal digits for each of VID:PID".into())
}

pub(super) fn run(
    args: &Args,
    options: &Options,
    backend: &mut dyn Backend,
    snapshot: &[Device],
    target: &Device,
) -> Result {
    if options.apply && !args.dry_run {
        return guarded(|| execute(args, options, backend, snapshot, target));
    }
    execute(args, options, backend, snapshot, target)
}

fn execute(
    args: &Args,
    options: &Options,
    backend: &mut dyn Backend,
    snapshot: &[Device],
    target: &Device,
) -> Result {
    let mut target_with_capability = target.clone();
    target_with_capability.advertised = backend.advertised_speed(target);
    let target = &target_with_capability;
    let mut profile = Profile::read(options.profile.as_ref())?;
    let configured = profile
        .expected_mbps
        .as_deref()
        .map(super::parse_speed)
        .transpose()?;
    let history = audit::read()?.unwrap_or_default();
    let matching: Vec<_> = history
        .iter()
        .filter(|entry| {
            entry["event"] == "scoped_recovery"
                && entry["target"]["path"] == target.path
                && entry["target"]["vid"] == target.vid
                && entry["target"]["pid"] == target.pid
        })
        .collect();
    let historical_speed = matching
        .iter()
        .filter(|event| event["result"] == "RECOVERED")
        .filter_map(|event| event["after"]["speed_mbps"].as_f64())
        .filter_map(|speed| Speed::parse(&speed.to_string()))
        .max();
    // Persistent history is keyed by a public port and VID/PID. Use it only for strategy
    // preference, since it cannot authenticate the current unit without storing a serial.
    let assessment = assess(target, snapshot, None, args.expected.or(configured));
    let fault = matches!(options.strategy, Method::Auto)
        && backend
            .communication_fault(target, Duration::from_millis(500))
            .unwrap_or(false);
    let strategy = match options.strategy {
        Method::Auto => scoped::choose(
            backend,
            target,
            &assessment,
            fault,
            matching.last().is_some_and(|event| {
                event["strategy"] == "device_reset" && event["result"] != "RECOVERED"
            }),
        ),
        Method::DeviceReset => Strategy::DeviceReset,
        Method::InterfaceRebind => Strategy::InterfaceRebind,
        Method::WarmReset => Strategy::WarmReset,
        Method::CompanionPowerCycle => Strategy::CompanionPowerCycle,
        Method::SinglePortPowerCycle => Strategy::SinglePortPowerCycle,
    };
    let expected = args
        .expected
        .or(configured)
        .or_else(|| {
            assessment
                .suspected_fallback
                .then_some(target.advertised)
                .flatten()
        })
        .or(assessment.expected)
        .or(match strategy {
            Strategy::DeviceReset | Strategy::InterfaceRebind => target.speed,
            _ => None,
        });
    if args.dry_run || !options.apply || strategy == Strategy::Observe {
        let ports = backend.ports(snapshot)?;
        let mapping = ports.iter().find(|port| port.path == target.path);
        let data = json!({"strategy": strategy, "target": public_device(target),
            "device_name": super::label(target),
            "assessment": assessment, "expected_mbps": expected.map(Speed::mbps),
            "companion": mapping, "repeated_fault": fault, "previous_verified_mbps_at_port": historical_speed.map(Speed::mbps),
            "protected": target.protected || options.protected_paths.contains(&target.path),
            "dry_run": true});
        return output(args, "recovery_plan", data);
    }
    let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let recent = |event: &&serde_json::Value| {
        event["timestamp"]
            .as_u64()
            .is_some_and(|ts| time.saturating_sub(ts) < 3600)
    };
    if matching.iter().copied().filter(recent).count() >= 3 {
        return Err("recovery limit reached for this device in the last hour".into());
    }
    let failures = matching
        .iter()
        .rev()
        .copied()
        .filter(recent)
        .take_while(|event| event["result"] != "RECOVERED")
        .count();
    let finished = |event: &serde_json::Value| {
        event["timestamp"]
            .as_u64()
            .map(|ts| ts.saturating_add(event["duration_ms"].as_u64().unwrap_or(0).div_ceil(1000)))
    };
    if matching
        .last()
        .and_then(|event| finished(event))
        .is_some_and(|previous| time.saturating_sub(previous) < (30 << failures))
    {
        return Err("recovery cooldown is active".into());
    }
    if let Some(parent) = &target.parent
        && history
            .iter()
            .rev()
            .find(|event| {
                event["event"] == "scoped_recovery"
                    && (event["target"]["hub"] == parent.as_str()
                        || event["before_ports"].as_array().is_some_and(|ports| {
                            ports.iter().any(|port| port["hub"] == parent.as_str())
                        }))
            })
            .and_then(finished)
            .is_some_and(|previous| time.saturating_sub(previous) < 4)
    {
        return Err("hub recovery cooldown is active".into());
    }

    let start = Instant::now();
    let report = {
        let report = scoped::execute(
            backend,
            scoped::Request {
                target,
                strategy,
                expected,
                protected_paths: &options.protected_paths,
                timing: PowerTiming {
                    off: Duration::from_secs(options.off_seconds),
                    settle: Duration::from_secs(options.settle_seconds),
                    usb3_first: !options.usb2_first,
                },
            },
            &mut profile,
        );
        let mut data = match &report {
            Ok(report) => {
                let mut data = serde_json::to_value(report)?;
                data["before"] = public_device(&report.before);
                data["after"] = report
                    .after
                    .as_ref()
                    .map_or(serde_json::Value::Null, public_device);
                data["physical_vbus"] = if report.vbus_confirmed == Some(false) {
                    json!("UNVERIFIED")
                } else {
                    serde_json::Value::Null
                };
                data["cross_port_impact"] = json!(if report.affected_ports.is_empty() {
                    "NOT_OBSERVED"
                } else {
                    "DETECTED"
                });
                data
            }
            Err(error) => {
                json!({"result":"FAILED", "strategy":strategy, "failure":error.to_string()})
            }
        };
        data["event"] = json!("scoped_recovery");
        data["schema_version"] = json!(1);
        data["target"] = public_device(target);
        data["expected_mbps"] = json!(expected.map(Speed::mbps));
        data["timestamp"] = json!(time);
        data["duration_ms"] = json!(start.elapsed().as_millis());
        data["repeated_fault"] = json!(fault);
        audit::experiment(&data)?;
        data["device_name"] = json!(super::label(target));
        output(args, "recovery", data)?;
        report?
    };
    if report.result == scoped::ResultStatus::Failed {
        return Err("recovery failed; see the reported evidence".into());
    }
    Ok(())
}

#[cfg(all(target_os = "linux", feature = "linux-native"))]
fn guarded<T>(action: impl FnOnce() -> Result<T>) -> Result<T> {
    let _lock = audit::recovery_lock()?;
    usbteroid::backend::linux::with_recovery_signals_blocked(action)?
}

#[cfg(not(all(target_os = "linux", feature = "linux-native")))]
fn guarded<T>(_: impl FnOnce() -> Result<T>) -> Result<T> {
    Err("recovery requires the Linux native backend".into())
}

pub(super) fn history(args: &Args) -> Result {
    let events: Vec<_> = audit::read()?
        .unwrap_or_default()
        .into_iter()
        .filter(|event| {
            (event["event"] == "scoped_recovery" || event["event"] == "scoped_port_reset")
                && args
                    .device
                    .as_ref()
                    .is_none_or(|path| event["target"]["path"] == *path)
        })
        .collect();
    let attempts = events.len();
    let recovered = events
        .iter()
        .filter(|event| event["result"] == "RECOVERED")
        .count();
    let commands_ok = events
        .iter()
        .filter(|event| event["command_succeeded"] == true)
        .count();
    let commands_attempted = events
        .iter()
        .filter(|event| event["command_succeeded"].is_boolean())
        .count();
    output(
        args,
        "recovery_history",
        json!({
            "attempts": attempts, "recovered": recovered,
            "recovery_rate": (attempts > 0).then(|| recovered as f64 / attempts as f64),
            "commands_ok": commands_ok, "commands_attempted": commands_attempted,
            "command_success_rate": (commands_attempted > 0).then(|| commands_ok as f64 / commands_attempted as f64),
            "events": events
        }),
    )
}

pub(super) fn warm(args: &Args, backend: &mut dyn Backend, path: &str, apply: bool) -> Result {
    if !apply || args.dry_run {
        return output(args, "warm_reset_plan", json!({"path":path,"dry_run":true}));
    }
    guarded(|| {
        let snapshot = backend.snapshot()?;
        let target = match args.device.as_deref() {
            Some(device_path) if device_path == path => Some(
                snapshot
                    .iter()
                    .find(|d| d.path == path)
                    .ok_or("warm reset target is not enumerated")?,
            ),
            Some(_) => return Err("--device must match --port for warm reset".into()),
            None => None,
        };
        let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let start = Instant::now();
        let result = backend.warm_reset(path, target);
        let mut data = match &result {
            Ok(evidence) => {
                json!({"command_succeeded": true, "result": "UNVERIFIED", "evidence": evidence})
            }
            Err(error) => {
                json!({"command_succeeded": false, "result": "FAILED", "failure": error.to_string()})
            }
        };
        data["event"] = json!("scoped_port_reset");
        data["schema_version"] = json!(1);
        data["strategy"] = json!("warm_reset");
        data["target"] = target.map_or_else(|| json!({"path": path}), public_device);
        data["timestamp"] = json!(time);
        data["duration_ms"] = json!(start.elapsed().as_millis());
        audit::experiment(&data)?;
        output(args, "warm_reset", data)?;
        result?;
        Ok(())
    })
}
