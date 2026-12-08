# USBteroid

Give your USB a healing factor.

A lightweight, self-healing USB infrastructure for Linux, embedded systems, robotics, and servers.

USBteroid inventories USB devices, reports nominal link speed and topology, watches for USB attachment changes, and helps distinguish a suspected USB 2.0 fallback from a limited upstream path. A USB 3.x device can connect at 480 Mbps after imperfect USB-A contact or unsuccessful USB-C link negotiation. A USB 2.0 hub or cable can also cause a legitimate 480 Mbps connection.

## Install from source

With Rust 1.91 or later:

```sh
cargo install --locked --git https://github.com/codevilot/usbteroid
```

Linux x86_64 and ARM64 use the native backend. macOS and Windows run the portable library and simulation. Planned distribution includes GitHub release archives, Debian packages, crates.io, and npm. See [compatibility](docs/compatibility.md) for verification status.

## Use

```sh
usbteroid
usbteroid watch
usbteroid tree
usbteroid doctor --json
usbteroid heal --dry-run
usbteroid bandwidth --timeout 2
usbteroid simulate all
usbteroid simulate random --seed 42
```

Use `--device 2-1.1` to select a physical port path. An explicit link target uses `--expected 5000`. JSON output includes `schema_version: 1`, with one object per event in watch mode. Device serial numbers are excluded from serialization. `bandwidth` reports observable URB request rates and marks payload throughput unavailable. On Linux with readable usbmon debugfs, `usbteroid bandwidth --usbmon` samples bulk and interrupt completions, observed payload, errors, and matched latency.

### Recovery

`heal` previews a plan. Native recovery includes scoped UVC device reset and interface rebind. Actual changes require a named device and `--approve-isolated`. `auto --device <PATH> --dry-run` evaluates Linux usbmon evidence and link history. The manual `test` command offers an experimental Linux companion-port power cycle on a dedicated hub. Non-power port reset is unsupported. Physical power loss and SuperSpeed recovery remain unverified. See [recovery policy](docs/recovery.md) for prerequisites and verification.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo build --release
cargo bench --bench core
```

The benchmark measures virtual workloads at 1, 10, 100, and 1000 devices. See [testing](docs/testing.md) for measurement scope and isolated Linux and physical-device procedures. See [architecture](docs/architecture.md) for the backend contract, [development phases](docs/development.md) for the current verification record, and [CONTRIBUTING.md](CONTRIBUTING.md) for contribution guidance.

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
