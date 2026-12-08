use crate::{
    backend::{
        Backend, Clock, Error,
        mock::{Mock, State},
    },
    diagnostics::{assess, common_paths},
    model::{Device, Speed, Status},
    monitor::{EventKind, Monitor},
    recovery::{self, Action, Outcome, Recovery, Request},
};
use serde::Serialize;
use std::time::Duration;

pub const NAMES: &[&str] = &[
    "slow-insertion",
    "fallback",
    "disconnect",
    "hub-failure",
    "protocol-error",
    "power-failure",
    "unsupported-recovery",
    "protected-device",
    "recovery-failure",
    "incorrect-speed-assumption",
    "random",
];

#[derive(Serialize)]
pub struct Scenario {
    pub name: String,
    pub passed: bool,
    pub checks: Vec<(&'static str, bool)>,
    pub simulated_ms: u128,
}

pub fn fixture(count: usize) -> Mock {
    let mut backend = Mock::default();
    for (bus, speed) in [(1, Speed::High), (2, Speed::Super)] {
        backend.insert(
            Device {
                path: format!("usb{bus}"),
                root: format!("usb{bus}"),
                bus,
                class: 9,
                speed: Some(speed),
                protected: true,
                controller: Some("virtual-controller".into()),
                ..Device::default()
            },
            speed,
        );
        backend.insert(
            Device {
                path: format!("{bus}-1"),
                root: format!("usb{bus}"),
                parent: Some(format!("usb{bus}")),
                bus,
                class: 9,
                speed: Some(speed),
                protected: true,
                controller: Some("virtual-controller".into()),
                ..Device::default()
            },
            speed,
        );
    }
    for i in 1..=count {
        backend.insert(
            Device {
                path: format!("2-1.{i}"),
                parent: Some("2-1".into()),
                root: "usb2".into(),
                bus: 2,
                address: i as u16 + 2,
                vid: 0xffff,
                pid: 1,
                serial: Some(format!("virtual-{i}")),
                controller: Some("virtual-controller".into()),
                speed: Some(Speed::Super),
                advertised: Some(Speed::Super),
                urb_count: Some(1),
                drivers: vec!["virtual".into()],
                ..Device::default()
            },
            Speed::Super,
        );
    }
    backend
}

fn attempt_on(
    backend: &mut Mock,
    recovery: &mut Recovery,
    fault: bool,
    path: &str,
) -> Result<(Action, Outcome), Error> {
    let snapshot = backend.snapshot()?;
    let device = snapshot
        .iter()
        .find(|d| d.path == path)
        .ok_or(Error::TargetChanged)?;
    let assessment = assess(device, &snapshot, None, Some(Speed::Super));
    let plan = recovery::plan(backend, device, &snapshot, &assessment, true, fault);
    let now = backend.clock.now();
    let outcome = recovery.execute(
        backend,
        Request {
            device,
            plan: &plan,
            expected: assessment.expected,
            now,
            dry_run: false,
            health: None,
        },
    )?;
    Ok((plan.action, outcome))
}

fn attempt(
    backend: &mut Mock,
    recovery: &mut Recovery,
    fault: bool,
) -> Result<(Action, Outcome), Error> {
    attempt_on(backend, recovery, fault, "2-1.1")
}

pub fn run(name: &str, seed: u64) -> Result<Scenario, Error> {
    let mut backend = fixture(3);
    let mut recovery = Recovery::default();
    let mut monitor = Monitor::default();
    let mut checks = Vec::new();
    let path = "2-1.1";
    monitor.update(backend.snapshot()?, backend.clock.now());
    match name {
        "slow-insertion" => {
            backend.fallback(path);
            backend.clock.sleep(Duration::from_millis(500));
            checks.push((
                "port recovery restores SuperSpeed",
                attempt(&mut backend, &mut recovery, false)?
                    == (Action::PortReset, Outcome::UsbVerified),
            ));
            backend.fallback(path);
            backend
                .nodes
                .get_mut(path)
                .ok_or(Error::TargetChanged)?
                .permanent_fault = true;
            backend.clock.sleep(Duration::from_secs(8));
            checks.push((
                "physical fault remains unverified",
                attempt(&mut backend, &mut recovery, false).is_err(),
            ));
        }
        "fallback" => {
            backend.set_state(path, State::Disconnected);
            monitor.update(backend.snapshot()?, backend.clock.now());
            backend.fallback(path);
            let snapshot = backend.snapshot()?;
            let device = snapshot
                .iter()
                .find(|d| d.path == path)
                .ok_or(Error::TargetChanged)?;
            checks.push((
                "history detects fallback",
                assess(
                    device,
                    &snapshot,
                    monitor.best_speed(device, &snapshot),
                    None,
                )
                .status
                    == Status::Degraded,
            ));
            let mut node = backend.nodes.remove(path).ok_or(Error::TargetChanged)?;
            node.device.path = "1-1.1".into();
            node.device.parent = Some("1-1".into());
            node.device.root = "usb1".into();
            node.device.bus = 1;
            node.device.companion = Some(path.into());
            node.move_to_companion = true;
            backend.nodes.insert("1-1.1".into(), node);
            checks.push((
                "same-device recovery verifies a companion path and new address",
                attempt_on(&mut backend, &mut recovery, false, "1-1.1")?
                    == (Action::PortReset, Outcome::UsbVerified)
                    && backend
                        .nodes
                        .get(path)
                        .is_some_and(|node| node.device.address == 4),
            ));
        }
        "disconnect" => {
            for _ in 0..2 {
                backend.set_state(path, State::Disconnected);
                monitor.update(backend.snapshot()?, backend.clock.now());
                backend.set_state(path, State::Connected);
                monitor.update(backend.snapshot()?, backend.clock.now());
            }
            checks.push((
                "disconnect and instability emitted",
                monitor
                    .events()
                    .iter()
                    .any(|e| e.kind == EventKind::Disconnected)
                    && monitor
                        .events()
                        .iter()
                        .any(|e| e.kind == EventKind::Unstable),
            ));
        }
        "hub-failure" => {
            backend.fallback(path);
            backend.fallback("2-1.2");
            let snapshot = backend.snapshot()?;
            let impacted: Vec<_> = snapshot
                .iter()
                .filter(|d| d.class != 9 && d.speed == Some(Speed::High))
                .collect();
            checks.push((
                "shared upstream hub found",
                common_paths(&impacted, &snapshot)
                    .iter()
                    .any(|g| g.hub.as_deref() == Some("2-1") && g.devices.len() == 2),
            ));
            checks.push((
                "duplicate recovery suppressed",
                attempt(&mut backend, &mut recovery, false)?.1 == Outcome::UsbVerified
                    && attempt_on(&mut backend, &mut recovery, false, "2-1.2")?.1
                        == Outcome::CoolingDown,
            ));
        }
        "protocol-error" | "unsupported-recovery" => {
            if name == "unsupported-recovery" {
                backend.port = false;
                backend.power = false;
            }
            for _ in 0..3 {
                backend.communication_error(path);
            }
            let fault = backend
                .nodes
                .get(path)
                .is_some_and(|node| node.communication_errors >= 3);
            checks.push((
                "device reset clears communication errors",
                attempt(&mut backend, &mut recovery, fault)?
                    == (Action::DeviceReset, Outcome::UsbVerified)
                    && backend
                        .nodes
                        .get(path)
                        .is_some_and(|node| node.communication_errors == 0),
            ));
        }
        "power-failure" => {
            backend.port = false;
            backend.fallback(path);
            checks.push((
                "power cycle verified",
                attempt(&mut backend, &mut recovery, false)?
                    == (Action::PowerCycle, Outcome::UsbVerified)
                    && backend
                        .transitions
                        .iter()
                        .any(|(_, state)| *state == State::PowerOff),
            ));
        }
        "protected-device" => {
            backend
                .nodes
                .get_mut(path)
                .ok_or(Error::TargetChanged)?
                .device
                .protected = true;
            backend.fallback(path);
            let snapshot = backend.snapshot()?;
            let hub = snapshot
                .iter()
                .find(|d| d.path == "2-1")
                .ok_or(Error::TargetChanged)?;
            checks.push((
                "protected descendant and full impact detected",
                recovery::hub_has_protected_devices(hub, &snapshot)
                    && recovery::hub_impact(hub, &snapshot).len() == 4,
            ));
            checks.push((
                "protected target untouched",
                attempt(&mut backend, &mut recovery, true)?.0 == Action::Observe,
            ));
        }
        "recovery-failure" => {
            backend.fallback(path);
            backend
                .nodes
                .get_mut(path)
                .ok_or(Error::TargetChanged)?
                .permanent_fault = true;
            for _ in 0..3 {
                checks.push((
                    "attempt fails",
                    attempt(&mut backend, &mut recovery, false).is_err(),
                ));
                backend.clock.sleep(Duration::from_secs(20));
            }
            checks.push((
                "circuit breaker opens",
                attempt(&mut backend, &mut recovery, false)?.1 == Outcome::CircuitOpen,
            ));
        }
        "incorrect-speed-assumption" => {
            let node = backend.nodes.get_mut(path).ok_or(Error::TargetChanged)?;
            node.device.advertised = Some(Speed::High);
            backend.fallback(path);
            let mut snapshot = backend.snapshot()?;
            let current = snapshot
                .iter()
                .find(|d| d.path == path)
                .ok_or(Error::TargetChanged)?
                .clone();
            checks.push((
                "native USB 2 is healthy",
                assess(&current, &snapshot, None, None).status == Status::Healthy,
            ));
            for hub in snapshot.iter_mut().filter(|d| d.class == 9) {
                hub.speed = Some(Speed::High);
            }
            checks.push(("unproven USB 2 path remains observe-only", {
                let assessment = assess(&current, &snapshot, Some(Speed::Super), None);
                recovery::plan(&backend, &current, &snapshot, &assessment, true, false).action
                    == Action::Observe
            }));
        }
        "random" => {
            let mut value = seed;
            backend = fixture(100);
            let mut flash = false;
            for _ in 0..1000 {
                value = value.wrapping_mul(6364136223846793005).wrapping_add(1);
                let path = format!("2-1.{}", (value >> 32) % 100 + 1);
                match (value >> 24) % 5 {
                    0 => backend.set_state(&path, State::Disconnected),
                    1 => backend.set_state(&path, State::Connected),
                    2 => backend.fallback(&path),
                    3 => backend.communication_error(&path),
                    _ => {
                        backend.permitted = !backend.permitted;
                        if let Some(device) =
                            backend.snapshot()?.into_iter().find(|d| d.path == path)
                        {
                            flash |= backend.recover(&device, Action::PowerCycle).is_err();
                        }
                    }
                }
                monitor.update(backend.snapshot()?, backend.clock.now());
            }
            checks.push((
                "bounded events and injected failures",
                flash && monitor.events().len() <= 256 && backend.transitions.len() <= 256,
            ));
        }
        _ => return Err(Error::Unsupported("scenario")),
    }
    Ok(Scenario {
        name: name.to_owned(),
        passed: checks.iter().all(|(_, pass)| *pass),
        checks,
        simulated_ms: backend.clock.now().as_millis(),
    })
}
