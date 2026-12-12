//! WinRT backend (Windows 10 2004 or later). Windows serves the GATT database through
//! `GattServiceProvider` and pairs by itself: the encrypted characteristics make a device
//! bond on first use. The Bluetooth adapter must support the LE peripheral role.

use super::{Address, Shared};
use crate::hid;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicProperties, GattLocalCharacteristic, GattLocalCharacteristicParameters,
    GattLocalDescriptorParameters, GattLocalService, GattProtectionLevel, GattServiceProvider,
    GattServiceProviderAdvertisingParameters, GattSubscribedClient,
};
use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothError, BluetoothLEDevice};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataWriter, IBuffer};
use windows::core::{GUID, IInspectable, Ref};

/// One device's subscription to one report characteristic.
pub struct Writer {
    characteristic: GattLocalCharacteristic,
    client: GattSubscribedClient,
}

impl Writer {
    /// Queue a notification. It is not awaited: completion takes a connection interval, and
    /// waiting would cap input at one report per interval.
    pub async fn send(&self, report: &[u8]) -> windows::core::Result<()> {
        self.characteristic
            .NotifyValueForSubscribedClientAsync(&buffer(report)?, &self.client)
            .map(drop)
    }
}

fn buffer(bytes: &[u8]) -> windows::core::Result<IBuffer> {
    let w = DataWriter::new()?;
    w.WriteBytes(bytes)?;
    w.DetachBuffer()
}

fn guid(v: u16) -> GUID {
    GUID::from_u128(super::uuid16(v))
}

/// The registrations Windows serves only while they are referenced.
struct Registration {
    _provider: GattServiceProvider,
    _reports: Vec<GattLocalCharacteristic>,
}

/// Bluetooth audio and calls are not supported on Windows yet.
pub async fn start(
    shared: Arc<Shared>,
    _bluetooth_audio: bool,
    _bluetooth_calls: bool,
) -> Result<(String, Arc<dyn std::any::Any + Send + Sync>)> {
    let created = GattServiceProvider::CreateAsync(guid(super::HID_SERVICE))?.join()?;
    if created.Error()? != BluetoothError::Success {
        bail!(
            "creating the HID GATT service failed ({:?}); the Bluetooth adapter needs LE peripheral support",
            created.Error()?
        );
    }
    let provider = created.ServiceProvider()?;
    let service = provider.Service()?;

    let read = GattCharacteristicProperties::Read;
    let write = GattCharacteristicProperties::WriteWithoutResponse;
    let encrypted = GattProtectionLevel::EncryptionRequired;
    add(
        &service,
        super::HID_INFORMATION,
        read,
        GattProtectionLevel::Plain,
        &super::HID_INFO_VALUE,
    )?;
    add(
        &service,
        super::REPORT_MAP,
        read,
        encrypted,
        hid::REPORT_MAP,
    )?;
    add(&service, super::HID_CONTROL_POINT, write, encrypted, &[])?;
    add(
        &service,
        super::PROTOCOL_MODE,
        read | write,
        encrypted,
        &[0x01],
    )?;

    let mut reports = Vec::new();
    for id in hid::REPORT_IDS {
        let c = add(
            &service,
            super::REPORT,
            read | GattCharacteristicProperties::Notify,
            encrypted,
            &vec![0; super::report_len(id)],
        )?;
        let p = GattLocalDescriptorParameters::new()?;
        p.SetReadProtectionLevel(encrypted)?;
        p.SetStaticValue(&buffer(&[id, 0x01])?)?; // input report
        c.CreateDescriptorAsync(guid(super::REPORT_REFERENCE), &p)?
            .join()?
            .Descriptor()
            .context("creating the report reference")?;
        let clients = Mutex::new(HashMap::new());
        let shared = shared.clone();
        c.SubscribedClientsChanged(&TypedEventHandler::new(
            move |sender: Ref<GattLocalCharacteristic>, _: Ref<IInspectable>| {
                if let Ok(c) = sender.ok()
                    && let Err(e) = clients_changed(&shared, id, c, &clients)
                {
                    tracing::warn!("report {id} subscriptions: {e:#}");
                }
                Ok(())
            },
        ))?;
        reports.push(c);
    }

    let adv = GattServiceProviderAdvertisingParameters::new()?;
    adv.SetIsConnectable(true)?;
    adv.SetIsDiscoverable(true)?;
    provider
        .StartAdvertisingWithParameters(&adv)
        .context("starting LE advertising")?;

    let name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".into());
    tracing::info!("HID peripheral \"{name}\" up");
    Ok((
        name,
        Arc::new(Registration {
            _provider: provider,
            _reports: reports,
        }),
    ))
}

fn add(
    service: &GattLocalService,
    uuid: u16,
    properties: GattCharacteristicProperties,
    protection: GattProtectionLevel,
    value: &[u8],
) -> Result<GattLocalCharacteristic> {
    let p = GattLocalCharacteristicParameters::new()?;
    p.SetCharacteristicProperties(properties)?;
    p.SetReadProtectionLevel(protection)?;
    p.SetWriteProtectionLevel(protection)?;
    if !value.is_empty() {
        p.SetStaticValue(&buffer(value)?)?;
    }
    let r = service.CreateCharacteristicAsync(guid(uuid), &p)?.join()?;
    r.Characteristic()
        .with_context(|| format!("creating characteristic {uuid:04X} ({:?})", r.Error()))
}

/// Diff the subscribed clients against the known ones, keyed by device id.
fn clients_changed(
    shared: &Shared,
    id: u8,
    characteristic: &GattLocalCharacteristic,
    known: &Mutex<HashMap<String, (Address, Arc<Writer>)>>,
) -> Result<()> {
    let mut now = HashMap::new();
    for client in characteristic.SubscribedClients()? {
        let device = client.Session()?.DeviceId()?.Id()?.to_string();
        now.insert(device, client);
    }
    let mut known = known.lock().unwrap();
    known.retain(|device, (addr, writer)| {
        let keep = now.contains_key(device);
        if !keep {
            shared.unsubscribed(*addr, id, writer);
        }
        keep
    });
    for (device, client) in now {
        if known.contains_key(&device) {
            continue;
        }
        let le = BluetoothLEDevice::FromIdAsync(&device.clone().into())?.join()?;
        let raw = le.BluetoothAddress()?;
        let addr = Address(raw.to_be_bytes()[2..].try_into().unwrap());
        if !shared.pairing && !le.DeviceInformation()?.Pairing()?.IsPaired()? {
            tracing::warn!("ignoring HID subscription from unpaired device {addr}");
            continue;
        }
        // The class of device lives on the classic side of the dual-mode device, if any.
        let class = BluetoothDevice::FromBluetoothAddressAsync(raw)
            .and_then(|op| op.join())
            .and_then(|d| d.ClassOfDevice())
            .and_then(|c| c.RawValue())
            .ok();
        let writer = Arc::new(Writer {
            characteristic: characteristic.clone(),
            client,
        });
        shared.subscribed(addr, id, writer.clone(), le.Name()?.to_string(), class);
        known.insert(device, (addr, writer));
    }
    Ok(())
}
