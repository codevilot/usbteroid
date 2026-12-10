use std::process::Command;

#[test]
fn simulator_emits_versioned_json() {
    let output = Command::new(env!("CARGO_BIN_EXE_usbteroid"))
        .args(["simulate", "slow-insertion", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["data"][0]["passed"], true);
}

#[test]
fn manual_fault_confirmation_requires_a_device() {
    let binary = env!("CARGO_BIN_EXE_usbteroid");
    let output = Command::new(binary)
        .args(["heal", "--communication-fault", "--dry-run"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("required arguments"));
    let output = Command::new(binary)
        .args([
            "heal",
            "--communication-fault",
            "--device",
            "usbteroid-test-nonexistent",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&output.stderr).contains("required arguments"));
}

#[test]
fn native_apply_requires_explicit_isolation_approval() {
    let output = Command::new(env!("CARGO_BIN_EXE_usbteroid"))
        .args(["heal", "--apply", "--device", "usbteroid-test-nonexistent"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--approve-isolated"));
}

#[test]
fn hardware_experiment_requires_explicit_isolation_approval() {
    let output = Command::new(env!("CARGO_BIN_EXE_usbteroid"))
        .args([
            "test",
            "--device",
            "1-1",
            "--method",
            "power-cycle",
            "--apply",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--approve-isolated"));
}

#[test]
fn scoped_cli_preserves_dry_run_and_versioned_output() {
    let binary = env!("CARGO_BIN_EXE_usbteroid");
    let output = Command::new(binary)
        .args([
            "reset",
            "--warm",
            "--port",
            "2-3.4",
            "--apply",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["type"], "warm_reset_plan");
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["data"]["path"], "2-3.4");

    let output = Command::new(binary)
        .args(["recover", "--help"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("companion-power-cycle"));
}
