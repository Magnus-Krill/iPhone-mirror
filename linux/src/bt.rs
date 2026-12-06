//! BLE HID-over-GATT peripheral served through BlueZ (bluer).
//!
//! One GATT database serves every bonded device. BlueZ opens one notify socket per device
//! (AcquireNotify), so reports go only to the selected target.

use crate::hid;
use anyhow::{Context, Result};
use bluer::adv::{Advertisement, AdvertisementHandle, Type};
use bluer::agent::{Agent, AgentHandle, ReqError};
use bluer::gatt::CharacteristicWriter;
use bluer::gatt::local::{
    Application, ApplicationHandle, Characteristic, CharacteristicControl,
    CharacteristicControlEvent, CharacteristicNotify, CharacteristicNotifyMethod,
    CharacteristicRead, CharacteristicWrite, CharacteristicWriteMethod, Descriptor, DescriptorRead,
    Service, characteristic_control,
};
use bluer::{Address, Uuid};
use futures::StreamExt;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

const fn uuid16(v: u16) -> Uuid {
    Uuid::from_u128(((v as u128) << 96) | 0x0000_0000_0000_1000_8000_0080_5f9b_34fb)
}

const HID_SERVICE: Uuid = uuid16(0x1812);
const BATTERY_SERVICE: Uuid = uuid16(0x180F);
const HID_INFORMATION: Uuid = uuid16(0x2A4A);
const REPORT_MAP: Uuid = uuid16(0x2A4B);
const HID_CONTROL_POINT: Uuid = uuid16(0x2A4C);
const REPORT: Uuid = uuid16(0x2A4D);
const PROTOCOL_MODE: Uuid = uuid16(0x2A4E);
const BATTERY_LEVEL: Uuid = uuid16(0x2A19);
const REPORT_REFERENCE: Uuid = uuid16(0x2908);
/// GAP appearance: generic HID.
const APPEARANCE_HID: u16 = 0x03C0;

#[derive(Debug, Clone)]
pub enum Event {
    /// A device subscribed to the keyboard report: it is connected and ready for input.
    Ready(Address),
    /// The keyboard notify socket of a device closed.
    Gone(Address),
    /// A new device finished pairing (pairing mode only).
    Paired { address: Address, name: String },
}

#[derive(Default)]
struct State {
    writers: HashMap<(Address, u8), Arc<CharacteristicWriter>>,
    target: Option<Address>,
    /// Bluetooth names of the devices that subscribed.
    names: HashMap<Address, String>,
    tablets: HashSet<Address>,
    pairing: bool,
    /// Bumped on every GATT re-registration, so sockets closed by it trigger no new one.
    generation: u64,
}

#[derive(Clone)]
pub struct Hid {
    /// Adapter alias, the name the device lists in its Bluetooth settings.
    pub name: String,
    state: Arc<Mutex<State>>,
    _agent: Arc<AgentHandle>,
}

fn read_value(value: Vec<u8>, encrypt: bool) -> CharacteristicRead {
    CharacteristicRead {
        read: true,
        encrypt_read: encrypt,
        fun: Box::new(move |req| {
            let v = value
                .get(usize::from(req.offset).min(value.len())..)
                .unwrap_or_default()
                .to_vec();
            Box::pin(async move { Ok(v) })
        }),
        ..Default::default()
    }
}

fn ignore_writes(encrypt: bool) -> CharacteristicWrite {
    CharacteristicWrite {
        write: true,
        write_without_response: true,
        encrypt_write: encrypt,
        method: CharacteristicWriteMethod::Fun(Box::new(|_, _| Box::pin(async { Ok(()) }))),
        ..Default::default()
    }
}

impl Hid {
    /// Serve the HID peripheral. Devices bonded in BlueZ get input; in `pairing` mode any
    /// device may bond and is reported through [`Event::Paired`]. Bonds are matched by BlueZ,
    /// not by stored addresses, because iOS uses rotating private addresses.
    pub async fn start(pairing: bool) -> Result<(Hid, mpsc::UnboundedReceiver<Event>)> {
        let session = bluer::Session::new()
            .await
            .context("connecting to BlueZ over D-Bus")?;
        let adapter = session
            .default_adapter()
            .await
            .context("no Bluetooth adapter")?;
        adapter.set_powered(true).await?;
        let name = adapter.alias().await?;
        if pairing {
            adapter.set_pairable(true).await?;
        }
        let state = Arc::new(Mutex::new(State {
            pairing,
            ..Default::default()
        }));
        let (tx, rx) = mpsc::unbounded_channel();

        let agent = {
            // Outside pairing mode only devices that already bonded may authenticate again.
            let accept = {
                let (state, adapter) = (state.clone(), adapter.clone());
                move |dev: Address| {
                    let pairing = state.lock().unwrap().pairing;
                    let adapter = adapter.clone();
                    async move {
                        if pairing || is_bonded(&adapter, dev).await {
                            Ok(())
                        } else {
                            Err(ReqError::Rejected)
                        }
                    }
                }
            };
            let (a1, a2, a3) = (accept.clone(), accept.clone(), accept);
            Agent {
                request_default: true,
                request_confirmation: Some(Box::new(move |req| {
                    let r = a1(req.device);
                    Box::pin(async move {
                        let r = r.await;
                        if r.is_ok() {
                            tracing::info!(
                                "pairing {}: confirm code {:06} on the device",
                                req.device,
                                req.passkey
                            );
                        }
                        r
                    })
                })),
                request_authorization: Some(Box::new(move |req| Box::pin(a2(req.device)))),
                authorize_service: Some(Box::new(move |req| Box::pin(a3(req.device)))),
                ..Default::default()
            }
        };
        let agent = session
            .register_agent(agent)
            .await
            .context("registering pairing agent")?;

        let (reregister, rereg_rx) = mpsc::unbounded_channel();
        let gatt = Gatt {
            adapter: adapter.clone(),
            state: state.clone(),
            events: tx,
            reregister,
        };
        let app = gatt.serve().await?;
        tokio::spawn(gatt.reregister_on_drop(app, rereg_rx));

        let adv = adapter
            .advertise(advertisement(&name))
            .await
            .context("starting LE advertising")?;
        tokio::spawn(readvertise_on_power(adapter.clone(), name.clone(), adv));

        tracing::info!(
            "HID peripheral \"{name}\" up on {} ({})",
            adapter.name(),
            adapter.address().await?
        );
        Ok((
            Hid {
                name,
                state,
                _agent: Arc::new(agent),
            },
            rx,
        ))
    }

    pub fn set_target(&self, addr: Option<Address>) {
        self.state.lock().unwrap().target = addr;
    }

    pub fn target(&self) -> Option<Address> {
        self.state.lock().unwrap().target
    }

    /// Bluetooth name of a device that subscribed, or its address.
    pub fn device_name(&self, a: Address) -> String {
        let s = self.state.lock().unwrap();
        s.names.get(&a).cloned().unwrap_or_else(|| a.to_string())
    }

    /// Whether the target is an iPad, which scrolls a full step per wheel report.
    pub fn target_is_tablet(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.target.is_some_and(|t| s.tablets.contains(&t))
    }

    /// Devices with an open keyboard notify socket.
    pub fn ready(&self) -> Vec<Address> {
        let s = self.state.lock().unwrap();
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
        let writer = {
            let s = self.state.lock().unwrap();
            s.target.and_then(|t| s.writers.get(&(t, id)).cloned())
        };
        let Some(w) = writer else { return false };
        match w.send(report).await {
            Ok(()) => true,
            Err(e) => {
                tracing::debug!("report {id} to {}: {e}", w.device_address());
                false
            }
        }
    }
}

async fn is_bonded(adapter: &bluer::Adapter, dev: Address) -> bool {
    match adapter.device(dev) {
        Ok(d) => d.is_paired().await.unwrap_or(false),
        Err(_) => false,
    }
}

fn report_len(id: u8) -> usize {
    match id {
        hid::KEYBOARD => 8,
        hid::MOUSE => 7,
        hid::ABS_MOUSE => 5,
        _ => 2,
    }
}

fn advertisement(name: &str) -> Advertisement {
    Advertisement {
        advertisement_type: Type::Peripheral,
        service_uuids: [HID_SERVICE].into_iter().collect(),
        appearance: Some(APPEARANCE_HID),
        discoverable: Some(true),
        local_name: Some(name.into()),
        ..Default::default()
    }
}

/// After suspend/resume the adapter powers off and on; advertise again so bonded
/// devices find the PC and reconnect by themselves.
async fn readvertise_on_power(
    adapter: bluer::Adapter,
    name: String,
    mut handle: AdvertisementHandle,
) {
    let Ok(mut events) = adapter.events().await else {
        return;
    };
    while let Some(ev) = events.next().await {
        if let bluer::AdapterEvent::PropertyChanged(bluer::AdapterProperty::Powered(true)) = ev {
            drop(handle);
            match adapter.advertise(advertisement(&name)).await {
                Ok(h) => {
                    tracing::info!("adapter powered on again, advertising restarted");
                    handle = h;
                }
                Err(e) => {
                    tracing::error!("re-advertising failed: {e}");
                    return;
                }
            }
        }
    }
}

/// The GATT database and the tasks that hand out its notify sockets.
#[derive(Clone)]
struct Gatt {
    adapter: bluer::Adapter,
    state: Arc<Mutex<State>>,
    events: mpsc::UnboundedSender<Event>,
    reregister: mpsc::UnboundedSender<()>,
}

impl Gatt {
    async fn serve(&self) -> Result<ApplicationHandle> {
        let generation = self.state.lock().unwrap().generation;
        let mut reports = Vec::new();
        let mut characteristics = vec![
            Characteristic {
                uuid: HID_INFORMATION,
                // bcdHID 1.11, country 0, flags: normally connectable
                read: Some(read_value(vec![0x11, 0x01, 0x00, 0x02], false)),
                ..Default::default()
            },
            Characteristic {
                uuid: REPORT_MAP,
                read: Some(read_value(hid::REPORT_MAP.to_vec(), true)),
                ..Default::default()
            },
            Characteristic {
                uuid: HID_CONTROL_POINT,
                write: Some(CharacteristicWrite {
                    write: false,
                    ..ignore_writes(true)
                }),
                ..Default::default()
            },
            Characteristic {
                uuid: PROTOCOL_MODE,
                read: Some(read_value(vec![0x01], true)),
                write: Some(CharacteristicWrite {
                    write: false,
                    ..ignore_writes(true)
                }),
                ..Default::default()
            },
        ];
        for id in hid::REPORT_IDS {
            let (control, handle) = characteristic_control();
            reports.push((id, control));
            characteristics.push(Characteristic {
                uuid: REPORT,
                read: Some(read_value(vec![0; report_len(id)], true)),
                notify: Some(CharacteristicNotify {
                    notify: true,
                    method: CharacteristicNotifyMethod::Io,
                    ..Default::default()
                }),
                descriptors: vec![Descriptor {
                    uuid: REPORT_REFERENCE,
                    read: Some(DescriptorRead {
                        read: true,
                        encrypt_read: true,
                        fun: Box::new(move |_| Box::pin(async move { Ok(vec![id, 0x01]) })), // input report
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                control_handle: handle,
                ..Default::default()
            });
        }
        let app = Application {
            services: vec![
                Service {
                    uuid: HID_SERVICE,
                    primary: true,
                    characteristics,
                    ..Default::default()
                },
                Service {
                    uuid: BATTERY_SERVICE,
                    primary: true,
                    characteristics: vec![Characteristic {
                        uuid: BATTERY_LEVEL,
                        read: Some(read_value(vec![100], false)),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let app = self
            .adapter
            .serve_gatt_application(app)
            .await
            .context("registering GATT application")?;
        for (id, control) in reports {
            tokio::spawn(self.clone().subscriptions(id, control, generation));
        }
        Ok(app)
    }

    async fn subscriptions(self, id: u8, mut control: CharacteristicControl, generation: u64) {
        let Gatt {
            adapter,
            state,
            events: tx,
            ..
        } = &self;
        while let Some(ev) = control.next().await {
            let CharacteristicControlEvent::Notify(writer) = ev else {
                continue;
            };
            let addr = writer.device_address();
            let writer = Arc::new(writer);
            let pairing = state.lock().unwrap().pairing;
            if !pairing && !is_bonded(adapter, addr).await {
                tracing::warn!("ignoring HID subscription from unpaired device {addr}");
                continue;
            }
            let (name, tablet) = match adapter.device(addr) {
                Ok(d) => {
                    let name = d.alias().await.unwrap_or_default();
                    // iPads report major device class 1 (computer), iPhones 2 (phone); the name
                    // decides only when the class is unknown.
                    let tablet = match d.class().await.ok().flatten() {
                        Some(class) if class != 0 => (class >> 8) & 0x1F == 1,
                        _ => name.contains("iPad"),
                    };
                    (name, tablet)
                }
                Err(_) => (String::new(), false),
            };
            let new = {
                let mut s = state.lock().unwrap();
                s.writers.insert((addr, id), writer.clone());
                if tablet {
                    s.tablets.insert(addr);
                }
                s.names.insert(addr, name.clone()).is_none()
            };
            if new && pairing {
                let _ = tx.send(Event::Paired {
                    address: addr,
                    name,
                });
            }
            tracing::debug!("{addr} subscribed to report {id}");
            if id == hid::KEYBOARD {
                let _ = tx.send(Event::Ready(addr));
            }
            let this = self.clone();
            tokio::spawn(async move {
                let _ = writer.closed().await;
                let mut s = this.state.lock().unwrap();
                if s.writers
                    .get(&(addr, id))
                    .is_some_and(|w| Arc::ptr_eq(w, &writer))
                {
                    s.writers.remove(&(addr, id));
                    if id == hid::KEYBOARD {
                        let _ = this.events.send(Event::Gone(addr));
                        if s.generation == generation {
                            let _ = this.reregister.send(());
                        }
                    }
                }
            });
        }
    }

    /// BlueZ keeps the CCC state of a bonded device across disconnects, so when the device
    /// reconnects and subscribes again nothing reaches the app and input stays dead. Serving a
    /// fresh database gives new handles with clean CCC state; the device notices the changed
    /// database and subscribes again.
    async fn reregister_on_drop(
        self,
        mut app: ApplicationHandle,
        mut rx: mpsc::UnboundedReceiver<()>,
    ) {
        while rx.recv().await.is_some() {
            tokio::time::sleep(Duration::from_millis(200)).await;
            while rx.try_recv().is_ok() {}
            self.state.lock().unwrap().generation += 1;
            drop(app);
            // Unregistering runs in the background; let BlueZ drop the old services first.
            tokio::time::sleep(Duration::from_millis(200)).await;
            app = loop {
                match self.serve().await {
                    Ok(app) => break app,
                    Err(e) => {
                        tracing::error!("re-registering GATT application: {e:#}");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            };
            tracing::info!("GATT database served again so a dropped device can subscribe anew");
        }
    }
}
