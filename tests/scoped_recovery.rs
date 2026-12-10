use std::time::Duration;
use usbteroid::{
    backend::{Backend, mock::Mock},
    diagnostics::assess,
    model::{Device, Speed, Status},
    scenarios::fixture,
    scoped::{self, Hooks, Request, ResultStatus, Stage, Strategy},
    topology::{Mapping, Port, PortStatus, PowerTiming},
};

fn paired() -> (Mock, Device) {
    let mut backend = fixture(2);
    let mut device = backend.nodes.remove("2-1.1").unwrap().device;
    device.bus = 1;
    device.path = "1-1.4".into();
    device.parent = Some("1-1".into());
    device.root = "usb1".into();
    device.speed = Some(Speed::High);
    device.companion = Some("2-1.5".into());
    backend.insert(device.clone(), Speed::High);
    let port = |path: &str, hub: &str, peer: &str| Port {
        path: path.into(),
        hub: hub.into(),
        companion: Some(peer.into()),
        mapping: Mapping::Verified,
        individual_power: Some(true),
        status: Some(PortStatus {
            enabled: true,
            connected: path == device.path,
            powered: true,
            link: None,
            change: 0,
        }),
    };
    backend.ports = vec![port("1-1.4", "1-1", "2-1.5"), port("2-1.5", "2-1", "1-1.4")];
    (backend, device)
}

#[derive(Default)]
struct Application {
    fail_pre: bool,
    ran: Vec<Stage>,
}

impl Hooks for Application {
    fn run(&mut self, stage: Stage) -> Option<bool> {
        self.ran.push(stage);
        Some(stage != Stage::PreRecovery || !self.fail_pre)
    }
}

fn request(target: &Device) -> Request<'_> {
    Request {
        target,
        strategy: Strategy::CompanionPowerCycle,
        expected: Some(Speed::Super),
        timing: PowerTiming::default(),
        protected_paths: &[],
    }
}

#[test]
fn coordinated_recovery_keeps_verification_and_cleanup_independent() {
    let (mut backend, target) = paired();
    let snapshot = backend.snapshot().unwrap();
    let assessment = assess(&target, &snapshot, Some(Speed::Super), None);
    assert_eq!(assessment.status, Status::Degraded);
    assert_eq!(
        scoped::choose(&backend, &target, &assessment, false, false),
        Strategy::Observe
    );

    let mut hooks = Application::default();
    backend.ports[1].mapping = Mapping::Inferred;
    assert!(scoped::execute(&mut backend, request(&target), &mut hooks).is_err());
    backend.ports[1].mapping = Mapping::Verified;
    assert!(
        scoped::execute(
            &mut backend,
            Request {
                protected_paths: &["2-1.2".into()],
                ..request(&target)
            },
            &mut hooks
        )
        .is_err()
    );
    assert!(hooks.ran.is_empty());
    assert!(backend.power_commands.is_empty());

    let mut hooks = Application {
        fail_pre: true,
        ..Default::default()
    };
    let report = scoped::execute(&mut backend, request(&target), &mut hooks).unwrap();
    assert_eq!(report.result, ResultStatus::Failed);
    assert_eq!(report.command_succeeded, None);
    assert_eq!(hooks.ran[..2], [Stage::PreRecovery, Stage::PostRecovery]);

    backend.fail_second_power_off = true;
    let report =
        scoped::execute(&mut backend, request(&target), &mut Application::default()).unwrap();
    assert_eq!(report.result, ResultStatus::Failed);
    assert!(report.power.unwrap().on_observed);
    assert_eq!(
        backend.power_commands,
        ["usb2-off", "usb3-off", "usb3-on", "usb2-on"]
    );

    backend.fail_second_power_off = false;
    let report =
        scoped::execute(&mut backend, request(&target), &mut Application::default()).unwrap();
    assert_eq!(report.result, ResultStatus::Degraded);
    assert!(report.reenumerated);
    assert_eq!(report.after.unwrap().address, target.address + 1);
    assert_eq!(report.data_flow, Some(true));
    assert_eq!(report.vbus_confirmed, Some(false));
    assert_eq!(report.command_succeeded, Some(true));

    let (mut backend, target) = paired();
    backend.disturbed_neighbor = Some("2-1.2".into());
    let report =
        scoped::execute(&mut backend, request(&target), &mut Application::default()).unwrap();
    assert_eq!(report.result, ResultStatus::Failed);
    assert_eq!(report.affected_ports, ["2-1.2"]);
    assert!(report.power.unwrap().on_observed);

    for _ in 0..3 {
        backend.communication_error(&target.path);
    }
    assert!(
        backend
            .communication_fault(&target, Duration::ZERO)
            .unwrap()
    );
    assert_eq!(
        scoped::choose(&backend, &target, &assessment, true, false),
        Strategy::DeviceReset
    );
    assert_eq!(
        scoped::choose(&backend, &target, &assessment, true, true),
        Strategy::InterfaceRebind
    );

    let mut other = fixture(1);
    let other_target = other.nodes["2-1.1"].device.clone();
    struct Competing<'a>(&'a mut Mock, &'a Device);
    impl Hooks for Competing<'_> {
        fn run(&mut self, stage: Stage) -> Option<bool> {
            if stage == Stage::PreRecovery {
                let error = scoped::execute(
                    self.0,
                    Request {
                        strategy: Strategy::DeviceReset,
                        ..request(self.1)
                    },
                    &mut Application::default(),
                )
                .unwrap_err();
                assert!(error.to_string().contains("busy"));
            }
            Some(true)
        }
    }
    let (mut backend, target) = paired();
    scoped::execute(
        &mut backend,
        request(&target),
        &mut Competing(&mut other, &other_target),
    )
    .unwrap();
}
