use std::time::Duration;
use usbteroid::{
    backend::{Backend, Error, Support, mock::Mock},
    model::{Device, Speed},
    recovery::{Action, Outcome, Plan, Recovery, Request, hub_has_protected_devices},
    scenarios::fixture,
};

fn target(mock: &Mock) -> Device {
    mock.snapshot()
        .unwrap()
        .into_iter()
        .find(|d| d.path == "2-1.1")
        .unwrap()
}

fn attempt(
    engine: &mut Recovery,
    mock: &mut Mock,
    device: &Device,
    action: Action,
) -> Result<Outcome, Error> {
    engine.execute(
        mock,
        Request {
            device,
            plan: &Plan {
                action,
                impact: vec![device.path.clone()],
                reason: "test",
            },
            expected: Some(Speed::Super),
            now: Duration::ZERO,
            dry_run: false,
            health: None,
        },
    )
}

#[test]
fn distinguishes_link_recovery_from_command_acknowledgement() {
    for (action, retrains, expected_speed, expected_outcome) in [
        (Action::DeviceReset, false, Speed::High, Outcome::Unverified),
        (
            Action::DeviceReset,
            true,
            Speed::Super,
            Outcome::UsbVerified,
        ),
        (
            Action::DriverRebind,
            false,
            Speed::High,
            Outcome::Unverified,
        ),
        (Action::PortReset, false, Speed::Super, Outcome::UsbVerified),
    ] {
        let mut mock = fixture(1);
        mock.reset_retrains = retrains;
        mock.fallback("2-1.1");
        let device = target(&mock);
        let mut engine = Recovery::default();
        assert_eq!(
            attempt(&mut engine, &mut mock, &device, action).unwrap(),
            expected_outcome
        );
        assert_eq!(engine.evidence.command_succeeded, Some(true));
        assert_eq!(engine.evidence.final_speed, Some(expected_speed));
        assert_eq!(engine.evidence.reenumerated, expected_speed == Speed::Super);
    }

    let mut mock = fixture(2);
    mock.fallback("2-1.1");
    mock.nodes.get_mut("2-1.2").unwrap().device.protected = true;
    let snapshot = mock.snapshot().unwrap();
    let hub = snapshot.iter().find(|d| d.path == "2-1").unwrap();
    assert!(hub_has_protected_devices(hub, &snapshot));
    let device = target(&mock);
    mock.port = false;
    assert_eq!(
        mock.capabilities(Some(&device)).port_reset,
        Support::Unsupported
    );
    let mut engine = Recovery::default();
    assert!(matches!(
        attempt(&mut engine, &mut mock, &device, Action::PortReset),
        Err(Error::Unsupported(_))
    ));
    assert_eq!(
        attempt(&mut engine, &mut mock, &device, Action::PortReset).unwrap(),
        Outcome::CoolingDown
    );
    mock.vbus_confirmed = false;
    assert_eq!(
        attempt(
            &mut Recovery::default(),
            &mut mock,
            &device,
            Action::PowerCycle
        )
        .unwrap(),
        Outcome::Unverified
    );
    mock.fallback("2-1.1");
    let device = target(&mock);
    mock.vbus_confirmed = true;
    assert_eq!(
        attempt(
            &mut Recovery::default(),
            &mut mock,
            &device,
            Action::PowerCycle
        )
        .unwrap(),
        Outcome::UsbVerified
    );
    mock.fault_recurs = true;
    let device = target(&mock);
    let mut engine = Recovery::default();
    assert_eq!(
        attempt(&mut engine, &mut mock, &device, Action::DeviceReset).unwrap(),
        Outcome::PartiallyRecovered
    );
    assert_eq!(engine.evidence.fault_recurred, Some(true));
    mock.nodes.get_mut("2-1.1").unwrap().device.serial = Some("replacement".into());
    assert!(matches!(
        attempt(
            &mut Recovery::default(),
            &mut mock,
            &device,
            Action::DeviceReset
        ),
        Err(Error::TargetChanged)
    ));
}
