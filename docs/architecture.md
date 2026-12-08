# Architecture

The CLI reads snapshots through the `Backend` trait. Core modules infer link health and shared paths, retain bounded session history, select eligible actions, and report verification outcomes. Linux sysfs/netlink/usbfs details live behind the backend. Mock transitions use a virtual clock and invoke no OS USB calls.

Linux reads nominal speed, USB device and interface classes, driver links, runtime power state, and cumulative URB counts from sysfs. Device descriptor metadata includes `bcdUSB` for context. Expected speed uses observed session history, backend evidence where available, and a user target capped by the upstream negotiated speeds. Linux discovers companion port associations from sysfs peer links where present. A suspected USB 2 fallback with incomplete path evidence stays low confidence. Linux reads cached BOS capabilities on kernels that expose them in sysfs. Active BOS queries on older kernels and persistent history are pending.

Identity checks use VID/PID, a unique non-empty serial, and the same path or a known companion path on the same controller. Bus and address help track a current attachment. Events describe snapshot transitions, so an entire attach/detach cycle between snapshots can be missed. History holds up to 2048 paths and each event buffer holds up to 256 entries.

`urbnum` is a cumulative request counter. A counter delta provides request rate. Optional usbmon debugfs capture reports observed bulk and interrupt completion lengths, error rates and matched latency. Samples have fixed capture and storage limits and omit control and isochronous transfers. Tracepoint sampling and kernel log correlation are pending.
