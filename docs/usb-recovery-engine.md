# USB Recovery Engine

## Inspect and plan

```sh
usbteroid topology --companion --json
usbteroid diagnose --superspeed --device 1-4.4 --expected 5000
usbteroid recover --device 1-4.4 --strategy companion-power-cycle --dry-run
usbteroid monitor --watch
usbteroid history --json
```

The inventory includes port records even when no device is enumerated on them, as long as Linux exposes the port in sysfs. The topology shows parent and root links for devices, and port-level peer links between hub branches. Port power capabilities come from hub descriptors. Link and reported power states come from hub GET_STATUS. A missing status can mean insufficient permissions, an unsupported request, or an expired probe budget.

A kernel peer is `VERIFIED` when both sysfs ports point to each other, both hubs belong to the same controller, one hub is SuperSpeed and the other is USB2, and their firmware location values agree when available. A visible peer that fails these checks is `INFERRED`. A missing peer is `UNKNOWN`. Matching port numbers alone supply no mapping. This is OS-level evidence of a logical port pair. Board wiring and actual downstream VBUS need independent evidence.

Speed diagnosis uses BOS capability when available, the original monitor's per-identity confirmed observations, and explicit expected speed supplied via `--expected` or an execution profile. Port speed and device capability are separate. A USB2 connection by itself is insufficient evidence of fallback. Historical scoped reports group by port and VID/PID as advisory data because the persisted reports omit serials.

## Execute a scoped recovery

```sh
usbteroid recover --device 1-4.4 --expected 5000 \
  --strategy companion-power-cycle --apply --approve-isolated \
  --off-seconds 15 --settle-seconds 10 --profile /etc/usbteroid/camera.json

usbteroid reset --warm --port 2-3.4 --dry-run
usbteroid reset --warm --port 2-3.4 --apply
```

`recover` defaults to a dry plan without `--apply`. Use `--protect-port` for any additional critical attachment. Existing critical-device classification applies. The scoped command can explicitly admit an unbound vendor-only device via `--vendor-device VID:PID` at the selected path. An identified target still needs a unique serial within the live inventory, and the backend revalidates its identity before mutation.

The `auto` strategy in `recover` selects a bounded recovery attempt based on repeated communication errors, capability and previous outcomes. A functioning device with only reduced link speed stays in observation. Companion and single-port power cycles require explicit strategy selection. Existing `heal`, `test`, and continuous `auto` commands continue to use their original policies. Scoped attempts use a per-user CLI lock, a process-wide engine lock, and native hub locks at mutation. They have at most three attempts per hour per target, a 30-second cooldown that doubles after unsuccessful attempts, and a four-second shared-hub cooldown.

A companion cycle requires external hubs that advertise individual port power switching, an unoccupied verified peer, and no protected descendants in scope. The experiment defaults to USB2 OFF, USB3 OFF, 15 seconds with both disabled, USB3 ON, USB2 ON, and 10 seconds of settling. Use `--usb2-first` to change the restoration order. The port controls prefer Linux's sysfs `disable` attribute and use USBFS class requests on kernels that lack it. Both restore operations are attempted after a failure. Normal exit and common termination signals allow cleanup. SIGKILL, host power loss, and hub removal can prevent restoration. A single-port cycle is limited to external USB2 hubs on USB2-only controllers where no companion is reported. [Linux USB power management](https://www.kernel.org/doc/html/v6.10/driver-api/usb/power-management.html)

Warm reset issues the SuperSpeed port class request and observes link state and the `C_BH_PORT_RESET` change bit separately. Linux's hub driver owns the change bits and can consume them before userspace observes them, so completion can remain unverified. USBteroid leaves the hub driver bound and leaves change bits to it. Standalone reset accepts an empty SuperSpeed port, or an explicitly selected, valid occupant via `--device` matching `--port`. [Linux hub driver](https://code.googlesource.com/linux/torvalds/linux/+/d97ae6474ca0411bb8c2696e5764ec946dba43d0/drivers/usb/core/hub.c)

## Application hooks and evidence

Profiles are JSON files containing optional argument arrays with absolute executable paths. The argv runs directly without shell interpolation. This example assumes site-provided scripts.

```json
{
  "expected_mbps": "5000",
  "pre_recovery": ["/usr/local/sbin/capture-lease", "acquire"],
  "post_recovery": ["/usr/local/sbin/capture-lease", "release"],
  "health_check": ["/usr/local/bin/capture-health", "--min-fps", "25"],
  "on_degraded": ["/usr/local/bin/capture-notify", "degraded"],
  "on_failure": ["/usr/local/bin/capture-notify", "failure"]
}
```

Only profiles specified on a live approved attempt can execute. Configure `pre_recovery` and `post_recovery` together. The post hook runs even when the pre hook fails, so it should be idempotent and restore only the state changed by the pre hook. For example, a wrapper can record whether a Docker container was originally running and unpaused or whether a systemd service was originally active. Docker pause freezes processes. Open USB file descriptors and outstanding URBs can remain in use. An application's release/reopen interface can use the same paired hooks. A health check can verify frames, sensor payloads, or ROS topics. Hook output and command arguments are excluded from the audit. Exit status and stage are recorded, and commands have a 15-second timeout.

The report distinguishes command acknowledgement, enumeration, identity, negotiated speed, sample stability, communication errors and application data flow. `RECOVERED` requires the expected speed, stable identity, a clean bounded USB transfer sample and a passing health check. A power cycle additionally requires re-enumeration and logical port power transitions. `DEGRADED` means a verified device still has a speed shortfall or communication errors. `FAILED` identifies an unsuccessful operation, missing device, or failed health check. Missing evidence can produce `UNVERIFIED`.

Audit history compares the surrounding topology before and after the operation using logical paths, USB device numbers, VID/PID and speeds. Serials are compared live only. Bounded kernel attach/remove events complement snapshots. Observed changes can indicate cross-port impact, including an unexpected reconnect, while the power backend aborts and restores if it detects changes during the OFF window. Correlation supplies no evidence of shared power circuitry. Command and verified-recovery success rates have separate denominators. The existing bounded, rotated audit store excludes serials and raw host logs.

## Microchip USB7206 / USB4206

- Microchip lists `0x4206` and `0x7206` as the USB2 and USB3 PIDs of the USB7206. This identifies the two logical hub functions. The platform's port mapping still needs local topology evidence. [Microchip AN2935, §6.2](https://ww1.microchip.com/downloads/en/Appnotes/AN2935-Configuration-of-USB7202-USB7206-USB7216-USB725x-00002935B.pdf#page=194)
- The USB7206 documents SMBus/I²C configuration and conditional runtime access governed by straps, initialization and hub clocks. Its internal Hub Feature Controller supports USB-to-I²C bridging. Microchip separately documents board-level control of port power pins over SMBus. Those facilities need platform-specific wiring and firmware evidence before use. [USB7206 data sheet, §§5.1 and 9.6](https://ww1.microchip.com/downloads/aemDocuments/documents/UNG/ProductDocuments/DataSheets/00002875C.pdf), [AN3240](https://ww1.microchip.com/downloads/aemDocuments/documents/UNG/ApplicationNotes/ApplicationNotes/AN3240-USB-to-I2C-Bridging-with-Microchip-USB720x-and-USB725x-Hubs-Application-Note-00003240A.pdf), [Microchip port power note](https://support.microchip.com/s/article/Manual-control-of-USB70xx-and-USB72xx-port-power-control-pins-via-SMBus)
- `RESET_N` is an active-low whole-chip reset that disables the PHYs. Separate vendor commands for a downstream-only PHY or link reset were not verified in the reviewed documents. Keep any future board-specific reset or SMBus support under a separate native hardware backend. Downstream VBUS depends on the board's power circuit. [USB7206 data sheet, §8.9](https://ww1.microchip.com/downloads/aemDocuments/documents/UNG/ProductDocuments/DataSheets/00002875C.pdf), [Hardware Design Checklist, §8](https://ww1.microchip.com/downloads/aemDocuments/documents/UNG/ProductDocuments/DesignChecklist/USB7206-Hardware-Design-Checklist-DS00003336.pdf)

## Hardware integration

Run hardware experiments independently of `cargo test` on an isolated bench. Record logical hub status and measured downstream VBUS separately. Verify port mapping, peer order, interruption and application restoration, repeat runs with and without quiescing, and measure the full target link speed and long-duration data stability. Watch sibling ports before, during and after the operation. Preserve local raw captures separately from public summaries.

The supplied Jetson case is a partial recovery. Data returned at about 30 FPS while the D405 devices were at 480 Mbps. Physical VBUS interruption, connector mapping, shared circuitry, whether pausing was necessary, repeatability, 5000 Mbps recovery and long-duration stability remain unverified. The native strategies exclude whole-controller unbind/bind and BPMP/UPHY writes.
