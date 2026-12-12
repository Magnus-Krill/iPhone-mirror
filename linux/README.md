# iphone-mirror

`iphone-mirror` shows an iPhone or iPad screen on a Linux or Windows PC and lets you control
the device with the PC's mouse and keyboard. Nothing is installed on the device:

- **Mirroring** uses the device's built-in AirPlay Screen Mirroring. The PC acts as an
  AirPlay receiver.
- **Control** uses Bluetooth. The PC pretends to be a Bluetooth LE mouse and keyboard
  (HID over GATT through BlueZ, or the WinRT Bluetooth API on Windows), so iOS shows its
  own pointer and accepts key presses.

No WebDriverAgent, no USB cable, no Developer Mode, no signing.

Tested on an iPhone 13 (iOS 27) and an iPad (A16) (iPadOS 26); [TESTING.md](TESTING.md)
lists what was checked. Other devices with iOS/iPadOS 26 or later should behave the same.
The program tells iPhone and iPad apart by their Bluetooth device class and adapts
scrolling to each.

## Quick install

Paste one command. It downloads `iphone-mirror`, installs everything it needs, builds it,
and asks whether it should start automatically.

**Linux** (Arch, CachyOS, Debian, Ubuntu, Fedora), in a terminal:

```bash
curl -fsSL https://raw.githubusercontent.com/Magnus-Krill/iPhone-mirror/main/tools/install.sh | bash
```

**Windows** (untested), in PowerShell. Allow the admin prompts, then open a new PowerShell
window:

```powershell
irm https://raw.githubusercontent.com/Magnus-Krill/iPhone-mirror/main/tools/install.ps1 | iex
```

## Quick setup

The short version. Each step links to the details further down.

### Linux

1. Run the Linux command from [Quick install](#quick-install). It asks for your password.
   From a clone, run `tools/install.sh` instead. By hand: [Install dependencies](#install-dependencies)
   and [Build](#build).
2. If you use a firewall, allow your home network ([Firewall](#firewall)).
3. Pair the device: run `iphone-mirror pair`, then on the device open **Settings >
   Bluetooth** and tap the PC. Press Ctrl+C when the terminal prints `paired`.
4. Set up the device once (see [Device setup](#device-setup)).
5. Run `iphone-mirror`, then on the device open **Control Center > Screen Mirroring** and
   pick the PC.

### Windows (untested)

You need Windows 10 version 2004 or later and a Bluetooth adapter that can act as an LE
peripheral (most Intel adapters can, some cheap dongles cannot).

1. Run the Windows command from [Quick install](#quick-install), then open a new PowerShell
   window. From a clone, run `powershell -ExecutionPolicy Bypass -File tools\install.ps1`
   instead.
2. Pair the device: run `iphone-mirror pair`, then on the device open **Settings >
   Bluetooth** and tap the PC. Allow the pairing if Windows asks. Allow `iphone-mirror` on
   private networks when Windows Firewall asks.
3. Set up the device once (see [Device setup](#device-setup)).
4. Run `iphone-mirror`, then on the device open **Control Center > Screen Mirroring** and
   pick the PC.

More in [Windows notes](#windows-notes).

### Device setup

Do this once on each iPhone or iPad:

1. **Settings > Accessibility > Touch > AssistiveTouch**: turn it on, and turn off
   **Perform Touch Gestures** and **Dwell Control**.
2. **Settings > General > Keyboard > Hardware Keyboard**: pick **German** (shows only while
   `iphone-mirror` runs).
3. Optional: assign mouse buttons 3 to 5 to App Switcher, Control Center and Notification
   Center ([Turn on AssistiveTouch](#2-turn-on-assistivetouch)).

On the iPhone, drag with the right mouse button; the left button taps.

## Install dependencies

You need Rust 1.92 or newer, BlueZ 5.66 or newer, GStreamer 1.24 or newer with the libav
plugins (FFmpeg decoders), and a Vulkan or OpenGL driver.

**Arch Linux / CachyOS**

```bash
sudo pacman -S --needed rust bluez bluez-utils dbus gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav vulkan-icd-loader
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
gst-inspect-1.0 avdec_h264 avdec_h265 avdec_aac | grep -E "^Factory|Long-name"
```

## Build

```bash
cd linux
cargo build --release
```

The binary is `linux/target/release/iphone-mirror`.

### Start automatically

Install the binary and the systemd user service. It starts with your desktop session and
restarts after a crash:

```bash
cargo install --path linux --locked
cp linux/iphone-mirror.service ~/.config/systemd/user/
systemctl --user enable --now iphone-mirror
```

Logs: `journalctl --user -u iphone-mirror -f`. Stop it: `systemctl --user stop iphone-mirror`.

## Windows notes

The Windows build compiles but has not run on a Windows PC yet. Setup is in
[Quick setup](#windows-untested).

- If the log says creating the HID GATT service failed, the Bluetooth adapter cannot act as
  an LE peripheral.
- The device lists the PC under its computer name. Windows pairs by itself;
  `iphone-mirror pair` only advertises.
- The AirPlay PIN appears in a message box.
- The config is `%APPDATA%\iphone-mirror\config.toml`.
- The install script can add autostart. By hand, put a shortcut to
  `%USERPROFILE%\.cargo\bin\iphone-mirror.exe` into the folder that `shell:startup` opens.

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
2. On the device open **Settings > Bluetooth** and tap the PC under "Other Devices". It
   shows the PC's Bluetooth name, which `pair` prints (for example `cachyos-x8664`). To
   rename it, run `bluetoothctl system-alias "New Name"` before pairing. If the PC is
   already paired for audio, tap **(i) > Forget This Device** on it first, then pair again.
3. The PC shows a notification with a code. If the device shows the same code, tap
   **Pair** on both. Pairing needs a desktop session for that notification.
4. The terminal prints `paired <name> (<address>)`. Repeat for the second device, then
   press Ctrl+C.

To pair without stopping the program, set `always_pairable = true` in the config. The PC then
stays visible over Bluetooth, and every new pairing still needs your OK in the notification.

Pairing mode also makes the PC visible to classic Bluetooth, so the device pairs over both
transports. Only that gives BlueZ the device's audio services for `bluetooth_audio`.

BlueZ keeps the pairing; every paired device gets input. Keep the device's Bluetooth name the
same as its device name (Settings > General > About > Name): input follows the mirroring
device by matching that name.

### 2. Turn on AssistiveTouch

The iPhone shows a mouse pointer only through AssistiveTouch. The iPad shows one by itself,
but needs AssistiveTouch for the button shortcuts below.

1. **Settings > Accessibility > Touch > AssistiveTouch**: turn it on. Further down, make
   sure **Dwell Control** is off: it clicks wherever the pointer rests.
   Also turn off **Perform Touch Gestures**: with it on, iOS ignores the mouse wheel in most
   apps and plays a held drag back only on release. With it off, held drags follow the mouse
   live. On the iPhone drag with the right button: its left button then only taps.
2. In the same screen, under **Pointer Devices**, open **Devices**: the PC is listed while
   `iphone-mirror` runs. Set **Tracking Speed** to taste.
3. iOS has no keyboard shortcut for App Switcher, Control Center and Notification Center,
   so those hotkeys click mouse buttons 3, 4 and 5. Assign them once:
   1. Under **Devices**, tap the PC, then **Customize Additional Buttons**.
   2. When iOS asks you to press a button, press the hotkey from the table below in the
      mirror window. A row such as **Button 3** appears (the iPad opens its list directly).
   3. Tap the row, pick the action (the iPhone has a search field, the iPad a long list to
      scroll) and go back.

   | Press in the window | Row | Assign (German iOS) |
   |---|---|---|
   | Ctrl+Alt+A or middle click | Button 3 | App Switcher (App-Umschalter) |
   | Ctrl+Alt+C | Button 4 | Control Center (Kontrollzentrum) |
   | Ctrl+Alt+N | Button 5 | Notification Center (Mitteilungszentrale) |

   On German iOS the path is **Einstellungen > Bedienungshilfen > Tippen > AssistiveTouch >
   Zeigegeräte > Geräte > (PC) > Zusätzliche Tasten anpassen …**.

With AssistiveTouch off, the iPad's tracking speed is under **Settings > Accessibility >
Pointer Control**.

### 3. Set the hardware keyboard layout to German

Keys are sent by position, not as characters, so the device's layout decides what appears.
With German set, umlauts and `ß` come from the keys where a German keyboard has them.

1. Connect the device (run `iphone-mirror` or `iphone-mirror hid`).
2. Open **Settings > General > Keyboard > Hardware Keyboard**. This item only appears while a
   hardware keyboard is connected.
3. Tap **German** and pick the **German** layout.

### 4. Start mirroring

1. Run `iphone-mirror` (same as `iphone-mirror run`), or let the service run it. It waits in
   the background without a window.
2. On the device open **Control Center > Screen Mirroring** and choose the PC's name. This
   is Screen Mirroring, not the AirPlay audio button in the media card.
3. If the device asks for an AirPlay code (managed iPads require AirPlay pairing), the PC
   shows a 4-digit code as a desktop notification and in the log. Enter it on the device.

## Using the window

The window opens when a device starts Screen Mirroring and closes when it stops. Closing
it hides the mirror until the next session; the program keeps running.

The window has the device's shape, has no title bar and stays on top (on X11; see
[Known limitations](#known-limitations) for Wayland).

- **Move the window**: drag its top edge (the top 28 pixels). On KDE, Meta+drag works
  anywhere, Meta+right-drag resizes.
- **Click-to-position mode** (default): the PC pointer stays free and visible. Moving it
  over the video puts the device pointer on the same spot, clicks and drags happen there, and
  keys go to the device while the window has focus. Your PC pointer shows the position
  instantly; the device's pointer follows in the video.
- **Capture mode** (Ctrl+Alt+M, then click into the window): the PC pointer is locked to
  the window and drawn as a white dot over the video, so it never waits for the video. A
  blue border and a hint appear. Press **Right Ctrl** to get the mouse back. Switching to
  another window also releases it.

| Mouse on the PC | On the device |
|---|---|
| Left click | Click/tap |
| Right click | Secondary click (context menu); hold and move to drag on the iPhone |
| Wheel, touchpad scroll | Scroll (needs Perform Touch Gestures off) |
| Middle click | Button 3 (App Switcher once assigned) |

### Key bindings

Default PC hotkeys (work in both modes while the window has focus):

| PC keys | Action |
|---|---|
| Esc, Ctrl+Alt+H | Home |
| Ctrl+Alt+A | App Switcher |
| Ctrl+Alt+C | Control Center |
| Ctrl+Alt+N | Notification Center |
| Ctrl+Alt+S | Spotlight |
| Ctrl+Alt+L | Lock |
| Ctrl+Alt+Up / Down | Volume up / down |
| Ctrl+Alt+P | Play/Pause |
| Ctrl+Alt+3 | Screenshot |
| Ctrl+Alt+D | Send input to the next connected device |
| Ctrl+Alt+M | Switch between click-to-position and capture |
| Right Ctrl | Release the captured mouse |

What each action sends to the device is set in `[shortcuts]`. Esc is bound to Home, so it
does not reach apps; remove `esc = "home"` from `[bindings]` to send it. Tested on an
iPhone 13 with iOS 27; Home, the three buttons and Spotlight also on the iPad:

| Action | Sent to the device |
|---|---|
| Home | Consumer key AC Home (`consumer:0x223`), works |
| App Switcher | Mouse button 3 (`button:3`) assigned in AssistiveTouch, works |
| Control Center | Mouse button 4 (`button:4`) assigned in AssistiveTouch, works |
| Notification Center | Mouse button 5 (`button:5`) assigned in AssistiveTouch, works |
| Spotlight | Cmd+Space, works |
| Lock | Consumer key Power (`consumer:0x30`) |
| Volume | Consumer keys `0xE9` / `0xEA`, works |
| Play/Pause | Consumer key `0xCD` |
| Screenshot | Cmd+Shift+3 |

### Several devices

Pair both devices once. Both stay connected. Input goes to the device that is mirroring
(matched by name); otherwise to the first one that connected. Ctrl+Alt+D cycles through
connected devices. The window title shows where input goes.

After the device sleeps or the PC resumes from suspend, the device reconnects over
Bluetooth by itself; wake or unlock it if it does not. Input returns about 3 seconds after
it reconnects: BlueZ forgets a bonded device's subscriptions silently, so the program serves
its Bluetooth services again whenever a device drops, which makes the device subscribe anew.

### Sound without mirroring

During Screen Mirroring the sound comes over AirPlay. To hear the device on the PC without
mirroring, set `bluetooth_audio = true`: when the device connects, `iphone-mirror` also
opens its Bluetooth audio link, and iOS switches its output to the PC. Linux only.

### Calls through the PC

Set `bluetooth_calls = true` to make the PC the device's headset. Calls then play on the PC,
and the PC's default microphone goes to the device. This works for phone calls and apps such as
FaceTime or WhatsApp. Other apps only use it if they allow Bluetooth microphones. iOS sends calls
to the PC whenever it is connected. To keep a call on the iPhone, pick iPhone with the audio
button during the call. Linux only.

## Configuration

`~/.config/iphone-mirror/config.toml` (or `$XDG_CONFIG_HOME/iphone-mirror/config.toml`) is
created on first start. Example:

```toml
name = "My PC"             # shown under Screen Mirroring
width = 1920               # display size offered to the device
height = 1080
fps = 60
hevc = true                # allow H.265; set false if a device shows a black screen
audio = true
bluetooth_audio = false    # true: play the device's sound on this PC without mirroring (Linux)
bluetooth_calls = false    # true: take the device's calls on this PC with its microphone (Linux)
always_pairable = false    # true: pair new devices while it runs (you still confirm each)
always_on_top = true
release_key = "ControlRight"   # winit KeyCode name, e.g. "Pause", "F12"
pointer_gain = 1.0         # capture mode speed; 1.0 = one window pixel per mouse count
report_interval_ms = 8      # min gap between pointer reports; lower if motion is choppy

[bindings]                 # PC hotkey -> action
"esc" = "home"
"ctrl+alt+h" = "home"

[shortcuts]                # action -> what the device receives
home = "consumer:0x223"
app_switcher = "button:3"
```

Combo syntax: modifiers `ctrl`, `shift`, `alt`/`option`, `cmd`, `globe`, joined with `+`
and a key (`a`-`z`, `0`-`9`, `f1`-`f12`, `up`, `down`, `left`, `right`, `space`, `tab`,
`enter`, `escape`, `backspace`, `delete`, `home`, `end`, `pageup`, `pagedown`), or
`consumer:0xNNN` for a HID consumer usage, or `button:N` (1 to 5) for a mouse button click.
Default bindings and shortcuts missing from your file are added at start; your entries win.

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
- **Globe (fn) shortcuts** do not work on the iPad: it types the letter instead. That is
  why App Switcher, Control Center and Notification Center use mouse buttons.
- **One mirroring session at a time.** A second device that starts mirroring replaces the
  first.
- **No tray icon.** Use the hotkeys and the window title.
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
