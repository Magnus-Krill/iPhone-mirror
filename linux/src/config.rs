//! TOML config in $XDG_CONFIG_HOME/iphone-mirror/config.toml, or %APPDATA%\iphone-mirror on
//! Windows.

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
    /// Also connect a device's Bluetooth audio when it connects, so it plays through this PC
    /// without mirroring (Linux only).
    pub bluetooth_audio: bool,
    /// Also connect the device's calls, so this PC is its headset: call audio plays here and
    /// this PC's microphone goes to the device (Linux only).
    pub bluetooth_calls: bool,
    /// Let new devices pair while the program runs, without `iphone-mirror pair`. Each pairing
    /// still needs the user's OK in a desktop notification.
    pub always_pairable: bool,
    pub always_on_top: bool,
    /// PC key that releases a captured mouse (winit KeyCode name).
    pub release_key: String,
    /// Pointer speed in capture mode; 1.0 moves one window pixel per PC mouse count.
    pub pointer_gain: f64,
    /// Minimum gap between pointer reports. Faster than the Bluetooth link queues reports
    /// inside BlueZ and the pointer lags; lower it only if motion feels choppy.
    pub report_interval_ms: u64,
    /// PC hotkeys (combo syntax, see README) -> action name.
    pub bindings: BTreeMap<String, String>,
    /// Action name -> combo sent to the device.
    pub shortcuts: BTreeMap<String, String>,
    /// Receiver identity, generated on first start.
    pub device_id: String,
    pub ed25519_seed: String,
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
            name: hostname().unwrap_or_else(|| "PC".into()),
            width: 1920,
            height: 1080,
            fps: 60,
            hevc: true,
            audio: true,
            bluetooth_audio: false,
            bluetooth_calls: false,
            always_pairable: false,
            always_on_top: true,
            release_key: "ControlRight".into(),
            pointer_gain: 1.0,
            report_interval_ms: 8,
            bindings: map(&[
                ("esc", "home"),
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
                // The iPhone has no keyboard shortcut for these; assign the buttons in
                // AssistiveTouch > Devices (see README).
                ("app_switcher", "button:3"),
                ("control_center", "button:4"),
                ("notification_center", "button:5"),
                ("spotlight", "cmd+space"),
                ("lock", "consumer:0x30"),
                ("volume_up", "consumer:0xE9"),
                ("volume_down", "consumer:0xEA"),
                ("play_pause", "consumer:0xCD"),
                ("screenshot", "cmd+shift+3"),
            ]),
            device_id: String::new(),
            ed25519_seed: String::new(),
        }
    }
}

/// The computer's name, as the network knows it.
pub fn hostname() -> Option<String> {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").ok();
    #[cfg(not(windows))]
    let name = std::fs::read_to_string("/etc/hostname").ok();
    name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub fn path() -> PathBuf {
    #[cfg(windows)]
    let base = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default());
    #[cfg(not(windows))]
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
        // New default bindings and shortcuts reach existing configs; saved entries win.
        let defaults = Config::default();
        for (k, v) in defaults.bindings {
            cfg.bindings.entry(k).or_insert(v);
        }
        for (k, v) in defaults.shortcuts {
            cfg.shortcuts.entry(k).or_insert(v);
        }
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
