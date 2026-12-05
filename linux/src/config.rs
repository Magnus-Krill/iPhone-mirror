//! TOML config in $XDG_CONFIG_HOME/iphone-mirror/config.toml.

use anyhow::{Context, Result};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Name shown under Screen Mirroring on the device.
    pub name: String,
    /// Display size offered to the device; the larger side limits the stream size.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Advertise H.265 support (AirPlay features bit 42).
    pub hevc: bool,
    pub audio: bool,
    pub always_on_top: bool,
    /// PC key that releases a captured mouse (winit KeyCode name).
    pub release_key: String,
    /// Relative pointer gain in capture mode.
    pub pointer_gain: f64,
    /// Click-to-position uses the absolute HID pointer; false falls back to homing + relative moves.
    pub absolute_pointer: bool,
    /// PC hotkeys (combo syntax, see README) -> action name.
    pub bindings: BTreeMap<String, String>,
    /// Action name -> combo sent to the device.
    pub shortcuts: BTreeMap<String, String>,
    pub devices: Vec<Device>,
    /// Receiver identity, generated on first start.
    pub device_id: String,
    pub ed25519_seed: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Device {
    /// Bluetooth identity address of the bonded device.
    pub address: String,
    /// Bluetooth name; also matched against the AirPlay client name.
    pub name: String,
    /// Per-device pointer gain override for the relative fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer_gain: Option<f64>,
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: std::fs::read_to_string("/etc/hostname")
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| "Linux PC".into()),
            width: 1920,
            height: 1080,
            fps: 60,
            hevc: true,
            audio: true,
            always_on_top: true,
            release_key: "ControlRight".into(),
            pointer_gain: 1.0,
            absolute_pointer: true,
            bindings: map(&[
                ("ctrl+alt+h", "home"),
                ("ctrl+alt+a", "app_switcher"),
                ("ctrl+alt+c", "control_center"),
                ("ctrl+alt+n", "notification_center"),
                ("ctrl+alt+s", "spotlight"),
                ("ctrl+alt+l", "lock"),
                ("ctrl+alt+up", "volume_up"),
                ("ctrl+alt+down", "volume_down"),
                ("ctrl+alt+p", "play_pause"),
                ("ctrl+alt+3", "screenshot"),
                ("ctrl+alt+d", "next_device"),
                ("ctrl+alt+m", "toggle_mode"),
            ]),
            shortcuts: map(&[
                ("home", "consumer:0x223"),
                ("app_switcher", "globe+up"),
                ("control_center", "globe+c"),
                ("notification_center", "globe+n"),
                ("spotlight", "cmd+space"),
                ("lock", "consumer:0x30"),
                ("volume_up", "consumer:0xE9"),
                ("volume_down", "consumer:0xEA"),
                ("play_pause", "consumer:0xCD"),
                ("screenshot", "cmd+shift+3"),
            ]),
            devices: Vec::new(),
            device_id: String::new(),
            ed25519_seed: String::new(),
        }
    }
}

pub fn path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("iphone-mirror").join("config.toml")
}

impl Config {
    pub fn load() -> Result<Self> {
        let p = path();
        let mut cfg: Config = match std::fs::read_to_string(&p) {
            Ok(s) => toml::from_str(&s).with_context(|| format!("parsing {}", p.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        };
        if cfg.device_id.is_empty() || cfg.ed25519_seed.is_empty() {
            let mut rng = rand::rng();
            let mut mac: [u8; 6] = rng.random();
            mac[0] = (mac[0] | 0x02) & 0xFE; // locally administered, unicast
            cfg.device_id = mac
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(":");
            cfg.ed25519_seed = hex(&rng.random::<[u8; 32]>());
            cfg.save()?;
        }
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        let p = path();
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(&p, toml::to_string_pretty(self)?)
            .with_context(|| format!("writing {}", p.display()))
    }

    pub fn seed(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&self.ed25519_seed[i * 2..i * 2 + 2], 16).unwrap_or(0);
        }
        out
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Config {
    pub fn airplay_settings(&self) -> crate::airplay::Settings {
        crate::airplay::Settings {
            name: self.name.clone(),
            device_id: self.device_id.clone(),
            width: self.width,
            height: self.height,
            fps: self.fps,
            hevc: self.hevc,
            audio: self.audio,
        }
    }
}
