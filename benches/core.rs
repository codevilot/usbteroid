use std::{
    hint::black_box,
    time::{Duration, Instant},
};
use usbteroid::{
    backend::Backend, diagnostics::assess, monitor::Monitor, recovery::plan, scenarios::fixture,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("devices,fixture_us,snapshot_us,assessment_and_plan_us,monitor_update_us");
    for size in [1, 10, 100, 1000] {
        let start = Instant::now();
        let backend = fixture(size);
        let fixture_time = start.elapsed();
        let start = Instant::now();
        let snapshot = backend.snapshot()?;
        let snapshot_time = start.elapsed();
        let start = Instant::now();
        for device in &snapshot {
            let assessment = assess(device, &snapshot, None, None);
            black_box(plan(&backend, device, &snapshot, &assessment, false, false));
        }
        let decision = start.elapsed();
        let start = Instant::now();
        black_box(Monitor::default().update(snapshot, Duration::ZERO));
        println!(
            "{size},{},{},{},{}",
            fixture_time.as_micros(),
            snapshot_time.as_micros(),
            decision.as_micros(),
            start.elapsed().as_micros()
        );
    }
    Ok(())
}
