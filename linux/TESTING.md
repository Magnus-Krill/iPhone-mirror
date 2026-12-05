# Manual test checklist

Run each check on both devices and fill in the result columns. Start the program with
`RUST_LOG=info iphone-mirror` so the log shows what happens. The `hid` console
(`iphone-mirror hid`) tests control without mirroring.

Devices: **iPhone 13, iOS 27.0.1** (pointer via AssistiveTouch) and **iPad (A16),
iPadOS 26.1** (native pointer).

## What was verified without devices

| Check | Result |
|---|---|
| Unit tests: pair-verify, FairPlay (21 recorded sessions), CBC, RTSP, codec config, HID reports, German keymap, hotkey matching | ✓ 19/19 |
| Full session against `tools/fake_iphone.py`: `/info`, pair-setup, pair-verify, fp-setup, SETUP, decryption | ✓ |
| Dumped stream decodes with ffprobe (120/120 frames) | ✓ |
| Window decodes with VA-API (`vah264dec`, AMD RX 9060 XT) and shows 590x1280 video | ✓ |
| AAC decoding reaches the audio sink | ✓ (AAC-LC from the simulator; AAC-ELD only on a device) |
| mDNS service visible through Avahi (`avahi-browse -rt _airplay._tcp`) | ✓ |
| GATT HID service, advertisement and agent register on BlueZ 5.88 | ✓ |
| Pairing, reports, reconnect, latency with a real device | not possible here |

## Per-device checks

| # | Check | How | iPhone 13 | iPad (A16) |
|---|---|---|---|---|
| 1 | Bluetooth pairing | `iphone-mirror pair`, tap "iPhone Mirror" in Settings > Bluetooth | | |
| 2 | Device listed as connected | `iphone-mirror hid`, then `devices` | | |
| 3 | Relative pointer moves | `move 100 0`, `move 0 100` | | |
| 4 | Click | `click` on an app icon opens it | | |
| 5 | Secondary click | `click right` on an icon opens the context menu | | |
| 6 | Wheel scroll | `scroll -3` in Settings scrolls | | |
| 7 | Horizontal scroll | `pan 3` in Photos | | |
| 8 | Text, German layout | `type Grüße äöü ß ÄÖÜ @€?` in Notes shows exactly that | | |
| 9 | Absolute pointer | `abs 0.5 0.5` puts the pointer in the center; `abs 0.1 0.9` bottom left | | |
| 10 | Absolute click | `absclick 0.5 0.95` hits the bottom center | | |
| 11 | Homing fallback | `home 195 422 1.0` (iPhone) / `home 410 590 1.0` (iPad) lands near the center; note the error in points | | |
| 12 | Home | `action home` | | |
| 13 | App Switcher | `action app_switcher` | | |
| 14 | Control Center | `action control_center` | | |
| 15 | Notification Center | `action notification_center` | | |
| 16 | Spotlight | `action spotlight` | | |
| 17 | Lock | `action lock` | | |
| 18 | Volume up/down | `action volume_up`, `action volume_down` | | |
| 19 | Play/Pause | `action play_pause` with music playing | | |
| 20 | Screenshot | `action screenshot` | | |
| 21 | Mirroring starts | Control Center > Screen Mirroring > PC name; log shows codec and `video decoder:` | | |
| 22 | Codec used | log line `video WxH H.264` or `H.265` | | |
| 23 | Sound | play a video on the device | | |
| 24 | Rotation | rotate the device; the window turns | | |
| 25 | Stop mirroring | stop from Control Center; the window clears (iOS 27 typeless TEARDOWN) | | |
| 26 | Capture mode | click the window, move, click, type, Right Ctrl releases | | |
| 27 | Click-to-position | Ctrl+Alt+M, hover and click on icons | | |
| 28 | Input follows mirroring device | mirror from one device while both are connected | | |
| 29 | Device switch hotkey | Ctrl+Alt+D | | |
| 30 | Reconnect after device lock/unlock | lock 1 min, unlock, `devices` | | |
| 31 | Reconnect after PC suspend | `systemctl suspend`, resume, wait 30 s | | |
| 32 | Latency | move in capture mode for 10 s; read `input latency` in the log | | |

If a shortcut does not work, try the alternatives in the config, for example
`home = "globe+h"` or `home = "cmd+h"`, and note which one works.

## Latency

The program logs the PC side of the input path (window event to the report written into
BlueZ's notify socket) every 500 motion reports:

```text
input latency (event to BLE socket): median 0.42 ms, p95 0.9 ms, max 3.1 ms
```

The Bluetooth link adds up to one connection interval (iOS uses 15 ms for HID devices)
and the device adds one display frame. To measure end to end, film the PC mouse and the
device screen with a 240 fps phone camera and count frames between the mouse moving and
the device pointer moving. The target is under 50 ms.
