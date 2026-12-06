# Manual test checklist

Run each check on both devices and fill in the result columns. Start the program with
`RUST_LOG=info iphone-mirror` so the log shows what happens. The `hid` console
(`iphone-mirror hid`) tests control without mirroring.

Devices: **iPhone 13, iOS 27.0.1** (pointer via AssistiveTouch) and **iPad (A16),
iPadOS 26.1** (native pointer, AssistiveTouch for the button shortcuts).

## What was verified without devices

| Check | Result |
|---|---|
| Unit tests: pair-verify, AirPlay PIN pairing, FairPlay (21 recorded sessions), CBC, RTSP, codec config, HID reports, German keymap, hotkey matching | ✓ 19/19 |
| Full session against `tools/fake_iphone.py`: `/info`, pair-setup, pair-verify, fp-setup, SETUP, decryption | ✓ |
| Dumped stream decodes with ffprobe (120/120 frames) | ✓ |
| Window decodes with VA-API (`vah264dec`, AMD RX 9060 XT) and shows 590x1280 video | ✓ |
| AAC decoding reaches the audio sink | ✓ (AAC-LC from the simulator; AAC-ELD only on a device) |
| mDNS service visible through Avahi (`avahi-browse -rt _airplay._tcp`) | ✓ |
| GATT HID service, advertisement and agent register on BlueZ 5.88 | ✓ |
| Decode latency, simulator: `vah264dec` 34.6 ms (holds a frame), `avdec_h264` 0.5 ms | ✓ |
| BLE report delivery (`btmon`): 13 ms mean, no queue at 8 ms pacing | ✓ |

The iPhone 13 column was checked live on 2026-12-05 by watching the mirrored screen. iOS
ignores buttons on the relative mouse report, so the pointer and clicks use the absolute
report. With AssistiveTouch "Perform Touch Gestures" on, Settings ignores the mouse
wheel (TikTok reads it) and a drag scrolls with a short glide. On 2026-12-06 it was checked
again with that option off: the wheel on the relative report scrolls everywhere, but only
when reports arrive fast. Two reports in a row scroll nothing, single reports more than
about 100 ms apart never do, and four in a row 16 ms apart move about 12% of the screen, so
each PC notch sends four. With the option off a held left button does not drag, but the
right button does (sliders and home screen pages follow it live), and a right click opens
the context menu. Guessing a drag from a held left press turned clicks made while the
mouse still moved into right clicks, so the iPhone drags with the right button.

The iPad column was checked the same way on 2026-12-06, with AssistiveTouch on. The iPad
is the opposite: the wheel on the relative report scrolls everywhere, with or without
AssistiveTouch. It reads only ±1 per report (a single report of 4 does nothing) and
scrolls naturally (+1 shows content further down). Held drags (home screen pages, sliders)
follow the mouse only with AssistiveTouch "Perform Touch Gestures" off; with it on, iPadOS
plays the drag back on release. The program sends one report per notch to devices whose
Bluetooth class is "computer" (iPad `0x6a0110`, iPhone `0x7a020c`). The iPad also requires
AirPlay PIN pairing when it is managed.

## Per-device checks

| # | Check | How | iPhone 13 | iPad (A16) |
|---|---|---|---|---|
| 1 | Bluetooth pairing | `iphone-mirror pair`, tap the PC's Bluetooth name (printed by `pair`) in Settings > Bluetooth | ✓ | ✓ |
| 2 | Device listed as connected | `iphone-mirror hid`, then `devices` | ✓ | ✓ |
| 3 | Pointer | `abs 0.5 0.5` puts the pointer in the center | ✓ | ✓ |
| 4 | Click | `absclick 0.38 0.35` on an icon opens it | ✓ | ✓ |
| 5 | Secondary click | `click right` on an icon opens the context menu | | ✓ |
| 6 | Scroll | `abs 0.5 0.6`, then `scroll -1` in Settings scrolls the list | ✓ native wheel, 4 reports per notch | ✓ native wheel, 1 report per notch |
| 7 | Drag | `drag 0.5 0.8 0.5 0.3` scrolls a list | ✓ live with the right button (home pages, sliders) | ✓ live, Perform Touch Gestures off |
| 8 | Text, German layout | `type Grüße äöü ß ÄÖÜ @€?` in Notes shows exactly that | ✓ | ✓ (in Spotlight) |
| 9 | Click in place | `click` clicks where the pointer is | | |
| 10 | Corner reach | `abs 0.02 0.98`, `abs 0.98 0.02` | | |
| 11 | Esc goes home | press Esc in the window | | |
| 12 | Home | `action home` | ✓ | ✓ |
| 13 | App Switcher | assign button 3 in AssistiveTouch, then `action app_switcher` | ✓ button 3 (Globe+Up ✗) | ✓ button 3 |
| 14 | Control Center | assign button 4, then `action control_center` | ✓ button 4 (Globe+C ✗) | ✓ button 4 |
| 15 | Notification Center | assign button 5, then `action notification_center` | ✓ button 5 (Globe+N ✗) | ✓ button 5 |
| 16 | Spotlight | `action spotlight` | ✓ | ✓ |
| 17 | Lock | `action lock` | | |
| 18 | Volume up/down | `action volume_up`, `action volume_down` | ✓ | |
| 19 | Play/Pause | `action play_pause` with music playing | | |
| 20 | Screenshot | `action screenshot` | | |
| 21 | Mirroring starts | Control Center > Screen Mirroring > PC name; log shows codec and `video decoder:` | ✓ | ✓ after the AirPlay PIN |
| 22 | Codec used | log line `video WxH H.264` or `H.265` | ✓ H.264 500x1080 | ✓ H.264 1554x1080 |
| 23 | Sound | play a video on the device | | |
| 24 | Rotation | rotate the device; the window turns | | |
| 25 | Stop mirroring | stop from Control Center; the window clears (iOS 27 typeless TEARDOWN) | | |
| 26 | Capture mode | Ctrl+Alt+M, click the window, move (white dot), click, type, Right Ctrl releases | | |
| 27 | Click-to-position | default mode: hover and click on icons | | |
| 28 | Input follows mirroring device | mirror from one device while both are connected | | |
| 29 | Device switch hotkey | Ctrl+Alt+D | | |
| 30 | Reconnect after a drop | `bluetoothctl disconnect <device>`; log shows `GATT database served again`, then `Ready` | ✓ about 3 s | |
| 31 | Reconnect after device lock/unlock | lock 1 min, unlock, `devices` | | |
| 32 | Reconnect after PC suspend | `systemctl suspend`, resume, wait 30 s | | |
| 33 | Latency | move over the window for 10 s; read `input latency` and `video latency` in the log | | |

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
