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
/// Profiles on the device that make this PC its speaker (A2DP source) and its call headset
/// (hands-free gateway), with the name used in logs.
const MUSIC: (u16, &str) = (0x110A, "audio");
const CALLS: (u16, &str) = (0x111F, "calls");
/// Classic profiles to connect when a bonded device is ready; empty when off.
type Audio = Arc<[(u16, &'static str)]>;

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
    bluetooth_calls: bool,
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
        make_discoverable(&adapter).await;
    }

    let agent = {
        // Outside pairing mode only devices that already bonded may authenticate again.
        let allowed = {
            let adapter = adapter.clone();
            move |dev: bluer::Address| {
                let adapter = adapter.clone();
                async move { pairing || is_bonded(&adapter, dev).await }
            }
        };
        // Every pairing needs the user's OK on the PC, like on the device.
        let ask = {
            let (adapter, allowed) = (adapter.clone(), allowed.clone());
            move |dev: bluer::Address, passkey: Option<u32>| {
                let (adapter, allowed) = (adapter.clone(), allowed.clone());
                async move {
                    if !allowed(dev).await {
                        return Err(ReqError::Rejected);
                    }
                    let name = match adapter.device(dev) {
                        Ok(d) => d.alias().await.unwrap_or_else(|_| dev.to_string()),
                        Err(_) => dev.to_string(),
                    };
                    if confirm_pairing(name, passkey).await {
                        Ok(())
                    } else {
                        Err(ReqError::Rejected)
                    }
                }
            }
        };
        let ask2 = ask.clone();
        Agent {
            request_default: true,
            request_confirmation: Some(Box::new(move |req| {
                Box::pin(ask(req.device, Some(req.passkey)))
            })),
            request_authorization: Some(Box::new(move |req| Box::pin(ask2(req.device, None)))),
            authorize_service: Some(Box::new(move |req| {
                let allowed = allowed(req.device);
                Box::pin(async move {
                    if allowed.await {
                        Ok(())
                    } else {
                        Err(ReqError::Rejected)
                    }
                })
            })),
            ..Default::default()
        }
    };
    let agent = session
        .register_agent(agent)
        .await
        .context("registering pairing agent")?;
    tokio::spawn(exit_when_bluez_restarts(adapter.clone()));

    let audio: Audio = [(bluetooth_audio, MUSIC), (bluetooth_calls, CALLS)]
        .into_iter()
        .filter_map(|(on, p)| on.then_some(p))
        .collect();
    let (reregister, rereg_rx) = mpsc::unbounded_channel();
    let gatt = Gatt {
        adapter: adapter.clone(),
        shared,
        reregister,
        generation: Arc::default(),
        audio: audio.clone(),
    };
    let app = gatt.serve().await?;
    tokio::spawn(gatt.reregister_on_drop(app, rereg_rx));

    let adv = adapter
        .advertise(advertisement(&name))
        .await
        .context("starting LE advertising")?;
    tokio::spawn(readvertise_on_power(
        adapter.clone(),
        name.clone(),
        adv,
        pairing,
    ));
    if !audio.is_empty() {
        tokio::spawn(audio_follows_connections(adapter.clone(), audio));
    }

    tracing::info!(
        "HID peripheral \"{name}\" up on {} ({})",
        adapter.name(),
        adapter.address().await?
    );
    Ok((name, Arc::new(agent)))
}

/// A bonded device can come back over LE without subscribing to the HID reports, so audio
/// also follows each device's connection itself.
async fn audio_follows_connections(adapter: bluer::Adapter, audio: Audio) {
    let Ok(mut events) = adapter.events().await else {
        return;
    };
    let mut watched = std::collections::HashSet::new();
    let watch = |watched: &mut std::collections::HashSet<_>, addr| {
        if watched.insert(addr) {
            tokio::spawn(audio_follows_connection(
                adapter.clone(),
                addr,
                audio.clone(),
            ));
        }
    };
    for addr in adapter.device_addresses().await.unwrap_or_default() {
        watch(&mut watched, addr);
    }
    while let Some(ev) = events.next().await {
        match ev {
            bluer::AdapterEvent::DeviceAdded(addr) => watch(&mut watched, addr),
            bluer::AdapterEvent::DeviceRemoved(addr) => {
                watched.remove(&addr);
            }
            _ => {}
        }
    }
}

async fn audio_follows_connection(adapter: bluer::Adapter, addr: bluer::Address, audio: Audio) {
    let Ok(d) = adapter.device(addr) else { return };
    let Ok(mut events) = d.events().await else {
        return;
    };
    while let Some(bluer::DeviceEvent::PropertyChanged(p)) = events.next().await {
        if matches!(p, bluer::DeviceProperty::Connected(true)) && is_bonded(&adapter, addr).await {
            connect_audio(adapter.clone(), addr, audio.clone()).await;
        }
    }
}

/// Devices with an audio connect in flight. A connect and its subscription both trigger one,
/// and parallel attempts can wedge the device's Bluetooth until it is switched off.
static CONNECTING_AUDIO: std::sync::Mutex<std::collections::BTreeSet<bluer::Address>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

async fn connect_audio(adapter: bluer::Adapter, dev: bluer::Address, audio: Audio) {
    if !CONNECTING_AUDIO.lock().unwrap().insert(dev) {
        return;
    }
    if let Ok(d) = adapter.device(dev) {
        let offered = d.uuids().await.ok().flatten().unwrap_or_default();
        for &(profile, what) in audio.iter() {
            if offered.contains(&uuid(profile)) {
                connect_profile(&d, uuid(profile), what).await;
            }
        }
    }
    CONNECTING_AUDIO.lock().unwrap().remove(&dev);
}

/// iOS connects only over LE for HID; audio needs classic links, which the PC has to open
/// itself.
async fn connect_profile(d: &bluer::Device, profile: Uuid, what: &str) {
    let dev = d.address();
    // Right after an LE connect the device often refuses the classic link or opens it itself,
    // so BlueZ answers busy or unknown for a while; keep trying as long as it stays connected.
    for _ in 0..24 {
        match d.connect_profile(&profile).await {
            Ok(()) => {
                tracing::info!("{dev}: Bluetooth {what} connected");
                return;
            }
            Err(e) if e.kind == bluer::ErrorKind::AlreadyConnected => return,
            Err(e) => tracing::debug!("{dev}: Bluetooth {what}: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        if !d.is_connected().await.unwrap_or(false) {
            return;
        }
    }
    tracing::warn!("{dev}: Bluetooth {what} did not connect");
}

/// Ask on the desktop whether `name` may pair. Without a notification server (no desktop
/// session) the answer is no.
async fn confirm_pairing(name: String, passkey: Option<u32>) -> bool {
    let body = match passkey {
        Some(p) => format!("{name} wants to pair. Accept only if it shows the code {p:06}."),
        None => format!("{name} wants to pair."),
    };
    tracing::info!("pairing request: {body}");
    let out = tokio::task::spawn_blocking(move || {
        std::process::Command::new("notify-send")
            .args(["-a", "iPhone Mirror", "-u", "critical", "-t", "30000"])
            .args(["-A", "pair=Pair", "-A", "reject=Reject"])
            .args(["Bluetooth pairing", &body])
            .output()
    })
    .await;
    let accepted = matches!(&out, Ok(Ok(o)) if o.stdout.trim_ascii() == b"pair");
    if !accepted {
        tracing::warn!("pairing with {name} rejected");
    }
    accepted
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
/// Also visible to classic Bluetooth, so a device pairs over both transports at once. Only
/// a classic pairing makes BlueZ read the device's audio services; an LE pairing alone
/// leaves Bluetooth audio unavailable.
async fn make_discoverable(adapter: &bluer::Adapter) {
    if let Err(e) = async {
        adapter.set_discoverable_timeout(0).await?;
        adapter.set_discoverable(true).await
    }
    .await
    {
        tracing::warn!("making the adapter discoverable failed: {e}");
    }
}

/// A restarted bluetoothd forgets the advertisement, GATT app and agent, so the device can no
/// longer find this PC. bluer gets no signals from the new daemon, so poll for the lost
/// advertisement and exit with an error so systemd starts the program again.
async fn exit_when_bluez_restarts(adapter: bluer::Adapter) {
    let mut lost = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let powered = adapter.is_powered().await.unwrap_or(false);
        let ads = adapter.active_advertising_instances().await.unwrap_or(1);
        // Twice in a row, so a power-on has time to advertise again.
        lost = if powered && ads == 0 { lost + 1 } else { 0 };
        if lost == 2 {
            tracing::error!(
                "BlueZ lost the advertisement, exiting so the Bluetooth setup starts over"
            );
            std::process::exit(1);
        }
    }
}

async fn readvertise_on_power(
    adapter: bluer::Adapter,
    name: String,
    mut handle: AdvertisementHandle,
    pairing: bool,
) {
    let Ok(mut events) = adapter.events().await else {
        return;
    };
    while let Some(ev) = events.next().await {
        if let bluer::AdapterEvent::PropertyChanged(bluer::AdapterProperty::Powered(true)) = ev {
            if pairing {
                make_discoverable(&adapter).await;
            }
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
    audio: Audio,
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
            // Pairing through this agent leaves the device untrusted, so its audio and other
            // classic profiles would each need authorization.
            if let Ok(d) = self.adapter.device(dev)
                && is_bonded(&self.adapter, dev).await
                && !d.is_trusted().await.unwrap_or(true)
            {
                let _ = d.set_trusted(true).await;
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
            if id == hid::KEYBOARD && !self.audio.is_empty() {
                tokio::spawn(connect_audio(self.adapter.clone(), dev, self.audio.clone()));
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
