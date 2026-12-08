# Compatibility

| Platform or environment | Scope | Status |
|---|---|---|
| Linux x86_64 and ARM64 | Native backend and release builds | CI matrix |
| macOS ARM64 and x86_64 | Core and Mock | CI matrix |
| Windows x86_64 | Core and Mock | CI matrix |
| Jetson AGX Orin and Orin NX | Linux inventory, monitoring, recovery | Untested on hardware |
| Raspberry Pi, Debian, Ubuntu, industrial PCs | Specific USB controllers, hubs, and kernels | Untested on hardware |
| RealSense D405, ZED 2i, generic USB cameras | Fallback and recovery | Untested on hardware |
| USB storage, serial, Ethernet, CAN, robotics and input | Protection on real systems | Untested on hardware |
| Native UVC reset and interface rebind | Linux usbfs and sysfs | Untested on physical hardware |
| Linux non-power SuperSpeed port reset | Public userspace API | Unsupported |
| Dedicated Hub port power cycle | Standard Hub descriptors and Linux port `disable` | Implemented, Physical Verified pending |
| USB 3.0 link recovery and VBUS evidence | Native experiment result and Mock state transitions | Mock Verified, Physical Verified pending |
| Hardware test inventory | Linux sysfs and QEMU Dummy HCD | Implemented, QEMU test coverage |
| USB4 and Thunderbolt | Platform extensions | Pending |

Release workflows build on Ubuntu 22.04 and declare glibc 2.35 for Debian artifacts. An experimental static ARM64 musl build ran the fallback scenario in a Linux container. Release workflow artifacts currently target glibc. An x86_64 musl runtime check and older glibc targets are pending.
