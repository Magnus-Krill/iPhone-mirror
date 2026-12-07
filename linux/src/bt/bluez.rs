//! BlueZ backend (bluer). One GATT database serves every bonded device; BlueZ opens one
//! notify socket per device (AcquireNotify).

use super::{Address, Shared};
use crate::hid;
use anyhow::{Context, Result};
use bluer::Uuid;
use bluer::adv::{Advertisement, AdvertisementHandle, Type};
use bluer::agent::{Agent, ReqError};
use bluer::gatt::local::{
    Application, ApplicationHandle, Characteristic, CharacteristicControl,
    CharacteristicControlEvent, CharacteristicNotify, CharacteristicNotifyMethod,
    CharacteristicRead, CharacteristicWrite, CharacteristicWriteMethod, Descriptor, DescriptorRead,
    Service, characteristic_control,
};
use futures::StreamExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

pub type Writer = bluer::gatt::CharacteristicWriter;

/// GAP appearance: generic HID.
const APPEARANCE_HID: u16 = 0x03C0;
const BATTERY_SERVICE: u16 = 0x180F;
const BATTERY_LEVEL: u16 = 0x2A19;
/// A2DP source on the device; connecting it makes this PC the device's speaker.
const AUDIO_SOURCE: u16 = 0x110A;

fn uuid(v: u16) -> Uuid {
    Uuid::from_u128(super::uuid16(v))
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

/// Bonds are matched by BlueZ, not by stored addresses, because iOS uses rotating private
/// addresses. Returns the adapter alias and the registrations to keep alive.
pub async fn start(
    shared: Arc<Shared>,
    bluetooth_audio: bool,
) -> Result<(String, Arc<dyn std::any::Any + Send + Sync>)> {
    let pairing = shared.pairing;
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

    let agent = {
        // Outside pairing mode only devices that already bonded may authenticate again.
        let accept = {
            let adapter = adapter.clone();
            move |dev: bluer::Address| {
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
        shared,
        reregister,
        generation: Arc::default(),
        bluetooth_audio,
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
    Ok((name, Arc::new(agent)))
}

/// iOS connects only over LE for HID; audio needs the classic A2DP link, which the PC has
/// to open itself.
async fn connect_audio(adapter: bluer::Adapter, dev: bluer::Address) {
    let Ok(d) = adapter.device(dev) else { return };
    let source = uuid(AUDIO_SOURCE);
    if !d
        .uuids()
        .await
        .ok()
        .flatten()
        .is_some_and(|u| u.contains(&source))
    {
        return;
    }
    match d.connect_profile(&source).await {
        Ok(()) => tracing::info!("{dev}: Bluetooth audio connected"),
        Err(e) => tracing::debug!("{dev}: Bluetooth audio: {e}"),
    }
}

async fn is_bonded(adapter: &bluer::Adapter, dev: bluer::Address) -> bool {
    match adapter.device(dev) {
        Ok(d) => d.is_paired().await.unwrap_or(false),
        Err(_) => false,
    }
}

fn advertisement(name: &str) -> Advertisement {
    Advertisement {
        advertisement_type: Type::Peripheral,
        service_uuids: [uuid(super::HID_SERVICE)].into_iter().collect(),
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
    shared: Arc<Shared>,
    reregister: mpsc::UnboundedSender<()>,
    /// Bumped on every GATT re-registration, so sockets closed by it trigger no new one.
    generation: Arc<AtomicU64>,
    bluetooth_audio: bool,
}

impl Gatt {
    async fn serve(&self) -> Result<ApplicationHandle> {
        let generation = self.generation.load(Ordering::SeqCst);
        let mut reports = Vec::new();
        let mut characteristics = vec![
            Characteristic {
                uuid: uuid(super::HID_INFORMATION),
                read: Some(read_value(super::HID_INFO_VALUE.to_vec(), false)),
                ..Default::default()
            },
            Characteristic {
                uuid: uuid(super::REPORT_MAP),
                read: Some(read_value(hid::REPORT_MAP.to_vec(), true)),
                ..Default::default()
            },
            Characteristic {
                uuid: uuid(super::HID_CONTROL_POINT),
                write: Some(CharacteristicWrite {
                    write: false,
                    ..ignore_writes(true)
                }),
                ..Default::default()
            },
            Characteristic {
                uuid: uuid(super::PROTOCOL_MODE),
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
                uuid: uuid(super::REPORT),
                read: Some(read_value(vec![0; super::report_len(id)], true)),
                notify: Some(CharacteristicNotify {
                    notify: true,
                    method: CharacteristicNotifyMethod::Io,
                    ..Default::default()
                }),
                descriptors: vec![Descriptor {
                    uuid: uuid(super::REPORT_REFERENCE),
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
                    uuid: uuid(super::HID_SERVICE),
                    primary: true,
                    characteristics,
                    ..Default::default()
                },
                Service {
                    uuid: uuid(BATTERY_SERVICE),
                    primary: true,
                    characteristics: vec![Characteristic {
                        uuid: uuid(BATTERY_LEVEL),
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
        while let Some(ev) = control.next().await {
            let CharacteristicControlEvent::Notify(writer) = ev else {
                continue;
            };
            let dev = writer.device_address();
            let addr = Address(dev.0);
            let writer = Arc::new(writer);
            if !self.shared.pairing && !is_bonded(&self.adapter, dev).await {
                tracing::warn!("ignoring HID subscription from unpaired device {addr}");
                continue;
            }
            let (name, class) = match self.adapter.device(dev) {
                Ok(d) => (
                    d.alias().await.unwrap_or_default(),
                    d.class().await.ok().flatten(),
                ),
                Err(_) => (String::new(), None),
            };
            self.shared
                .subscribed(addr, id, writer.clone(), name, class);
            if id == hid::KEYBOARD && self.bluetooth_audio && !self.shared.pairing {
                tokio::spawn(connect_audio(self.adapter.clone(), dev));
            }
            let this = self.clone();
            tokio::spawn(async move {
                let _ = writer.closed().await;
                if this.shared.unsubscribed(addr, id, &writer)
                    && this.generation.load(Ordering::SeqCst) == generation
                {
                    let _ = this.reregister.send(());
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
            self.generation.fetch_add(1, Ordering::SeqCst);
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
