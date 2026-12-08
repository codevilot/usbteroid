# Development phases

| Phase | Changes and files | Checks and open work |
|---|---|---|
| 1. Foundation | Public repository, Cargo package, dual licenses, Core model and traits in `src/model.rs` and `src/backend/mod.rs` | Cargo metadata and portable lint passed. |
| 2. Virtual backend | `src/backend/mock.rs`, `src/scenarios.rs`, `tests/scenarios.rs` | 11 passing scenarios and repeatable seed coverage. Real timing is excluded from virtual state transitions. |
| 3. Linux discovery | `src/backend/linux`, `src/cli` | Linux CI smoke tests and sysfs fixture. Cached BOS is kernel-dependent. |
| 4. Monitoring | `src/monitor.rs`, `src/backend/linux/uevent.rs` | Simulated attach, detach and unstable links. Native event coalescing and bounded history. Kernel virtual hotplug depends on Dummy HCD. |
| 5. Diagnostics | `src/diagnostics.rs`, `tests/policy.rs` | Path cap, identity ambiguity and fallback cases. Kernel-log and controller-fault correlation pending. |
| 6. Recovery | `src/recovery.rs`, Linux usbfs, `docs/recovery.md` | Virtual success, failure, protected scope, retries and shared-path cooldown. Native reset execution and automatic action scheduling pending verification. |
| 7. Telemetry | `src/telemetry.rs`, Linux usbmon capture, `tests/telemetry.rs` | Bulk/interrupt sample parser verified. Live hardware sampling and ftrace pending. |
| 8. Integration | `tests/native.rs`, `scripts/test-dummy-hcd.sh`, compatibility and test guides | Ubuntu CI executes read-only sysfs and netlink paths. Dummy HCD workflow uses an isolated QEMU guest when the hosted kernel lacks support. |
| 9. Optimization | `benches/core.rs`, indexed monitor snapshots and bounded history | 1, 10, 100, 1000-device benchmark. Physical event timing, idle CPU and long-running RSS pending. |
| 10. Packaging | `.github/workflows`, `packaging`, `scripts/build-deb.sh`, `scripts/stage-npm.sh` | CI, release and manual registry workflow setup. Registry binding and initial publication pending approval. |
| 11. Verification | Public main commits and GitHub Actions | The all-features suite reported 10 passing tests on Linux ARM64 and 7 passing tests on macOS ARM64, with 0 failures in both runs. See the repository CI runs for revision-specific platform checks. Physical test evidence remains pending. |

Performance measurements describe the tested virtual workload and build target. See [testing](testing.md) for measurement procedures and [compatibility](compatibility.md) for physical test status.
