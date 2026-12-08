use usbteroid::{
    backend::Backend,
    diagnostics::assess,
    model::{Confidence, Speed, Status, same_physical_device},
    scenarios::fixture,
};

#[test]
fn five_gigabit_hub_caps_ten_gigabit_device() {
    let mut snapshot = fixture(1).snapshot().unwrap();
    let index = snapshot.iter().position(|d| d.path == "2-1.1").unwrap();
    snapshot[index].advertised = Some(Speed::SuperPlus);
    let row = assess(&snapshot[index], &snapshot, None, None);
    assert_eq!(row.expected, Some(Speed::Super));
    assert_eq!(row.status, Status::Healthy);
    assert_eq!(row.confidence, Confidence::Medium);
}

#[test]
fn duplicate_or_missing_serial_is_ambiguous() {
    let mut snapshot = fixture(2).snapshot().unwrap();
    let first = snapshot.iter().position(|d| d.path == "2-1.1").unwrap();
    let second = snapshot.iter().position(|d| d.path == "2-1.2").unwrap();
    snapshot[second].serial = snapshot[first].serial.clone();
    assert!(!same_physical_device(
        &snapshot[first],
        &snapshot[first],
        &snapshot
    ));
    snapshot[first].serial = None;
    assert!(!same_physical_device(
        &snapshot[first],
        &snapshot[first],
        &snapshot
    ));
}
