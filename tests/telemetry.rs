use usbteroid::telemetry::Usbmon;

#[test]
fn usbmon_summarizes_matched_and_unmatched_completions() {
    let mut monitor = Usbmon::default();
    for line in [
        "abcd 100 S Bi:2:003:1 -115 512 <",
        "abcd 120 C Bi:2:003:1 0 256 = redacted",
        "efab 130 C Bi:2:003:1 -71 0",
        "baba 150 C Zi:2:003:1 0 200",
        "invalid",
    ] {
        monitor.record(line);
    }
    let stats = monitor.finish();
    let row = &stats[&(2, 3)];
    assert_eq!(row.completions, 2);
    assert_eq!(row.payload_bytes, 256);
    assert_eq!(row.errors, 1);
    assert_eq!(row.error_codes.get("EPROTO"), Some(&1));
    assert_eq!(row.p99_latency_us, Some(20));
    assert_eq!(row.latency_samples, 1);
}
