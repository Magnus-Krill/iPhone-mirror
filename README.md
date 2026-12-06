# iPhone Mirror

Mirror an iPhone or iPad to a PC over AirPlay and control it through an emulated Bluetooth
mouse and keyboard, with nothing installed on the device. Written in Rust, started as a port
of [0xCodez/iphone-mirror-windows](https://github.com/0xCodez/iphone-mirror-windows).

It runs on Linux and Windows from the same code. Windows support is new and not yet tested
on real hardware.

## Quick install

Paste one command. It downloads `iphone-mirror`, installs everything it needs, builds it,
and asks whether it should start automatically.

**Linux** (Arch, CachyOS, Debian, Ubuntu, Fedora), in a terminal:

```bash
curl -fsSL https://raw.githubusercontent.com/Magnus-Krill/iphone-mirror-windows/main/tools/install.sh | bash
```

**Windows** (untested), in PowerShell. Allow the admin prompts, then open a new PowerShell
window:

```powershell
irm https://raw.githubusercontent.com/Magnus-Krill/iphone-mirror-windows/main/tools/install.ps1 | iex
```

Then pair your device and set it up: [Quick setup](linux/README.md#quick-setup).

## Documentation

Everything lives in [linux/](linux/README.md):

- [linux/README.md](linux/README.md): setup for Linux and Windows, details and usage
- [linux/PORTING.md](linux/PORTING.md): research and design decisions
- [linux/TESTING.md](linux/TESTING.md): manual test checklist per device

`tools/fake_iphone.py` simulates an iPhone for testing without a device.

License: GPL-3.0 (see [LICENSE](LICENSE)).
