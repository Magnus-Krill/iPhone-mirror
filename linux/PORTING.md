# Porting notes: Linux, Rust, Bluetooth control

This port keeps upstream's approach (the PC is an AirPlay receiver, nothing is installed on
the device) and replaces WebDriverAgent/USB control with a Bluetooth HID keyboard and mouse
that the PC emulates through BlueZ. These are the Step 0 findings and the decisions taken
from them. Research date: 2026-12-05.

Target devices: iPhone 13 on iOS 27.0.1 and iPad (A16) on iPadOS 26.1.

## 1. AirPlay mirroring on iOS 26 and 27

Reference: UxPlay 1.73.7 (2026-09-04) and master `dcbeb07` (2026-11-28), its issue
tracker, and upstream's Python receiver.

| Topic | Finding | Decision |
|---|---|---|
| Pairing | iOS 26.x and 27.0 still accept legacy pairing (features bit 27): `pair-setup` returns the receiver's Ed25519 key, `pair-verify` is X25519 + Ed25519 with AES-128-CTR. UxPlay still runs with `FEATURES_1 = 0x5A7FFEE6`. HomeKit/SRP pairing is only used when a PIN or password is set, or when a managed device requires AirPlay pairing (`/pair-pin-start`). | Legacy pairing, plus SRP PIN pairing (`/pair-setup-pin`, as UxPlay) for devices that demand it. The PIN appears as a desktop notification. |
| FairPlay | iOS screen mirroring still uses FairPlay v3 (`fp-setup` byte 4 = `0x03`, modes 0 to 3). UxPlay added FairPlay v2 in 2026-11 (`req[4] == 0x02`), but only macOS Music uses it. | Vendor UxPlay's `lib/playfair` C code unchanged and call `playfair_decrypt` over FFI. v2 is not implemented; the receiver answers it with 501. |
| Video codec | Clients send H.264 unless the receiver sets features bit 42 (`SupportsScreenMultiCodec`). Then newer clients may send H.265: the type-1 codec packet carries `hvc1` at offset 4 and VPS/SPS/PPS records at offset `0x75`. Some iOS 27 clients send an empty type-1 packet when bit 42 is off (UxPlay #535). | Advertise bit 42 and decode both H.264 and H.265 with `avdec_h264`/`avdec_h265`. VA-API (`vah264dec`) holds each frame until the next arrives (34.6 ms on a 30 fps test stream, seconds on a still iOS screen, which only sends frames on change), so it is not used. Bit 42 can be turned off in the config if a device misbehaves. |
| Audio | Mirroring audio is still AAC-ELD (`ct=8`, 44.1 kHz, 480 samples per frame, AES-128-CBC per packet with the stream key and `eiv`). | GStreamer `avdec_aac` with codec data `f8e85000`. |
| TEARDOWN | iOS 27 no longer sends `TEARDOWN` with stream type 110 when mirroring stops. It sends only the typeless `TEARDOWN` (UxPlay #540, fixed in 1.73.7). | A typeless `TEARDOWN` ends video, audio and the session. |
| `/info` | iOS 27 skips the initial `GET /info` with `txtAirPlay` qualifier unless it found the receiver through the Bluetooth LE beacon. | `/info` answers all variants; nothing depends on the qualifier request. |
| Mirroring vs. audio | AirPlay audio output from the media card is not screen mirroring and never opens a video stream (UxPlay #547). | Documented in the README. |

## 2. HID transport: BLE HID-over-GATT

**Decision: BLE HID over GATT (HOGP) through bluer's GATT server and LE advertising.**

| | BLE HOGP | Classic BT HID |
|---|---|---|
| BlueZ changes | None. Uses BlueZ's standard `GattManager1` and `LEAdvertisingManager1`. | BlueZ's `input` plugin must be disabled (`--noplugin=input`) to free PSM 17/19. That breaks every real Bluetooth keyboard and mouse on the PC. The device class also has to change to a peripheral class. |
| Pairing with iOS | LE Secure Connections, Just Works with a `NoInputNoOutput` agent. Reports require encryption, which triggers bonding on first access. | SSP Just Works; iOS shows it under "Other devices". |
| Reconnect | iOS reconnects bonded HID peripherals by itself when they advertise. It keeps reconnecting until the user taps "Forget This Device". | The host (iOS) or the device can page; BlueZ needs a manual `Connect` on the profile. |
| Several devices | One GATT database for all centrals. BlueZ's `AcquireNotify` opens one socket per device (`src/gatt-database.c`: `sock_io_read` notifies only that socket's device), so the app can target one device. | One L2CAP pair per device; also targetable. |
| Proven on iOS | Yes. RayrenSX/iPhoneMirror (GPL-3.0, Windows) ships BLE HID to iPhone AssistiveTouch and iPad. | Yes (older hobby projects). |
| Rust support | bluer has GATT server, advertising, agent and per-device notify IO. | Needs raw L2CAP sockets plus an SDP record through `ProfileManager1`. |

HOGP wins because it needs no system-wide BlueZ change, reconnects without help from the
PC, and lets one GATT server address each paired device separately.

Known HOGP pitfalls and how the port handles them:

- iOS caches the report map. After a descriptor change the device must be forgotten and
  paired again. The report map has a version number in the code and the README says so.
- The first input after a reconnect can be lost while iOS subscribes again. Input is only
  sent to devices whose notify socket is open.
- Advertising keeps running while any configured device is disconnected, so iOS can
  reconnect after sleep, unlock or PC suspend.

## 3. Pointer positioning: absolute pointer works

iOS and iPadOS accept a Generic Desktop **Mouse** collection whose X/Y are absolute
(`Logical Minimum 0`, `Logical Maximum 32767`, Input `Data,Var,Abs`). Evidence:

- RayrenSX/iPhoneMirror PR #82 (merged 2026) uses exactly this to put the iPad pointer on
  the clicked spot, and release v1.8.5-pre fixed the same mode on an iPhone with
  AssistiveTouch.
- An Apple Developer Forums thread (770639) reports absolute 0 to 32767 cursor movement
  working on iPad, with a button-release caveat.

No Apple document confirms this. HID digitizer (touch screen, usage page 0x0D) collections
were not found to work for pointer control and are not used.

Quirks reported by that project, applied here:

- iOS can ignore the first absolute sample after a connect, and an unchanged sample after a
  relative motion. Click-to-position first sends a sample offset by 1% and then the real
  one.
- A press and release in the same input cycle can get lost. Absolute clicks wait one frame
  (16 ms) between down and up.
- AssistiveTouch does not reliably honour the wheel on the absolute collection.

**Decision:** the pointer and clicks use the absolute mouse (report 3), because iOS 27
ignores buttons on the relative mouse (report 2). Scrolling uses the wheel on report 2,
which iOS reads everywhere once AssistiveTouch "Perform Touch Gestures" is off (with it on,
Settings ignores it). iOS reads only ±1 per report. iPadOS scrolls a step per report; the
iPhone scrolls by wheel speed and ignores reports more than about 100 ms apart, so devices
that are not Bluetooth class "computer" get four reports per notch. With that setting off
the iPhone taps with the left button and drags with the right one. Capture mode moves a
virtual cursor on the PC and sends absolute positions too.

## 4. Other decisions

- **Rendering:** winit 0.30 + wgpu 31. Frames are decoded by GStreamer into RGBA in system
  memory and uploaded to a texture. Zero-copy dmabuf import is not done (wgpu has no stable
  dmabuf import); at 1080p60 the upload is a few hundred MB/s, which is acceptable.
- **Pointer capture:** winit `CursorGrabMode::Locked` (Wayland pointer-constraints) with
  `Confined` as fallback (X11), relative motion from `DeviceEvent::MouseMotion` (Wayland
  relative-pointer, X11 XInput2 raw motion). Works on KDE Plasma.
- **Always on top:** winit `WindowLevel::AlwaysOnTop` works on X11. Wayland has no protocol
  for it; the README has a KWin window rule.
- **mDNS:** mdns-sd runs its own responder on UDP 5353 with `SO_REUSEPORT`, which coexists
  with Avahi. Avahi is not required.
- **Tray menu:** not implemented. Device switching uses hotkeys and follows the device that
  is mirroring.
- **Keyboard:** HID usages come from the physical key position (scancode), so the layout set
  on the device decides which character appears. Set the device to German.
- **Windows:** `src/bt/mod.rs` keeps the device bookkeeping; `bt/bluez.rs` (bluer) and
  `bt/winrt.rs` (`GattServiceProvider`) serve the HID service. Windows lets apps publish HID
  0x1812 (the windows-ble-hid project drives iOS this way), pairs by itself, and cannot set
  the GAP appearance. The BlueZ re-registration workaround and the battery service are not
  ported. The Windows build compiles but is untested.

## Credits

- UxPlay (FDH2/UxPlay, GPL-3.0): protocol reference and the vendored `playfair` code.
- RPiPlay and shairplay: the original receiver and FairPlay work UxPlay builds on.
- 0xCodez/iphone-mirror-windows (GPL-3.0): the Python receiver this port started from.
- RayrenSX/iPhoneMirror (GPL-3.0): iOS HID findings for absolute pointing.
