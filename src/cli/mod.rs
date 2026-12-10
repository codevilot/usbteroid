mod audit;
mod hardware;
#[path = "recovery.rs"]
mod scoped_cli;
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
    /// Confirm the named USB target is in an isolated, approved test environment.
    #[arg(long, global = true, requires = "device")]
    approve_isolated: bool,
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
    Monitor {
        #[arg(long)]
        watch: bool,
    },
    Topology {
        #[arg(long)]
        companion: bool,
    },
    Diagnose {
        #[arg(long)]
        superspeed: bool,
    },
    Recover(scoped_cli::Options),
    Reset {
        #[arg(long, required = true)]
        warm: bool,
        #[arg(long)]
        port: String,
        #[arg(long)]
        apply: bool,
    },
    History,
    Tree,
    Doctor,
    Heal {
        #[arg(long)]
        apply: bool,
        /// Confirm a persistent communication fault on the selected device.
        #[arg(long, requires = "device")]
        communication_fault: bool,
        /// Select interface driver rebind for the confirmed communication fault.
        #[arg(long, requires = "communication_fault")]
        rebind: bool,
    },
    /// Inspect hardware and optionally run one approved isolated experiment.
    Test {
        #[arg(long, value_enum, requires = "device")]
        method: Option<hardware::Method>,
        #[arg(long, requires_all = ["device", "method"])]
        apply: bool,
        #[arg(long, value_enum, default_value_t = hardware::Environment::Unspecified)]
        environment: hardware::Environment,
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
    if matches!(
        args.command,
        Some(Command::Heal { apply: true, .. } | Command::Test { apply: true, .. })
    ) && !args.dry_run
        && !args.approve_isolated
    {
        return Err("--apply requires --device and --approve-isolated".into());
    }

    if let Some(Command::Recover(options)) = &args.command
        && options.apply
        && !args.dry_run
        && !args.approve_isolated
    {
        return Err("--apply requires --device and --approve-isolated".into());
    }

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
    if let Some(Command::Recover(options)) = &args.command
        && let Some((vid, pid)) = options.vendor_device
        && let Some(path) = &args.device
    {
        backend.allow_unbound_vendor_device(path.clone(), vid, pid);
    }
    if matches!(
        args.command,
        Some(Command::Test {
            apply: true,
            method: Some(hardware::Method::PowerCycle),
            ..
        })
    ) && !args.dry_run
        && args.approve_isolated
        && let Some(path) = &args.device
    {
        backend.authorize_power_experiment(path);
    }
    if matches!(
        args.command,
        Some(Command::Watch | Command::Auto | Command::Monitor { watch: true })
    ) && let Err(error) = backend.subscribe()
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
                driver_rebind: No,
                hub_recovery: No,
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
    if matches!(args.command, Some(Command::History)) {
        return scoped_cli::history(args);
    }
    if let Some(Command::Reset {
        warm: true,
        ref port,
        apply,
    }) = args.command
    {
        return scoped_cli::warm(args, backend, port, apply);
    }
    if matches!(args.command, Some(Command::Logs)) {
        return match audit::read()? {
            Some(_) if args.device.is_some() => service::logs(args.json, args.device.as_deref()),
            Some(events) if args.json => {
                let recovered = events
                    .iter()
                    .filter(|event| event["result"] == "recovered")
                    .count();
                emit(
                    "recovery_logs",
                    serde_json::json!({"attempts": events.len(), "recovered": recovered, "events": events}),
                )
            }
            Some(events) => {
                for event in events {
                    println!("{event}");
                }
                Ok(())
            }
            None => service::logs(args.json, args.device.as_deref()),
        };
    }
    let snapshot = backend.snapshot()?;
    let devices: Vec<_> = snapshot
        .iter()
        .filter(|device| selected(args, device))
        .collect();
    if devices.is_empty()
        && args.device.is_some()
        && !matches!(
            args.command,
            Some(Command::Watch | Command::Auto | Command::Monitor { watch: true })
        )
    {
        return Err("USB path was not found".into());
    }
    match args.command {
        Some(Command::Topology { companion }) => {
            let ports = if companion {
                backend.ports(&snapshot)?
            } else {
                Vec::new()
            };
            let devices: Vec<_> = devices.into_iter().map(scoped_cli::public_device).collect();
            scoped_cli::output(
                args,
                "topology",
                serde_json::json!({"devices":devices,"ports":ports}),
            )
        }
        Some(Command::Diagnose { superspeed }) => {
            let report: Vec<_> = devices
                .into_iter()
                .filter(|d| !superspeed || d.class != 9)
                .map(|d| {
                    let mut d = d.clone();
                    d.advertised = backend.advertised_speed(&d);
                    let assessment = assess(&d, &snapshot, None, args.expected);
                    let nominal = args.expected.or(d.advertised).or(assessment.expected);
                    serde_json::json!({"device":scoped_cli::public_device(&d),
                        "expected_nominal_mbps":nominal.map(Speed::mbps), "assessment":assessment})
                })
                .collect();
            scoped_cli::output(args, "diagnosis", serde_json::json!(report))
        }
        Some(Command::Recover(ref options)) => {
            let target = args
                .device
                .as_ref()
                .and(devices.first().copied())
                .ok_or("recover requires --device and an enumerated target")?;
            scoped_cli::run(args, options, backend, &snapshot, target)
        }
        Some(Command::Watch | Command::Auto | Command::Monitor { watch: true }) => {
            watch(args, backend, snapshot)
        }
        Some(Command::Test {
            method,
            apply,
            environment,
        }) => hardware::run(
            args,
            backend,
            &snapshot,
            &devices,
            method,
            apply && !args.dry_run,
            environment,
        ),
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
    let rebind = matches!(args.command, Some(Command::Heal { rebind: true, .. }));
    let mut failed = false;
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
        let plan = (healing || doctor).then(|| {
            let mut plan = recovery::plan(
                backend,
                device,
                snapshot,
                &assessment,
                args.device.is_some(),
                communication_fault,
            );
            if rebind && plan.action == recovery::Action::DeviceReset {
                if backend.capabilities(Some(device)).driver_rebind
                    == usbteroid::backend::Support::Supported
                {
                    plan.action = recovery::Action::DriverRebind;
                } else {
                    plan = recovery::Plan {
                        action: recovery::Action::Observe,
                        impact: vec![],
                        reason: "interface driver rebind unavailable",
                    };
                }
            }
            plan
        });
        let outcome = if let Some(plan) = &plan
            && (apply || args.dry_run)
        {
            Some(apply_plan(
                args,
                backend,
                &mut engine,
                device,
                plan,
                assessment.expected,
                Duration::ZERO,
                !apply || args.dry_run,
            )?)
        } else {
            None
        };
        failed |= apply
            && !args.dry_run
            && matches!(
                outcome,
                Some(
                    recovery::Outcome::Failed
                        | recovery::Outcome::Unsafe
                        | recovery::Outcome::Unsupported
                )
            );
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
                    "  confidence {:?}, device reset {:?}, driver rebind {:?}, port reset {:?}, power cycle {:?}, hub recovery {:?}",
                    assessment.confidence,
                    caps.device_reset,
                    caps.driver_rebind,
                    caps.port_reset,
                    caps.power_cycle,
                    caps.hub_recovery
                );
            }
        }
        if args.json {
            rows.push(serde_json::json!({"device": device, "assessment": assessment, "plan": plan, "outcome": outcome, "capabilities": caps}));
        }
    }
    let shared = common_paths(&affected, snapshot);
    let trace_formats = if doctor {
        backend.trace_formats()
    } else {
        Vec::new()
    };
    if args.json {
        emit(
            if healing { "recovery_plan" } else { "health" },
            serde_json::json!({"devices": rows, "shared_paths": shared, "xhci_trace_formats": trace_formats}),
        )?;
    } else if !args.quiet {
        for format in trace_formats {
            println!("xHCI {} fields {}", format.event, format.fields.join(", "));
        }
        for path in shared {
            println!(
                "Shared upstream {:?} {:?}  {}",
                path.hub,
                path.controller,
                path.devices.join(", ")
            );
        }
    }
    if failed {
        return Err("applied recovery failed; see the recovery outcome".into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn apply_plan(
    args: &Args,
    backend: &mut dyn Backend,
    engine: &mut recovery::Recovery,
    device: &Device,
    plan: &recovery::Plan,
    expected: Option<Speed>,
    now: Duration,
    dry_run: bool,
) -> Result<recovery::Outcome> {
    use recovery::{Action, Outcome, Request};
    let start = Instant::now();
    let result = engine.execute(
        backend,
        Request {
            device,
            plan,
            expected,
            now,
            dry_run,
            health: None,
        },
    );
    if !dry_run
        && plan.action != Action::Observe
        && !matches!(
            result,
            Ok(Outcome::Busy | Outcome::CoolingDown | Outcome::CircuitOpen)
        )
        && let Err(error) = audit::record(device, expected, plan.action, &result, start.elapsed())
        && !args.quiet
    {
        eprintln!("usbteroid: recovery audit write failed: {error}");
    }
    match result {
        Ok(outcome) => Ok(outcome),
        Err(error) => {
            if !args.quiet {
                eprintln!("usbteroid: recovery failed: {error}");
            }
            Ok(match error {
                usbteroid::backend::Error::Unsupported(_) => Outcome::Unsupported,
                usbteroid::backend::Error::TargetChanged => Outcome::Unsafe,
                _ => Outcome::Failed,
            })
        }
    }
}

fn watch(args: &Args, backend: &mut dyn Backend, snapshot: Vec<Device>) -> Result {
    let automatic = matches!(args.command, Some(Command::Auto)) && args.device.is_some();
    let mut automation = usbteroid::automatic::Automatic::default();
    let mut engine = recovery::Recovery::automatic();
    let approved_device = if automatic && args.approve_isolated && !args.dry_run {
        let device = snapshot.iter().find(|device| {
            selected(args, device)
                && !device.protected
                && usbteroid::model::same_physical_device(device, device, &snapshot)
        });
        Some(device.cloned().ok_or("automatic recovery requires the approved device to be present and uniquely identifiable at startup")?)
    } else {
        None
    };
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
        if automatic {
            if let Some(device) = snapshot.iter().find(|d| selected(args, d) && !d.protected) {
                let history = monitor.best_speed(device, &snapshot);
                let assessment = assess(device, &snapshot, history, args.expected);
                let budget = args.timeout.map_or(Duration::from_secs(1), |seconds| {
                    Duration::from_secs(seconds)
                        .saturating_sub(start.elapsed())
                        .min(Duration::from_secs(1))
                });
                let fault = if budget.is_zero() || assessment.status == Status::Degraded {
                    false
                } else {
                    match backend.communication_fault(device, budget) {
                        Ok(value) => value,
                        Err(error) => {
                            if !args.quiet {
                                eprintln!("usbteroid: communication sampling failed: {error}");
                            }
                            false
                        }
                    }
                };
                if let Some(plan) = automation.evaluate(
                    backend,
                    device,
                    &snapshot,
                    usbteroid::automatic::Signals {
                        assessment: &assessment,
                        history,
                        communication_fault: fault,
                        now: start.elapsed(),
                    },
                ) {
                    let outcome = apply_plan(
                        args,
                        backend,
                        &mut engine,
                        device,
                        &plan,
                        assessment.expected,
                        start.elapsed(),
                        approved_device.as_ref().is_none_or(|approved| {
                            !usbteroid::model::same_physical_device(approved, device, &snapshot)
                        }),
                    )?;
                    if args.json {
                        emit(
                            "automatic_recovery",
                            serde_json::json!({"path": device.path, "plan": plan, "outcome": outcome}),
                        )?;
                    } else if !args.quiet {
                        println!(
                            "{:?} {}  {}  {:?}",
                            plan.action, device.path, plan.reason, outcome
                        );
                    }
                }
            } else {
                automation = usbteroid::automatic::Automatic::default();
            }
        }
        let remaining = args
            .timeout
            .map(|s| Duration::from_secs(s).saturating_sub(start.elapsed()));
        if remaining == Some(Duration::ZERO) {
            return Ok(());
        }
        let wait = remaining.unwrap_or(Duration::from_secs(3600));
        if backend.wait(if automatic {
            wait.min(Duration::from_secs(1))
        } else {
            wait
        })? || automatic
        {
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
