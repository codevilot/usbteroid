use usbteroid::scenarios::{NAMES, run};

#[test]
fn all_scenarios_pass() {
    for name in NAMES {
        let scenario = run(name, 42).expect("scenario runs");
        assert!(scenario.passed, "{name}: {:?}", scenario.checks);
    }
}

#[test]
fn random_seeds_are_reproducible() {
    for seed in [0, 1, 42, u64::MAX] {
        let result = run("random", seed).expect("random scenario runs");
        assert!(result.passed);
        assert_eq!(
            result.simulated_ms,
            run("random", seed).unwrap().simulated_ms
        );
    }
}
