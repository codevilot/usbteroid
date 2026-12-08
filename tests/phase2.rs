use std::time::Duration;
use usbteroid::{
    automatic::{Automatic, Signals},
    backend::{Backend, Clock, RecoveryMethod, Support, mock::Mock},
    diagnostics::assess,
    model::Speed,
    recovery::{Action, Outcome, Recovery, Request, plan},
    scenarios::fixture,
};

#[test]
fn isolated_recovery_workflows() {
    let mut backend = fixture(2);
    backend.reset = false;
    let snapshot = backend.snapshot().unwrap();
    let target = snapshot.iter().find(|d| d.path == "2-1.1").unwrap();
    let assessment = assess(target, &snapshot, Some(Speed::Super), None);
    let mut automatic = Automatic::default();
    let signals = |seconds| Signals {
        assessment: &assessment,
        history: Some(Speed::Super),
        communication_fault: true,
        now: Duration::from_secs(seconds),
    };
    assert!(
        automatic
            .evaluate(&backend, target, &snapshot, signals(0))
            .is_none()
    );
    assert!(
        automatic
            .evaluate(&backend, target, &snapshot, signals(4))
            .is_none()
    );
    let selected = automatic
        .evaluate(&backend, target, &snapshot, signals(5))
        .unwrap();
    assert_eq!(selected.action, Action::DriverRebind);
    let mut engine = Recovery::automatic();
    let request = |seconds, dry_run| Request {
        device: target,
        plan: &selected,
        expected: assessment.expected,
        now: Duration::from_secs(seconds),
        dry_run,
        health: None,
    };
    assert_eq!(
        engine.execute(&mut backend, request(5, true)).unwrap(),
        Outcome::DryRun
    );
    assert_eq!(backend.clock.now(), Duration::ZERO);
    assert_eq!(
        engine.execute(&mut backend, request(5, false)).unwrap(),
        Outcome::UsbVerified
    );
    assert!(backend.clock.now() >= Duration::from_millis(750));
    assert_eq!(
        engine.execute(&mut backend, request(10, false)).unwrap(),
        Outcome::CoolingDown
    );

    let mut backend = fixture(1);
    backend.reset = false;
    backend.nodes.get_mut("2-1.1").unwrap().permanent_fault = true;
    assert!(
        Recovery::default()
            .execute(&mut backend, request(5, false))
            .is_err()
    );
    assert_eq!(backend.nodes["2-1.1"].device.drivers, target.drivers);

    let mut backend = fixture(1);
    backend.port = false;
    backend.power = true;
    backend.vbus_confirmed = false;
    backend.fallback("2-1.1");
    assert_eq!(
        backend
            .capabilities(None)
            .recovery(RecoveryMethod::PortReset),
        Support::Unsupported
    );
    assert_eq!(
        power_attempt(&mut backend),
        (Action::PowerCycle, Outcome::Unverified)
    );
    let mut backend = fixture(1);
    backend.port = false;
    backend.power = false;
    backend.fallback("2-1.1");
    assert_eq!(
        power_attempt(&mut backend),
        (Action::Observe, Outcome::Observing)
    );
    backend.permitted = false;
    assert_eq!(
        backend
            .capabilities(None)
            .recovery(RecoveryMethod::DeviceReset),
        Support::PermissionRequired
    );
}

fn power_attempt(backend: &mut Mock) -> (Action, Outcome) {
    let snapshot = backend.snapshot().unwrap();
    let target = snapshot.iter().find(|d| d.path == "2-1.1").unwrap();
    let assessment = assess(target, &snapshot, Some(Speed::Super), Some(Speed::Super));
    let plan = plan(backend, target, &snapshot, &assessment, true, false);
    let result = Recovery::default()
        .execute(
            backend,
            Request {
                device: target,
                expected: assessment.expected,
                plan: &plan,
                now: Duration::ZERO,
                dry_run: false,
                health: None,
            },
        )
        .unwrap();
    (plan.action, result)
}
