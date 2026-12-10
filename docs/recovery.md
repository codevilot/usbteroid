# Recovery

See the [USB Recovery Engine guide](usb-recovery-engine.md) for scoped recovery, companion topology, application hooks and verification.


`heal` and `auto --dry-run` preview plans. A Linux mutation requires a selected, uniquely identifiable video-only UVC device and `--approve-isolated`. For a manually confirmed persistent communication fault, preview and then approve the target in a dedicated test environment:

```sh
usbteroid heal --device 2-1.1 --communication-fault --dry-run
usbteroid heal --device 2-1.1 --communication-fault --apply --approve-isolated
```

Add `--rebind` to both commands to select Linux interface driver rebind. The rebind path uses the UVC driver's sysfs `unbind` and `bind` controls and attempts to restore the original bindings if unbinding fails partway. It checks that the same sysfs attachment is still present before each change. Device reset uses usbfs and Linux rechecks target identity and protection before the ioctl.

## Automatic policy

`auto --device 2-1.1 --dry-run` evaluates one selected target. Use `--approve-isolated` to permit the automatic engine to act in an approved isolated setup. It requires a unique identity, bound drivers, observable URB activity, at least three seconds of attachment stability and five seconds of persistent fault evidence. Native communication evidence comes from successive bounded usbmon samples of protocol, timeout or overflow errors. The backend suppresses individual recovery when the same sample implicates a sibling. These observations provide an action threshold and are insufficient to attribute a physical cause.

Automatic attempts have a 30-second minimum cooldown and a three-attempt budget per path per process. A fallback-specific plan requires observed SuperSpeed history and a credible path. Linux currently reports native non-power port reset as unsupported. If a port `disable` attribute is present, power switching is unverified. The manual hardware experiment checks hub descriptors and reciprocal peer scope before using this interface. Physical VBUS measurement remains pending. Shared Hub and Controller recovery are disabled.

## Verification and audit

The engine observes up to 12 snapshots at 250 ms intervals. It checks identity, topology, driver reattachment, expected speed and URB activity. A verified result requires three consistent snapshots and observed activity. Re-enumeration starts a fresh activity baseline on the new address. Missing activity can produce a partially recovered result. Virtual power cycling also requires separate VBUS confirmation. A library health check can verify application recovery separately. The observation window starts after the synchronous kernel request returns.

Attempt records go to `$XDG_STATE_HOME/usbteroid/recovery.jsonl` or `~/.local/state/usbteroid/recovery.jsonl`. One rotated file is retained and each file is bounded to 256 KiB. The records omit serials, product names and paths. `usbteroid logs --json` includes recorded attempt and verified-recovery counts.


`doctor` checks the available xHCI tracepoint format files and reports field names. Live xHCI capture and correlation are pending. Tracepoint discovery leaves trace settings intact.

## Hardware experiment

Start with a baseline at 5000 Mbps and inspect the same device after a reproducible 480 Mbps reattachment:

```sh
usbteroid test --device <PATH> --expected 5000 --dry-run
```

On an approved, dedicated test setup with local console access, first evaluate `--method device-reset` in a single `--apply --approve-isolated` experiment. `--method driver-rebind` is a separate interface driver operation. An acknowledged ioctl, binding change or USB 2.0 re-enumeration does not establish a SuperSpeed recovery. USBDEVFS_DISCONNECT and CONNECT affect driver ownership. The kernel has no general userspace non-power SuperSpeed port-reset ABI used by USBteroid. xHCI trace formats are diagnostic only.

For a selected fallback target with an external Hub, the experimental command is:

```sh
usbteroid test --device <PATH> --expected 5000 --environment ubuntu --method power-cycle --apply --approve-isolated
```

The power experiment validates reciprocal peer ports on the same controller, dedicated external USB 2.0 and SuperSpeed Hubs, individual switching in both Hub descriptors, opened control files and the target identity. It uses the Linux port `disable` ABI, which requests standard Hub port power switching through the kernel. Restoration is attempted in reverse order even on error. Interrupt and termination signals are deferred on the calling thread during the switch. Forced process death, Hub disappearance or failed restoration can leave the port disabled. Use only a dedicated Hub and plan for local physical access.

A SuperSpeed upgrade needs observed re-enumeration, the expected speed, stable samples, driver restoration and transfer activity. When a peer was known, its reattachment must be observed. The hardware command additionally checks for successful bulk or interrupt payload through usbmon. Isochronous-only activity may require a separate application test. Native software cannot attest VBUS removal, including on some self-powered Hubs. The native power experiment stays unverified even if the kernel acknowledges both writes and the device reconnects at 5000 Mbps. Capture independent physical evidence with an appropriate power meter.

Applied experiments add a redacted `hardware_test` JSONL record to the recovery history, with evidence and a sanitized failure category. Use `usbteroid logs --json` to inspect it. Use `--environment jetson` or `--environment qemu` when applicable. Physical test results remain pending.
