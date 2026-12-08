use std::time::Duration;
use usbteroid::{
    automatic::{Automatic, Signals},
    backend::{Backend, Capabilities, Clock, Error, RecoveryMethod, Support, mock::Mock},
    diagnostics::assess,
    model::{Device, Speed},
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
    verify_concurrent_lock(target, &selected);

    let mut backend = fixture(1);
    backend.nodes.get_mut("2-1.1").unwrap().device.urb_count = None;
    assert_eq!(
        Recovery::default()
            .execute(&mut backend, request(5, false))
            .unwrap(),
        Outcome::PartiallyRecovered
    );

    let mut backend = fixture(1);
    backend.port = true;
    backend.power = true;
    backend.fallback("2-1.1");
    let snapshot = backend.snapshot().unwrap();
    let target = snapshot.iter().find(|d| d.path == "2-1.1").unwrap();
    let fallback = assess(target, &snapshot, Some(Speed::Super), None);
    let mut automatic = Automatic::default();
    let signals = |seconds, history| Signals {
        assessment: &fallback,
        history,
        communication_fault: false,
        now: Duration::from_secs(seconds),
    };
    assert!(
        automatic
            .evaluate(&backend, target, &snapshot, signals(10, None))
            .is_none()
    );
    assert!(
        automatic
            .evaluate(&backend, target, &snapshot, signals(11, Some(Speed::Super)))
            .is_none()
    );
    assert_eq!(
        automatic
            .evaluate(&backend, target, &snapshot, signals(16, Some(Speed::Super)))
            .unwrap()
            .action,
        Action::PortReset
    );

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

fn verify_concurrent_lock(target: &Device, selected: &usbteroid::recovery::Plan) {
    use std::sync::mpsc::{self, Receiver, Sender};

    struct Blocking {
        backend: Mock,
        entered: Sender<()>,
        release: Receiver<()>,
    }
    impl Backend for Blocking {
        fn snapshot(&self) -> Result<Vec<Device>, Error> {
            self.backend.snapshot()
        }
        fn capabilities(&self, device: Option<&Device>) -> Capabilities {
            self.backend.capabilities(device)
        }
        fn verification_pause(&mut self, duration: Duration) {
            self.backend.verification_pause(duration);
        }
        fn recover(&mut self, target: &Device, action: Action) -> Result<(), Error> {
            self.entered.send(()).map_err(std::io::Error::other)?;
            self.release
                .recv_timeout(Duration::from_secs(2))
                .map_err(std::io::Error::other)?;
            self.backend.recover(target, action)
        }
    }

    let (entered, wait) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let request = || Request {
        device: target,
        plan: selected,
        expected: Some(Speed::Super),
        now: Duration::ZERO,
        dry_run: false,
        health: None,
    };
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let mut backend = Blocking {
                backend: fixture(1),
                entered,
                release: held,
            };
            Recovery::default().execute(&mut backend, request())
        });
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            Recovery::default()
                .execute(&mut fixture(1), request())
                .unwrap(),
            Outcome::Busy
        );
        release.send(()).unwrap();
        assert_eq!(worker.join().unwrap().unwrap(), Outcome::UsbVerified);
    });
}
