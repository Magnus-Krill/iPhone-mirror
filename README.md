# iPhone Mirror for Linux

This branch (`linux-rust`) is a Linux port of
[0xCodez/iphone-mirror-windows](https://github.com/0xCodez/iphone-mirror-windows), written in
Rust. It mirrors an iPhone or iPad over AirPlay and controls it through an emulated Bluetooth
mouse and keyboard, with nothing installed on the device.

Everything lives in [linux/](linux/README.md). The Windows app and its WebDriverAgent/USB
control are on the `main` branch.

- [linux/README.md](linux/README.md): install, setup, usage
- [linux/PORTING.md](linux/PORTING.md): research and design decisions
- [linux/TESTING.md](linux/TESTING.md): manual test checklist per device

`tools/fake_iphone.py` simulates an iPhone for testing without a device.

License: GPL-3.0 (see [LICENSE](LICENSE)).
