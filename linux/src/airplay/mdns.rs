//! Bonjour advertisement of _airplay._tcp and _raop._tcp (mdns-sd, coexists with Avahi).

use anyhow::Result;
use mdns_sd::{ServiceDaemon, ServiceInfo};

pub const MODEL: &str = "AppleTV3,2";
pub const SRCVERS: &str = "220.68";
const FEATURES: u64 = 0x5A7F_FEE6; // legacy pairing on, H.264 mirroring
/// SupportsScreenMultiCodec: lets clients send H.265.
const FEATURE_MULTI_CODEC: u64 = 1 << 42;
pub const PI: &str = "2e388006-13ba-4041-9a67-25dd4a43d536";

pub fn features(hevc: bool) -> u64 {
    if hevc {
        FEATURES | FEATURE_MULTI_CODEC
    } else {
        FEATURES
    }
}

fn features_str(hevc: bool) -> String {
    let f = features(hevc);
    format!("0x{:X},0x{:X}", f & 0xFFFF_FFFF, f >> 32)
}

pub fn airplay_txt(device_id: &str, pk: &str, hevc: bool) -> Vec<(&'static str, String)> {
    vec![
        ("deviceid", device_id.into()),
        ("features", features_str(hevc)),
        ("flags", "0x4".into()),
        ("model", MODEL.into()),
        ("pk", pk.into()),
        ("pi", PI.into()),
        ("srcvers", SRCVERS.into()),
        ("vv", "2".into()),
        ("pw", "false".into()),
    ]
}

pub fn raop_txt(pk: &str, hevc: bool) -> Vec<(&'static str, String)> {
    let mut v: Vec<(&'static str, String)> = [
        ("ch", "2"),
        ("cn", "0,1,2,3"),
        ("da", "true"),
        ("et", "0,3,5"),
        ("vv", "2"),
        ("am", MODEL),
        ("md", "0,1,2"),
        ("rhd", "5.6.0.0"),
        ("pw", "false"),
        ("sf", "0x4"),
        ("sr", "44100"),
        ("ss", "16"),
        ("sv", "false"),
        ("tp", "UDP"),
        ("txtvers", "1"),
        ("vs", SRCVERS),
        ("vn", "65537"),
    ]
    .iter()
    .map(|(k, v)| (*k, v.to_string()))
    .collect();
    v.push(("ft", features_str(hevc)));
    v.push(("pk", pk.into()));
    v
}

/// DNS TXT rdata encoding, used in GET /info "txtAirPlay"/"txtRAOP".
pub fn txt_bytes(txt: &[(&str, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in txt {
        let item = format!("{k}={v}");
        out.push(item.len().min(255) as u8);
        out.extend_from_slice(&item.as_bytes()[..item.len().min(255)]);
    }
    out
}

pub struct Advertiser {
    daemon: ServiceDaemon,
}

impl Advertiser {
    pub fn start(name: &str, device_id: &str, pk: &str, port: u16, hevc: bool) -> Result<Self> {
        let daemon = ServiceDaemon::new()?;
        let host = format!(
            "{}.local.",
            std::fs::read_to_string("/etc/hostname")
                .unwrap_or_default()
                .trim()
        );
        let raop_name = format!("{}@{name}", device_id.replace(':', "").to_uppercase());
        for (ty, instance, txt) in [
            (
                "_airplay._tcp.local.",
                name.to_string(),
                airplay_txt(device_id, pk, hevc),
            ),
            ("_raop._tcp.local.", raop_name, raop_txt(pk, hevc)),
        ] {
            let info =
                ServiceInfo::new(ty, &instance, &host, "", port, &txt[..])?.enable_addr_auto();
            daemon.register(info)?;
        }
        tracing::info!("advertised \"{name}\" on port {port}");
        Ok(Self { daemon })
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_and_txt() {
        assert_eq!(features_str(false), "0x5A7FFEE6,0x0");
        assert_eq!(features_str(true), "0x5A7FFEE6,0x400");
        assert_eq!(
            txt_bytes(&[("a", "b".into()), ("pw", "false".into())]),
            b"\x03a=b\x08pw=false"
        );
    }
}
