# Testing

Use `cargo test --all-features` for policy and simulator checks. The Linux test opens a netlink subscription and reads sysfs. Linux CI also exercises the public read-only CLI. Run `usbteroid simulate all` and `usbteroid simulate random --seed 7` to exercise deterministic transitions. Simulated link changes and VBUS behavior describe the model.

## Isolated Linux guest

With a disposable Linux VM booted with Dummy HCD, mounted ConfigFS, USB Gadget ConfigFS support, and an available dummy UDC, run `sudo scripts/test-dummy-hcd.sh target/release/usbteroid` from the VM. It skips if these facilities are absent and does not load modules. The script tests UDC attachment, discovery, topology and netlink removal using a synthetic gadget. The native reset ioctl is outside this test's scope. The manually dispatched GitHub workflow boots a separate QEMU guest with a Debian kernel when the hosted kernel lacks Dummy HCD.

## Physical hardware

Start with an isolated test device and collect a baseline with `usbteroid doctor --json` and `usbteroid tree`. Run `usbteroid watch --json` while reproducing a 480 Mbps attachment on a cable and path known to support SuperSpeed. Compare with deliberate USB 2-only and 5 Gbps paths. Use `usbteroid heal --dry-run` to record the proposed action. For a device and conditions eligible for the native device reset, follow [the recovery procedure](recovery.md) and log link speed, reset outcome, elapsed time and independent application data. Repeat the experiment and record the number of attempts and verified recoveries. Use an isolated physical setup for VBUS, EMI, SuperSpeed PHY, and Jetson controller tests.

## Performance

`cargo bench --bench core` measures virtual fixture creation, inventory cloning, combined assessment and decision, and monitor update. Benchmark values are host-specific. Targets are under 0.1% idle CPU, under 1% typical monitoring CPU, at most 15 MB RSS, at most 10 MB release binary, 100 ms attachment detection and 1 s fallback detection. Measure native CPU and RSS with an idle process and representative hotplug workload. Measure netlink-to-output latency separately from connection stabilization. Physical throughput, native hotplug timing, sustained CPU usage and long-running stability remain to be measured.

One macOS ARM64 release run with Rust 1.91.1 measured the following virtual times in microseconds. Each row includes four synthetic topology nodes in addition to the device count.

| Devices | Fixture | Snapshot | Assessment and plan | Monitor update |
|---:|---:|---:|---:|---:|
| 1 | 61 | 5 | 1 | 21 |
| 10 | 22 | 11 | 3 | 41 |
| 100 | 141 | 50 | 34 | 230 |
| 1000 | 1355 | 401 | 988 | 2456 |


A Linux ARM64 container with two virtual root hubs reported 2,380 KiB RSS and peak RSS during a quiet watch session. CPU usage was below the measurement resolution over five idle seconds at 100 CPU ticks per second. This measurement does not establish the 0.1% target on physical hardware.

Example optimized builds from development verification measured 1,355,176 bytes for Linux x86_64 glibc, 1,118,936 bytes for Linux ARM64 glibc, 1,173,000 bytes for Linux ARM64 static musl, and 905,504 bytes for macOS ARM64 Core/Mock. Build sizes may vary by toolchain, target and revision.


## Phase 2 hardware validation

Use a dedicated Ubuntu 24.04 machine with local console access before moving to Jetson. Record inventory and capabilities with `usbteroid doctor --json`, then capture the attach sequence with `usbteroid watch --json`. Preview any action with `heal --dry-run` or `auto --dry-run`. The [recovery guide](recovery.md) documents approval of a single isolated target. Preserve independently measured speed, driver state and application traffic alongside the redacted recovery audit. Physical VBUS, SuperSpeed retraining, Jetson, RealSense and ZED results remain unmeasured.


A Phase 2 Linux ARM64 glibc development build measured 1,250,008 bytes. A quiet watch with virtual root hubs used 2,468 KiB RSS and recorded 0 CPU ticks in a five-second sample. The macOS ARM64 benchmark measured 1.498 ms for assessment and planning across 1,000 virtual devices and 3.133 ms to update the monitor. These are development samples. Hardware attach latency and recovery duration, retries and success rates remain unmeasured.
