# iphone-mirror for Linux

`iphone-mirror` shows an iPhone or iPad screen on a Linux PC and lets you control the
device with the PC's mouse and keyboard. Nothing is installed on the device:

- **Mirroring** uses the device's built-in AirPlay Screen Mirroring. The PC acts as an
  AirPlay receiver.
- **Control** uses Bluetooth. The PC pretends to be a Bluetooth LE mouse and keyboard
  (HID over GATT through BlueZ), so iOS shows its own pointer and accepts key presses.

No WebDriverAgent, no USB cable, no Developer Mode, no signing.

> [!WARNING]
> This port has been tested against a simulated iPhone (`tools/fake_iphone.py`) and a
> real BlueZ adapter, but **not yet on a real iPhone or iPad**. Use
> [TESTING.md](TESTING.md) to check each feature on your devices.

Target devices: iPhone 13 (iOS 27) and iPad (A16) (iPadOS 26). Other devices with
iOS/iPadOS 26 or later should behave the same.

## Install dependencies

You need Rust 1.92 or newer, BlueZ 5.66 or newer, GStreamer 1.24 or newer with VA-API and
libav plugins, and a Vulkan or OpenGL driver.

**Arch Linux / CachyOS**

```bash
sudo pacman -S --needed rust bluez bluez-utils dbus gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-plugin-va gst-libav vulkan-icd-loader
```

**Debian 13 / Ubuntu 24.04 or newer**

```bash
sudo apt install cargo pkg-config libdbus-1-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav bluez mesa-vulkan-drivers
```

**Fedora 41 or newer**

```bash
sudo dnf install cargo dbus-devel gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugin-libav bluez mesa-vulkan-drivers
```

On Fedora the H.265 and AAC-ELD decoders may need the full FFmpeg build from RPM Fusion
(`gstreamer1-libav`). Check the decoders with:

```bash
gst-inspect-1.0 vah264dec vah265dec avdec_aac | grep -E "^Factory|Long-name"
```

## Build

```bash
cd linux
cargo build --release
```

The binary is `linux/target/release/iphone-mirror`.

## BlueZ setup

The default BlueZ setup works. Unlike Classic Bluetooth HID emulation, this does **not**
disable BlueZ's `input` plugin, so your own Bluetooth keyboard and mouse keep working.

Check these once:

- Bluetooth is on: `bluetoothctl show` lists `Powered: yes`.
- Your user may talk to BlueZ. Arch and Fedora allow every local user. On Debian and
  Ubuntu, if `iphone-mirror pair` fails with `org.freedesktop.DBus.Error.AccessDenied`,
  add yourself to the `bluetooth` group and log in again:

  ```bash
  sudo usermod -aG bluetooth "$USER"
  ```

- Optional, in `/etc/bluetooth/main.conf`: `JustWorksRepairing = always` under
  `[General]` lets a device pair again after you tapped "Forget This Device" on it without
  removing it on the PC first. Restart BlueZ afterwards (`sudo systemctl restart bluetooth`).

Do not run `iphone-mirror` as root. It never changes BlueZ settings itself.

While `iphone-mirror` runs, it registers itself as the default Bluetooth pairing agent. Your
desktop's agent (KDE, GNOME) takes over again when it exits.

## Firewall

The device connects to the PC, so the PC must accept from your local network:

| Port | Protocol | Use |
|---|---|---|
| 5353 | UDP | mDNS (Bonjour) discovery |
| 7000 | TCP | AirPlay control (RTSP) |
| random high ports | TCP and UDP | mirror video, audio, timing |

Because the stream ports are random, allow the whole LAN rather than single ports.
Replace `192.168.178.0/24` with your network:

```bash
sudo ufw allow from 192.168.178.0/24
```

```bash
sudo firewall-cmd --permanent --zone=home --add-source=192.168.178.0/24 && sudo firewall-cmd --reload
```

## One-time setup per device

### 1. Pair over Bluetooth

1. Run `iphone-mirror pair` on the PC.
2. On the device open **Settings > Bluetooth** and tap **iPhone Mirror** under
   "Other Devices".
3. If the device shows a code, compare it with the code in the terminal and tap **Pair**.
4. The terminal prints `paired <name> (<address>)`. Repeat for the second device, then
   press Ctrl+C.

The devices are saved in `~/.config/iphone-mirror/config.toml`. Keep the device's
Bluetooth name the same as its device name (Settings > General > About > Name): input
follows the mirroring device by matching that name.

### 2. Turn on the pointer (iPhone only)

The iPhone shows a mouse pointer only through AssistiveTouch:

1. **Settings > Accessibility > Touch > AssistiveTouch**: turn it on.
2. In the same screen, under **Pointer Devices**, open **Devices**: "iPhone Mirror" is
   listed. Set **Tracking Speed** to taste.
3. Optional: turn off **Always Show Menu** so the floating button only appears with the
   pointer.

The iPad shows a pointer by itself. Tracking speed is under **Settings > Accessibility >
Pointer Control**.

### 3. Set the hardware keyboard layout to German

Keys are sent by position, not as characters, so the device's layout decides what appears.
With German set, umlauts and `ß` come from the keys where a German keyboard has them.

1. Connect the device (run `iphone-mirror` or `iphone-mirror hid`).
2. Open **Settings > General > Keyboard > Hardware Keyboard**. This item only appears while a
   hardware keyboard is connected.
3. Tap **German** and pick the **German** layout.

### 4. Start mirroring

1. Run `iphone-mirror` (same as `iphone-mirror run`).
2. On the device open **Control Center > Screen Mirroring** and choose the PC's name. This
   is Screen Mirroring, not the AirPlay audio button in the media card.

## Using the window

The window has the device's shape, has no title bar and stays on top (on X11; see
[Known limitations](#known-limitations) for Wayland).

- **Move the window**: drag its top edge (the top 28 pixels). On KDE, Meta+drag works
  anywhere, Meta+right-drag resizes.
- **Capture mode** (default): click into the window. The PC pointer disappears, a blue
  border and a hint appear, and mouse and keyboard go to the device. Press **Right Ctrl** to
  get the mouse back. Switching to another window also releases it.
- **Click-to-position mode** (Ctrl+Alt+M): the PC pointer stays free. Moving it over the
  video moves the device pointer to the same spot, clicks and drags happen there, and keys
  go to the device while the window has focus.

| Mouse on the PC | On the device |
|---|---|
| Left click | Click/tap |
| Right click | Secondary click (context menu) |
| Wheel, touchpad scroll | Scroll |
| Middle click | Middle button |

### Key bindings

Default PC hotkeys (work in both modes while the window has focus):

| PC keys | Action |
|---|---|
| Ctrl+Alt+H | Home |
| Ctrl+Alt+A | App Switcher |
| Ctrl+Alt+C | Control Center |
| Ctrl+Alt+N | Notification Center |
| Ctrl+Alt+S | Spotlight |
| Ctrl+Alt+L | Lock |
| Ctrl+Alt+Up / Down | Volume up / down |
| Ctrl+Alt+P | Play/Pause |
| Ctrl+Alt+3 | Screenshot |
| Ctrl+Alt+D | Send input to the next connected device |
| Ctrl+Alt+M | Switch between capture and click-to-position |
| Right Ctrl | Release the captured mouse |

What each action sends to the device is set in `[shortcuts]`. The defaults are standard
iOS hardware keyboard shortcuts and HID consumer keys; verify them on your devices with
[TESTING.md](TESTING.md):

| Action | Sent to the device |
|---|---|
| Home | Consumer key AC Home (`consumer:0x223`) |
| App Switcher | Globe+Up |
| Control Center | Globe+C |
| Notification Center | Globe+N |
| Spotlight | Cmd+Space |
| Lock | Consumer key Power (`consumer:0x30`) |
| Volume | Consumer keys `0xE9` / `0xEA` |
| Play/Pause | Consumer key `0xCD` |
| Screenshot | Cmd+Shift+3 |

### Several devices

Pair both devices once. Both stay connected. Input goes to the device that is mirroring
(matched by name); otherwise to the first one that connected. Ctrl+Alt+D cycles through
connected devices. The window title shows where input goes.

After the device sleeps or the PC resumes from suspend, the device reconnects over
Bluetooth by itself; wake or unlock it if it does not.

## Configuration

`~/.config/iphone-mirror/config.toml` (or `$XDG_CONFIG_HOME/iphone-mirror/config.toml`) is
created on first start. Example:

```toml
name = "Linux PC"          # shown under Screen Mirroring
width = 1920               # display size offered to the device
height = 1080
fps = 60
hevc = true                # allow H.265; set false if a device shows a black screen
audio = true
always_on_top = true
release_key = "ControlRight"   # winit KeyCode name, e.g. "Pause", "F12"
pointer_gain = 1.0         # capture mode; also counts per point for the fallback below
absolute_pointer = true    # false: click-to-position homes the pointer and moves relatively

[bindings]                 # PC hotkey -> action
"ctrl+alt+h" = "home"

[shortcuts]                # action -> what the device receives
home = "consumer:0x223"
app_switcher = "globe+up"

[[devices]]
address = "AA:BB:CC:DD:EE:FF"
name = "My iPhone"
```

Combo syntax: modifiers `ctrl`, `shift`, `alt`/`option`, `cmd`, `globe`, joined with `+`
and a key (`a`-`z`, `0`-`9`, `f1`-`f12`, `up`, `down`, `left`, `right`, `space`, `tab`,
`enter`, `escape`, `backspace`, `delete`, `home`, `end`, `pageup`, `pagedown`), or
`consumer:0xNNN` for a HID consumer usage.

Logging uses `RUST_LOG`, for example `RUST_LOG=debug iphone-mirror`.

## Commands

| Command | Purpose |
|---|---|
| `iphone-mirror` / `iphone-mirror run` | Mirror window with Bluetooth control |
| `iphone-mirror pair` | Pair new devices |
| `iphone-mirror hid` | Console to test HID reports without mirroring; prints its commands on start |
| `iphone-mirror dump <dir>` | Write the decrypted video stream to `<dir>` for `ffplay` |

## Testing without a device

`tools/fake_iphone.py` simulates an iPhone: pairing, FairPlay, SETUP, an encrypted H.264
test pattern and AAC audio. It needs PyAV, NumPy and cryptography:

```bash
python -m venv /tmp/fake-venv && /tmp/fake-venv/bin/pip install av numpy cryptography
```

```bash
/tmp/fake-venv/bin/python tools/fake_iphone.py 127.0.0.1 7000 10
```

Unit tests cover crypto (pair-verify, FairPlay vectors, CBC), RTSP parsing, codec config
parsing, HID report encoding and the German keymap:

```bash
cd linux && cargo test
```

## Known limitations

- **Not verified on real devices yet.** Pairing, reconnect, shortcuts and latency need the
  checks in [TESTING.md](TESTING.md).
- **Wayland and always on top.** Wayland has no protocol for staying on top, so
  `always_on_top` only works on X11. On KDE Plasma add a window rule: System Settings >
  Window Management > Window Rules > Add New, set **Window class** to `iphone-mirror`
  (exact match), add **Keep above other windows** = Force, Yes. The same rule in
  `~/.config/kwinrulesrc` (merge `count` and `rules` if you already have rules):

  ```ini
  [General]
  count=1
  rules=iphone-mirror

  [iphone-mirror]
  Description=iPhone Mirror on top
  wmclass=iphone-mirror
  wmclassmatch=1
  above=true
  aboverule=2
  ```

  Then reload KWin with `qdbus6 org.kde.KWin /KWin reconfigure`.
- **Resizing** the frameless window needs the compositor's shortcut (KDE: Meta+right-drag).
- **Rounded corners** need a compositor that supports transparent windows; otherwise the
  corners are black.
- **Scrolling in click-to-position mode** uses the relative wheel; AssistiveTouch on the
  iPhone may ignore it while the absolute pointer is active.
- **Homing fallback** (`absolute_pointer = false`) is approximate because iOS accelerates
  relative motion. Closed-loop correction from the video is not implemented.
- **One mirroring session at a time.** A second device that starts mirroring replaces the
  first.
- **No tray icon.** Use the hotkeys and the window title.
- **Changing the HID descriptor** (a future update of this program) requires forgetting
  "iPhone Mirror" on the device and pairing again, because iOS caches it.
- AirPlay audio-only streaming and video casting from apps (HLS) are not supported, only
  Screen Mirroring.

## Credits and license

GPL-3.0-or-later, because it includes FairPlay code from UxPlay.

- [UxPlay](https://github.com/FDH2/UxPlay) (GPL-3.0): protocol reference and the vendored
  `vendor/playfair` code.
- RPiPlay and shairplay: the receiver and FairPlay work UxPlay builds on.
- [0xCodez/iphone-mirror-windows](https://github.com/0xCodez/iphone-mirror-windows)
  (GPL-3.0): the Python receiver this port started from, and `tools/fake_iphone.py`.
- [RayrenSX/iPhoneMirror](https://github.com/RayrenSX/iPhoneMirror) (GPL-3.0): findings on
  absolute pointing over Bluetooth on iOS.

[PORTING.md](PORTING.md) explains the protocol research and design decisions.
