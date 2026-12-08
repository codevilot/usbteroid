mod service;
#[cfg(all(target_os = "linux", feature = "linux-native"))]
mod telemetry;

use clap::{Parser, Subcommand};
use serde::Serialize;
use std::{
    io::IsTerminal,
    time::{Duration, Instant},
};
use usbteroid::{
    backend::Backend,
    diagnostics::{assess, common_paths},
    model::{Device, Speed, Status},
    monitor::Monitor,
    recovery, scenarios,
};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, global = true, conflicts_with = "quiet")]
    verbose: bool,
    #[arg(long, global = true)]
    quiet: bool,
    #[arg(long, global = true)]
    device: Option<String>,
    #[arg(long, global = true)]
    dry_run: bool,
    /// Total observation time in seconds for watch, auto, and bandwidth.
    #[arg(long, global = true)]
    timeout: Option<u64>,
    #[arg(long, global = true)]
    no_color: bool,
    /// Override the expected nominal speed in Mbps.
    #[arg(long, global = true, requires = "device", value_parser = parse_speed)]
    expected: Option<Speed>,
}

fn parse_speed(value: &str) -> std::result::Result<Speed, String> {
    Speed::parse(value).ok_or_else(|| "expected one of 1.5, 12, 480, 5000, 10000, 20000".into())
}

#[derive(Subcommand)]
enum Command {
    Watch,
    Tree,
    Doctor,
    Heal {
        #[arg(long)]
        apply: bool,
        /// Confirm a persistent communication fault on the selected device.
        #[arg(long, requires = "device")]
        communication_fault: bool,
    },
    Auto,
    Bandwidth {
        /// Sample bulk and interrupt USB completions through Linux usbmon.
        #[arg(long)]
        usbmon: bool,
    },
    Capabilities,
    Logs,
    Simulate {
        #[arg(default_value = "all")]
        scenario: String,
        #[arg(long, default_value_t = 42)]
        seed: u64,
    },
    Service {
        #[command(subcommand)]
        command: service::Command,
    },
}

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn emit<T: Serialize>(kind: &str, data: T) -> Result {
    println!(
        "{}",
        serde_json::to_string(
            &serde_json::json!({"schema_version": 1, "type": kind, "data": data})
        )?
    );
    Ok(())
}

fn selected(args: &Args, device: &Device) -> bool {
    args.device.as_ref().is_none_or(|path| path == &device.path)
}

pub fn run() -> Result {
    let args = Args::parse();
    match &args.command {
        Some(Command::Simulate { scenario, seed }) => {
            let single = [scenario.as_str()];
            let names = if scenario == "all" {
                scenarios::NAMES
            } else {
                &single
            };
            let results = names
                .iter()
                .map(|name| scenarios::run(name, *seed))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if args.json {
                emit("simulation", &results)?;
            } else {
                for result in &results {
                    println!(
                        "{} {}",
                        if result.passed { "PASS" } else { "FAIL" },
                        result.name
                    );
                    if args.verbose || !result.passed {
                        println!("  {:?}", result.checks);
                    }
                }
            }
            if results.iter().any(|r| !r.passed) {
                return Err("scenario checks failed".into());
            }
            Ok(())
        }
        Some(Command::Service { command }) => service::run(command, args.dry_run, args.json),
        _ => native(&args),
    }
}

#[cfg(all(target_os = "linux", feature = "linux-native"))]
fn native(args: &Args) -> Result {
    let mut backend = usbteroid::backend::linux::Linux::default();
    if matches!(args.command, Some(Command::Watch | Command::Auto))
        && let Err(error) = backend.subscribe()
        && !args.quiet
    {
        eprintln!("usbteroid: netlink unavailable ({error}); sampling sysfs every 2 seconds");
    }
    execute(args, &mut backend)
}

#[cfg(not(all(target_os = "linux", feature = "linux-native")))]
fn native(args: &Args) -> Result {
    struct Unsupported;
    impl Backend for Unsupported {
        fn snapshot(&self) -> std::result::Result<Vec<Device>, usbteroid::backend::Error> {
            Err(usbteroid::backend::Error::Unsupported(
                "Linux native backend; run simulate on this platform",
            ))
        }
        fn capabilities(&self, _: Option<&Device>) -> usbteroid::backend::Capabilities {
            use usbteroid::backend::Support::Unsupported as No;
            usbteroid::backend::Capabilities {
                discovery: No,
                events: No,
                device_reset: No,
                port_reset: No,
                power_cycle: No,
                urb_counter: No,
                usbmon: No,
                kernel_log: No,
                ftrace: No,
                xhci_trace: No,
            }
        }
    }
    execute(args, &mut Unsupported)
}

fn execute(args: &Args, backend: &mut dyn Backend) -> Result {
    if matches!(args.command, Some(Command::Capabilities)) && args.device.is_none() {
        let caps = backend.capabilities(None);
        return if args.json {
            emit("capabilities", caps)
        } else {
            println!("{caps:#?}");
            Ok(())
        };
    }
    if matches!(args.command, Some(Command::Logs)) {
        return service::logs(args.json, args.device.as_deref());
    }
    let snapshot = backend.snapshot()?;
    let devices: Vec<_> = snapshot
        .iter()
        .filter(|device| selected(args, device))
        .collect();
    if devices.is_empty()
        && args.device.is_some()
        && !matches!(args.command, Some(Command::Watch | Command::Auto))
    {
        return Err("USB path was not found".into());
    }
    match args.command {
        Some(Command::Watch | Command::Auto) => watch(args, backend, snapshot),
        Some(Command::Tree) => tree(args, &snapshot, &devices),
        Some(Command::Bandwidth { usbmon: true }) => {
            #[cfg(all(target_os = "linux", feature = "linux-native"))]
            {
                telemetry::bandwidth(args, backend, &snapshot, &devices)
            }
            #[cfg(not(all(target_os = "linux", feature = "linux-native")))]
            {
                Err("usbmon capture requires the Linux native backend".into())
            }
        }
        Some(Command::Bandwidth { usbmon: false }) => bandwidth(args, backend, &devices),
        Some(Command::Capabilities) => {
            let caps = backend.capabilities(devices.first().copied());
            if args.json {
                emit("capabilities", caps)
            } else {
                println!("{caps:#?}");
                Ok(())
            }
        }
        _ => report(args, backend, &snapshot, &devices),
    }
}

fn tree(args: &Args, snapshot: &[Device], devices: &[&Device]) -> Result {
    if args.json {
        return emit("topology", devices);
    }
    let mut paths: Vec<_> = devices
        .iter()
        .map(|&device| {
            let mut chain = usbteroid::diagnostics::ancestors(device, snapshot);
            chain.reverse();
            chain.push(device);
            (device.controller.as_deref(), chain, device)
        })
        .collect();
    paths.sort_by(|(left, left_chain, _), (right, right_chain, _)| {
        left.cmp(right).then_with(|| {
            left_chain
                .iter()
                .map(|d| &d.path)
                .cmp(right_chain.iter().map(|d| &d.path))
        })
    });
    let mut previous = None;
    for (controller, chain, device) in paths {
        if previous != Some(controller) {
            println!("Controller {}", controller.unwrap_or("unknown"));
            previous = Some(controller);
        }
        println!(
            "{:indent$}{}  {}",
            "",
            device.path,
            label(device),
            indent = 2 * chain.len()
        );
    }
    Ok(())
}

fn label(device: &Device) -> String {
    device
        .product
        .as_deref()
        .filter(|name| !name.chars().any(char::is_control))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{:04x}:{:04x}", device.vid, device.pid))
}

fn display(speed: Option<Speed>) -> String {
    speed.map_or_else(|| "UNKNOWN".into(), |value| format!("{}M", value.mbps()))
}

fn report(
    args: &Args,
    backend: &mut dyn Backend,
    snapshot: &[Device],
    devices: &[&Device],
) -> Result {
    let healing = matches!(args.command, Some(Command::Heal { .. }));
    let apply = matches!(args.command, Some(Command::Heal { apply: true, .. }));
    let communication_fault = matches!(
        args.command,
        Some(Command::Heal {
            communication_fault: true,
            ..
        })
    );
    let mut engine = recovery::Recovery::default();
    let doctor = matches!(args.command, Some(Command::Doctor));
    let mut rows = Vec::new();
    let mut affected = Vec::new();
    if !args.json && !args.quiet {
        println!(
            "USBteroid v{}\n\nUSB HEALTH\nPATH       CURRENT  EXPECTED  STATUS       DEVICE",
            env!("CARGO_PKG_VERSION")
        );
    }
    for &device in devices {
        let assessment = assess(device, snapshot, None, args.expected);
        if assessment.status == Status::Degraded {
            affected.push(device);
        }
        let plan = healing.then(|| {
            recovery::plan(
                backend,
                device,
                snapshot,
                &assessment,
                args.device.is_some(),
                communication_fault,
            )
        });
        let outcome = if let Some(plan) = &plan
            && (apply || args.dry_run)
        {
            Some(engine.execute(
                backend,
                recovery::Request {
                    device,
                    plan,
                    expected: assessment.expected,
                    now: Duration::ZERO,
                    dry_run: args.dry_run,
                    health: None,
                },
            )?)
        } else {
            None
        };
        let caps = (doctor || args.verbose).then(|| backend.capabilities(Some(device)));
        if !args.quiet && !args.json {
            let status = format!("{:?}", assessment.status).to_uppercase();
            let status = if !args.no_color
                && std::io::stdout().is_terminal()
                && assessment.status == Status::Degraded
            {
                format!("\x1b[33m{status}\x1b[0m")
            } else {
                status
            };
            println!(
                "{:10} {:8} {:9} {:12} {}",
                device.path,
                display(assessment.current),
                display(assessment.expected),
                status,
                label(device)
            );
            if let Some(plan) = &plan {
                println!("  {:?}  {}", plan.action, plan.reason);
            }
            if let Some(outcome) = &outcome {
                println!("  Outcome {outcome:?}");
            }
            if let Some(caps) = &caps {
                println!(
                    "  confidence {:?}, device reset {:?}, port reset {:?}, power cycle {:?}",
                    assessment.confidence, caps.device_reset, caps.port_reset, caps.power_cycle
                );
            }
        }
        if args.json {
            rows.push(serde_json::json!({"device": device, "assessment": assessment, "plan": plan, "outcome": outcome, "capabilities": caps}));
        }
    }
    let shared = common_paths(&affected, snapshot);
    if args.json {
        emit(
            if healing { "recovery_plan" } else { "health" },
            serde_json::json!({"devices": rows, "shared_paths": shared}),
        )?;
    } else if !args.quiet {
        for path in shared {
            println!(
                "Shared upstream {:?} {:?}  {}",
                path.hub,
                path.controller,
                path.devices.join(", ")
            );
        }
    }
    Ok(())
}

fn watch(args: &Args, backend: &mut dyn Backend, snapshot: Vec<Device>) -> Result {
    let mut monitor = Monitor::default();
    let start = Instant::now();
    let mut snapshot = snapshot;
    if matches!(args.command, Some(Command::Auto)) && !args.json && !args.quiet {
        println!("Monitoring USB events. Recovery requires verified fault and scope.");
    }
    loop {
        let changes = monitor.update(snapshot.clone(), start.elapsed());
        for event in changes
            .iter()
            .filter(|event| args.device.as_ref().is_none_or(|p| p == &event.path))
        {
            let assessment = snapshot
                .iter()
                .find(|d| d.path == event.path)
                .map(|device| assess(device, &snapshot, event.prior_peak_speed, args.expected));
            if args.json {
                emit(
                    "event",
                    serde_json::json!({"event": event, "assessment": assessment}),
                )?;
            } else if !args.quiet {
                println!(
                    "{:?} {} {} {:?}",
                    event.kind,
                    event.path,
                    display(event.speed),
                    assessment.map(|a| a.status)
                );
            }
        }
        let remaining = args
            .timeout
            .map(|s| Duration::from_secs(s).saturating_sub(start.elapsed()));
        if remaining == Some(Duration::ZERO) {
            return Ok(());
        }
        if backend.wait(remaining.unwrap_or(Duration::from_secs(3600)))? {
            snapshot = backend.snapshot()?;
        } else if remaining.is_some() {
            return Ok(());
        }
    }
}

fn bandwidth(args: &Args, backend: &mut dyn Backend, devices: &[&Device]) -> Result {
    let interval = Duration::from_secs(args.timeout.unwrap_or(1)).min(Duration::from_secs(60));
    let start = Instant::now();
    std::thread::sleep(interval);
    let after = backend.snapshot()?;
    let rows: Vec<_> = devices.iter().map(|before| {
        let current = after.iter().find(|d| d.path == before.path && d.bus == before.bus && d.address == before.address
            && usbteroid::model::same_physical_device(before, d, &after));
        let rate = current.and_then(|d| d.urb_count).zip(before.urb_count).and_then(|(a, b)| a.checked_sub(b))
            .map(|delta| delta as f64 / start.elapsed().as_secs_f64());
        serde_json::json!({"path": before.path, "urb_count": current.and_then(|d| d.urb_count), "urb_per_second": rate, "payload_bytes_per_second": null})
    }).collect();
    if args.json {
        emit("bandwidth", rows)?;
    } else {
        for row in rows {
            println!(
                "{}  URB/s {}  payload N/A",
                row["path"], row["urb_per_second"]
            );
        }
    }
    Ok(())
}
