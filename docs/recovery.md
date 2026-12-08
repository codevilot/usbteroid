# Recovery

Ordinary commands and `heal --dry-run` are read-only. The Linux reset path requires explicit selection, a unique serial identity, video-only UVC interfaces, writable usbfs, and independent evidence of a persistent communication fault supplied by the operator.

Preview on an isolated test device using its actual path:

```sh
usbteroid heal --device 2-1.1 --communication-fault --dry-run
```

Use `--apply` with the same target and fault confirmation only after inspecting the plan and putting the device and dependent applications in a safe state. Linux rechecks identity and protection after opening and locking the device descriptor. Device reset can interrupt streaming. Link recovery requires evidence of the expected link speed. An ioctl acknowledgement alone is insufficient.

Core has a process-wide recovery lock and a per-path circuit breaker with three consecutive attempts and exponential cooldown. It checks identity, topology, existing drivers, expected speed, and increasing URB activity after the action. An optional library health check reports application success separately. A missing or insufficient post-action snapshot reports unverified. A synchronous ioctl deadline and timed post-action observation are pending.

Port reset and power cycling are exercised by the Mock backend. Native port reset, power cycle, driver rebind, hub reset, controller reset, automatic action scheduling, and durable recovery audit logs are pending. Standard USB hub port power requests need verified companion scope and separate VBUS testing on physical hardware.
