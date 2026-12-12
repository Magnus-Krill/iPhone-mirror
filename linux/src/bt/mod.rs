//! BLE HID-over-GATT peripheral. The platform backend (BlueZ on Linux, WinRT on Windows)
//! serves the GATT database and hands over one notify writer per device and report; this
//! module keeps track of them, so reports go only to the selected target.

#[cfg(target_os = "linux")]
mod bluez;
#[cfg(target_os = "linux")]
use bluez as backend;
#[cfg(windows)]
mod winrt;
#[cfg(windows)]
use winrt as backend;

use crate::hid;
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

const HID_SERVICE: u16 = 0x1812;
const HID_INFORMATION: u16 = 0x2A4A;
const REPORT_MAP: u16 = 0x2A4B;
const HID_CONTROL_POINT: u16 = 0x2A4C;
const REPORT: u16 = 0x2A4D;
const PROTOCOL_MODE: u16 = 0x2A4E;
const REPORT_REFERENCE: u16 = 0x2908;
/// bcdHID 1.11, country 0, flags: normally connectable.
const HID_INFO_VALUE: [u8; 4] = [0x11, 0x01, 0x00, 0x02];

/// The 128-bit form of a 16-bit Bluetooth SIG UUID.
const fn uuid16(v: u16) -> u128 {
    ((v as u128) << 96) | 0x0000_0000_0000_1000_8000_0080_5f9b_34fb
}

fn report_len(id: u8) -> usize {
    match id {
        hid::KEYBOARD => 8,
        hid::MOUSE => 7,
        hid::ABS_MOUSE => 5,
        _ => 2,
    }
}

/// Bluetooth device address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Address(pub [u8; 6]);

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{g:02X}")
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    /// A device subscribed to the keyboard report: it is connected and ready for input.
    Ready(Address),
    /// The keyboard subscription of a device ended.
    Gone(Address),
    /// A new device finished pairing (pairing mode only).
    Paired { address: Address, name: String },
}

#[derive(Default)]
struct State {
    writers: HashMap<(Address, u8), Arc<backend::Writer>>,
    target: Option<Address>,
    /// Bluetooth names of the devices that subscribed.
    names: HashMap<Address, String>,
    tablets: HashSet<Address>,
}

/// What the backend reports subscriptions to.
struct Shared {
    state: Mutex<State>,
    events: mpsc::UnboundedSender<Event>,
    pairing: bool,
}

impl Shared {
    /// A device subscribed to report `id`. iPads report major device class 1 (computer),
    /// iPhones 2 (phone); the name decides only when the class is unknown.
    fn subscribed(
        &self,
        addr: Address,
        id: u8,
        writer: Arc<backend::Writer>,
        name: String,
        class: Option<u32>,
    ) {
        let tablet = match class {
            Some(c) if c != 0 => (c >> 8) & 0x1F == 1,
            _ => name.contains("iPad"),
        };
        let new = {
            let mut s = self.state.lock().unwrap();
            s.writers.insert((addr, id), writer);
            if tablet {
                s.tablets.insert(addr);
            }
            s.names.insert(addr, name.clone()).is_none()
        };
        if new && self.pairing {
            let _ = self.events.send(Event::Paired {
                address: addr,
                name,
            });
        }
        tracing::debug!("{addr} subscribed to report {id}");
        if id == hid::KEYBOARD {
            let _ = self.events.send(Event::Ready(addr));
        }
    }

    /// The subscription behind `writer` ended. Returns whether it was a device's current
    /// keyboard subscription, which makes the device gone.
    fn unsubscribed(&self, addr: Address, id: u8, writer: &Arc<backend::Writer>) -> bool {
        let mut s = self.state.lock().unwrap();
        if !s
            .writers
            .get(&(addr, id))
            .is_some_and(|w| Arc::ptr_eq(w, writer))
        {
            return false;
        }
        s.writers.remove(&(addr, id));
        if id == hid::KEYBOARD {
            let _ = self.events.send(Event::Gone(addr));
        }
        id == hid::KEYBOARD
    }
}

#[derive(Clone)]
pub struct Hid {
    /// The name the device lists in its Bluetooth settings.
    pub name: String,
    shared: Arc<Shared>,
    /// Keeps the backend's registrations alive.
    _backend: Arc<dyn std::any::Any + Send + Sync>,
}

impl Hid {
    /// Serve the HID peripheral. Bonded devices get input; in `pairing` mode any device may
    /// bond and is reported through [`Event::Paired`]. With `bluetooth_audio`, a device
    /// that becomes ready is also asked for its audio stream, and with `bluetooth_calls`
    /// for its calls (Linux only).
    pub async fn start(
        pairing: bool,
        bluetooth_audio: bool,
        bluetooth_calls: bool,
    ) -> Result<(Hid, mpsc::UnboundedReceiver<Event>)> {
        let (events, rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            events,
            pairing,
        });
        let (name, backend) =
            backend::start(shared.clone(), bluetooth_audio, bluetooth_calls).await?;
        Ok((
            Hid {
                name,
                shared,
                _backend: backend,
            },
            rx,
        ))
    }

    pub fn set_target(&self, addr: Option<Address>) {
        self.shared.state.lock().unwrap().target = addr;
    }

    pub fn target(&self) -> Option<Address> {
        self.shared.state.lock().unwrap().target
    }

    /// Bluetooth name of a device that subscribed, or its address.
    pub fn device_name(&self, a: Address) -> String {
        let s = self.shared.state.lock().unwrap();
        s.names.get(&a).cloned().unwrap_or_else(|| a.to_string())
    }

    /// Whether the target is an iPad, which scrolls a full step per wheel report.
    pub fn target_is_tablet(&self) -> bool {
        let s = self.shared.state.lock().unwrap();
        s.target.is_some_and(|t| s.tablets.contains(&t))
    }

    /// Devices subscribed to the keyboard report.
    pub fn ready(&self) -> Vec<Address> {
        let s = self.shared.state.lock().unwrap();
        let mut v: Vec<_> = s
            .writers
            .keys()
            .filter(|(_, id)| *id == hid::KEYBOARD)
            .map(|(a, _)| *a)
            .collect();
        v.sort();
        v
    }

    /// Send a report to the current target. Returns false when the target is not connected.
    pub async fn send(&self, id: u8, report: &[u8]) -> bool {
        let (target, writer) = {
            let s = self.shared.state.lock().unwrap();
            let Some(t) = s.target else { return false };
            (t, s.writers.get(&(t, id)).cloned())
        };
        let Some(w) = writer else { return false };
        match w.send(report).await {
            Ok(()) => true,
            Err(e) => {
                tracing::debug!("report {id} to {target}: {e}");
                false
            }
        }
    }
}
