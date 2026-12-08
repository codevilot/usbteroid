# USBteroid development

Keep Core independent of OS interfaces. Keep native USB code under `src/backend/linux` and simulated device operations under `src/backend/mock.rs`. Preserve read-only defaults and bounded monitoring history. Keep serials and raw host logs out of public artifacts.

Run fmt, Clippy with warnings denied, and the all-features tests before a commit. Use an isolated Linux guest for virtual kernel tests. Keep actual hardware changes outside ordinary tests.
