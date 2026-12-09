//! AirPlay screen-mirroring receiver: RTSP control connection and session setup.

mod fairplay;
pub mod mdns;
mod pairing;
mod pin;
mod rtsp;
pub mod stream;

use anyhow::{Context, Result, bail};
use ed25519_dalek::SigningKey;
use fairplay::FairPlay;
use pairing::Pairing;
use pin::PinSetup;
use plist::{Dictionary, Value};
use rtsp::{Parse, Request, Response};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::task::AbortHandle;

const PORT: u16 = 7000;

/// What the receiver hands to the media layer and UI.
#[derive(Debug)]
pub enum Media {
    /// A device started a mirroring session.
    Session {
        name: String,
        model: String,
    },
    VideoFormat {
        hevc: bool,
        params: Vec<u8>,
    },
    /// One Annex-B access unit.
    Video(Vec<u8>),
    /// Audio codec type from SETUP: 4 = AAC-LC, 8 = AAC-ELD (mirroring).
    AudioFormat(u64),
    /// One AAC frame.
    Audio(Vec<u8>),
    /// AirPlay volume in dB (-144 = muted, 0 = full).
    Volume(f64),
    Paused,
    Stopped,
}

pub struct Settings {
    pub name: String,
    pub device_id: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub hevc: bool,
    pub audio: bool,
}

struct Shared {
    settings: Settings,
    identity: SigningKey,
    tx: Sender<Media>,
    /// Connection id and stream tasks of the current mirroring session.
    owner: Mutex<Option<(u64, Vec<AbortHandle>)>>,
    /// PIN shown for the latest pair-pin-start, entered on the client.
    pin: Mutex<Option<String>>,
}

/// Run the receiver until the task is dropped. Returns after binding and advertising fails.
pub async fn serve(settings: Settings, seed: [u8; 32], tx: Sender<Media>) -> Result<()> {
    let identity = SigningKey::from_bytes(&seed);
    let listener = match TcpListener::bind(("0.0.0.0", PORT)).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("port {PORT} busy ({e}), using a random port");
            TcpListener::bind(("0.0.0.0", 0)).await?
        }
    };
    let port = listener.local_addr()?.port();
    let pk = config_hex(&identity.verifying_key().to_bytes());
    let _adv = mdns::Advertiser::start(
        &settings.name,
        &settings.device_id,
        &pk,
        port,
        settings.hevc,
    )
    .context("mDNS advertisement")?;
    tracing::info!("RTSP server listening on port {port}");
    let shared = Arc::new(Shared {
        settings,
        identity,
        tx,
        owner: Mutex::new(None),
        pin: Mutex::new(None),
    });
    let ids = AtomicU64::new(1);
    loop {
        let (sock, peer) = listener.accept().await?;
        let id = ids.fetch_add(1, Ordering::Relaxed);
        let shared = shared.clone();
        tokio::spawn(async move {
            tracing::info!("connection {id} from {peer}");
            let mut conn = Conn::new(id, shared, sock.peer_addr().ok());
            if let Err(e) = conn.run(sock).await {
                tracing::debug!("connection {id}: {e:#}");
            }
            conn.cleanup();
            tracing::info!("connection {id} closed");
        });
    }
}

fn config_hex(b: &[u8]) -> String {
    crate::config::hex(b)
}

fn bplist(d: Dictionary) -> Vec<u8> {
    let mut out = Vec::new();
    plist::to_writer_binary(&mut out, &Value::Dictionary(d)).expect("plist to memory");
    out
}

fn int(v: u64) -> Value {
    Value::Integer(v.into())
}

struct Conn {
    id: u64,
    shared: Arc<Shared>,
    peer: Option<std::net::SocketAddr>,
    pairing: Pairing,
    pin_setup: Option<PinSetup>,
    fairplay: FairPlay,
    key: Option<([u8; 16], [u8; 16])>,
    /// Device name and model from the key SETUP, announced once a mirror stream starts.
    client: Option<(String, String)>,
    tasks: Vec<AbortHandle>,
    mirroring: bool,
}

impl Conn {
    fn new(id: u64, shared: Arc<Shared>, peer: Option<std::net::SocketAddr>) -> Self {
        let pairing = Pairing::new(shared.identity.clone());
        Self {
            id,
            shared,
            peer,
            pairing,
            pin_setup: None,
            fairplay: FairPlay::default(),
            key: None,
            client: None,
            tasks: Vec::new(),
            mirroring: false,
        }
    }

    async fn run(&mut self, mut sock: TcpStream) -> Result<()> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let (req, used) = match rtsp::parse(&buf) {
                Parse::Done(r, n) => (r, n),
                Parse::Invalid(why) => bail!("bad request: {why}"),
                Parse::Partial => {
                    let n = sock.read(&mut chunk).await?;
                    if n == 0 {
                        return Ok(());
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    continue;
                }
            };
            buf.drain(..used);
            if req.path == "/feedback" {
                tracing::trace!("{} {}", req.method, req.path);
            } else {
                tracing::info!("{} {} ({} bytes)", req.method, req.path, req.body.len());
            }
            let (resp, close) = match self.dispatch(&req).await {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!("{} {}: {e:#}", req.method, req.path);
                    (Response::status(400), false)
                }
            };
            let server = format!("AirTunes/{}", mdns::SRCVERS);
            sock.write_all(&resp.encode(&req, &server)).await?;
            if close {
                return Ok(());
            }
        }
    }

    async fn dispatch(&mut self, req: &Request) -> Result<(Response, bool)> {
        const BIN: &str = "application/octet-stream";
        let r = match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/info") => self.info(req),
            ("POST", "/pair-setup") => Response::with_body(self.pairing.setup(&req.body)?, BIN),
            ("POST", "/pair-pin-start") => {
                self.show_pin();
                Response::default()
            }
            ("POST", "/pair-setup-pin") => self.pair_setup_pin(&req.body)?,
            ("POST", "/pair-verify") => {
                let eph: [u8; 32] = rand::random();
                Response::with_body(self.pairing.verify(&req.body, eph)?, BIN)
            }
            ("POST", "/fp-setup") => match self.fairplay.handle(&req.body) {
                Ok(b) => Response::with_body(b, BIN),
                Err(e) => {
                    tracing::error!("fp-setup: {e}");
                    Response::status(501)
                }
            },
            ("OPTIONS", _) => Response {
                headers: vec![(
                    "Public",
                    "SETUP, RECORD, FLUSH, TEARDOWN, OPTIONS, GET_PARAMETER, SET_PARAMETER".into(),
                )],
                ..Default::default()
            },
            ("SETUP", _) => self.setup(req).await?,
            ("GET_PARAMETER", _) if req.body.starts_with(b"volume") => {
                Response::with_body(b"volume: 0.000000\r\n".to_vec(), "text/parameters")
            }
            ("RECORD", _) => Response {
                headers: vec![
                    ("Audio-Latency", "11025".into()),
                    ("Audio-Jack-Status", "connected; type=analog".into()),
                ],
                ..Default::default()
            },
            ("TEARDOWN", _) => return Ok(self.teardown(req)),
            ("SET_PARAMETER", _) if req.body.starts_with(b"volume:") => {
                let db = std::str::from_utf8(&req.body[7..])
                    .ok()
                    .and_then(|v| v.trim().parse().ok());
                if let Some(db) = db {
                    let _ = self.shared.tx.send(Media::Volume(db));
                }
                Response::default()
            }
            ("GET_PARAMETER" | "SET_PARAMETER" | "FLUSH", _)
            | ("POST", "/feedback" | "/audioMode") => Response::default(),
            _ => {
                tracing::warn!("unhandled {} {}", req.method, req.path);
                Response::status(404)
            }
        };
        Ok((r, false))
    }

    /// Pick a fresh 4-digit PIN for the client to enter and show it on the PC.
    fn show_pin(&self) {
        let pin = format!("{:04}", rand::random::<u16>() % 10000);
        let peer = self.peer.map_or("?".into(), |p| p.ip().to_string());
        tracing::warn!("AirPlay PIN for {peer}: {pin}");
        // Best effort: the window is not open before mirroring starts.
        #[cfg(target_os = "linux")]
        if let Ok(mut child) = std::process::Command::new("notify-send")
            .args(["-a", "iPhone Mirror", "AirPlay PIN", &pin])
            .spawn()
        {
            std::thread::spawn(move || child.wait());
        }
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{
                MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
            };
            let text = windows::core::HSTRING::from(format!("AirPlay PIN: {pin}"));
            std::thread::spawn(move || {
                // SAFETY: a modal message box without an owner window, on its own thread.
                unsafe {
                    MessageBoxW(
                        None,
                        &text,
                        windows::core::w!("iPhone Mirror"),
                        MB_OK | MB_TOPMOST | MB_SETFOREGROUND,
                    )
                }
            });
        }
        *self.shared.pin.lock().unwrap() = Some(pin);
    }

    fn pair_setup_pin(&mut self, body: &[u8]) -> Result<Response> {
        const PLIST: &str = "application/x-apple-binary-plist";
        let d: Dictionary = plist::from_bytes(body)?;
        let data = |k: &str| d.get(k).and_then(Value::as_data);
        let mut out = Dictionary::new();
        if let (Some("pin"), Some(user)) = (
            d.get("method").and_then(Value::as_string),
            d.get("user").and_then(Value::as_string),
        ) {
            let Some(pin) = self.shared.pin.lock().unwrap().clone() else {
                bail!("pair-setup-pin without pair-pin-start");
            };
            let mut salt: [u8; 16] = rand::random();
            salt[0] |= 1; // keep 16 significant bytes, like the client's big-number encoding
            let setup = PinSetup::start(user, &pin, salt, rand::random());
            out.insert("pk".into(), Value::Data(setup.public()));
            out.insert("salt".into(), Value::Data(setup.salt().to_vec()));
            self.pin_setup = Some(setup);
        } else if let (Some(a), Some(proof), Some(setup)) =
            (data("pk"), data("proof"), self.pin_setup.as_mut())
        {
            match setup.verify(a, proof) {
                Ok(m2) => out.insert("proof".into(), Value::Data(m2.to_vec())),
                Err(e) => {
                    tracing::warn!("PIN pairing: {e}");
                    self.pin_setup = None;
                    return Ok(Response::status(470));
                }
            };
        } else if let (Some(epk), Some(tag), Some(setup)) =
            (data("epk"), data("authTag"), self.pin_setup.take())
        {
            let ours = self.shared.identity.verifying_key().to_bytes();
            let (epk, tag) = setup.confirm(epk, tag, &ours)?;
            out.insert("epk".into(), Value::Data(epk.to_vec()));
            out.insert("authTag".into(), Value::Data(tag.to_vec()));
            *self.shared.pin.lock().unwrap() = None;
            tracing::info!("PIN pairing done");
        } else {
            bail!("unexpected pair-setup-pin request");
        }
        Ok(Response::with_body(bplist(out), PLIST))
    }

    fn info(&self, req: &Request) -> Response {
        let s = &self.shared.settings;
        let pk = self.shared.identity.verifying_key().to_bytes();
        let pk_hex = config_hex(&pk);
        let mut d = Dictionary::new();
        if let Ok(q) = plist::from_bytes::<Dictionary>(&req.body)
            && let Some(Value::Array(q)) = q.get("qualifier")
        {
            for v in q {
                match v.as_string() {
                    Some("txtAirPlay") => d.insert(
                        "txtAirPlay".into(),
                        Value::Data(mdns::txt_bytes(&mdns::airplay_txt(
                            &s.device_id,
                            &pk_hex,
                            s.hevc,
                        ))),
                    ),
                    Some("txtRAOP") => d.insert(
                        "txtRAOP".into(),
                        Value::Data(mdns::txt_bytes(&mdns::raop_txt(&pk_hex, s.hevc))),
                    ),
                    _ => None,
                };
            }
            return Response::with_body(bplist(d), "application/x-apple-binary-plist");
        }
        let mut display = Dictionary::new();
        for (k, v) in [
            (
                "uuid",
                Value::String("e0ff8a27-6738-3d56-8a16-cc53aacee925".into()),
            ),
            ("widthPhysical", int(0)),
            ("heightPhysical", int(0)),
            ("width", int(s.width.into())),
            ("height", int(s.height.into())),
            ("widthPixels", int(s.width.into())),
            ("heightPixels", int(s.height.into())),
            ("rotation", Value::Boolean(false)),
            ("refreshRate", Value::Real(1.0 / f64::from(s.fps))),
            ("maxFPS", int(s.fps.into())),
            ("overscanned", Value::Boolean(false)),
            ("features", int(14)),
        ] {
            display.insert(k.into(), v);
        }
        let latency = |t: u64| {
            let mut l = Dictionary::new();
            l.insert("type".into(), int(t));
            l.insert("audioType".into(), Value::String("default".into()));
            l.insert("inputLatencyMicros".into(), int(0));
            l.insert("outputLatencyMicros".into(), Value::Boolean(false));
            Value::Dictionary(l)
        };
        let format = |t: u64| {
            let mut f = Dictionary::new();
            f.insert("type".into(), int(t));
            f.insert("audioInputFormats".into(), int(0x3FF_FFFC));
            f.insert("audioOutputFormats".into(), int(0x3FF_FFFC));
            Value::Dictionary(f)
        };
        for (k, v) in [
            ("deviceID", Value::String(s.device_id.clone())),
            ("macAddress", Value::String(s.device_id.clone())),
            ("pk", Value::Data(pk.to_vec())),
            ("features", int(mdns::features(s.hevc))),
            ("name", Value::String(s.name.clone())),
            ("pi", Value::String(mdns::PI.into())),
            ("vv", int(2)),
            ("statusFlags", int(68)),
            ("keepAliveLowPower", Value::Boolean(true)),
            ("keepAliveSendStatsAsBody", Value::Boolean(true)),
            ("sourceVersion", Value::String(mdns::SRCVERS.into())),
            ("model", Value::String(mdns::MODEL.into())),
            ("initialVolume", Value::Real(0.0)),
            (
                "audioLatencies",
                Value::Array(vec![latency(100), latency(101)]),
            ),
            ("audioFormats", Value::Array(vec![format(100), format(101)])),
            ("displays", Value::Array(vec![Value::Dictionary(display)])),
        ] {
            d.insert(k.into(), v);
        }
        Response::with_body(bplist(d), "application/x-apple-binary-plist")
    }

    async fn setup(&mut self, req: &Request) -> Result<Response> {
        let p: Dictionary = if req.body.is_empty() {
            Dictionary::new()
        } else {
            plist::from_bytes(&req.body)?
        };
        let mut out = Dictionary::new();
        if let (Some(ekey), Some(eiv)) = (
            p.get("ekey").and_then(Value::as_data),
            p.get("eiv").and_then(Value::as_data),
        ) {
            let text = |k: &str| {
                p.get(k)
                    .and_then(Value::as_string)
                    .unwrap_or_default()
                    .to_string()
            };
            tracing::info!(
                "SETUP from {} ({}, iOS {})",
                text("name"),
                text("model"),
                text("osVersion")
            );
            let mut key = self.fairplay.decrypt(ekey)?;
            if let Some(secret) = self.pairing.ecdh_secret {
                key = pairing::sha512_16(&[&key, &secret]);
            }
            self.key = Some((key, eiv.try_into().context("eiv must be 16 bytes")?));
            // Audio-only AirPlay sets up a session too; the window opens with the mirror stream.
            self.client = Some((text("name"), text("model")));
            let timing = UdpSocket::bind(("0.0.0.0", 0)).await?;
            out.insert("timingPort".into(), int(timing.local_addr()?.port().into()));
            out.insert("eventPort".into(), int(0));
            let remote_port = p
                .get("timingPort")
                .and_then(Value::as_unsigned_integer)
                .unwrap_or(0) as u16;
            if let (Some(peer), true) = (self.peer, remote_port != 0) {
                let peer = std::net::SocketAddr::new(peer.ip(), remote_port);
                self.tasks
                    .push(tokio::spawn(stream::timing(timing, peer)).abort_handle());
            }
        }
        if let Some(Value::Array(streams)) = p.get("streams") {
            let Some((key, iv)) = self.key else {
                bail!("stream SETUP before key exchange")
            };
            let mut res = Vec::new();
            for s in streams {
                let Some(s) = s.as_dictionary() else { continue };
                let ty = s
                    .get("type")
                    .and_then(Value::as_unsigned_integer)
                    .unwrap_or(0);
                let mut r = Dictionary::new();
                tracing::debug!("stream SETUP {s:?}");
                r.insert("type".into(), int(ty));
                match ty {
                    110 => {
                        let id = match s.get("streamConnectionID") {
                            Some(Value::Integer(i)) => i
                                .as_unsigned()
                                .or(i.as_signed().map(|v| v as u64))
                                .unwrap_or(0),
                            _ => 0,
                        };
                        let listener = TcpListener::bind(("0.0.0.0", 0)).await?;
                        r.insert("dataPort".into(), int(listener.local_addr()?.port().into()));
                        let task =
                            tokio::spawn(stream::mirror(listener, key, id, self.shared.tx.clone()))
                                .abort_handle();
                        self.claim_mirror(task);
                        if let Some((name, model)) = self.client.clone() {
                            let _ = self.shared.tx.send(Media::Session { name, model });
                        }
                    }
                    96 if self.shared.settings.audio => {
                        let ct = s
                            .get("ct")
                            .and_then(Value::as_unsigned_integer)
                            .unwrap_or(8);
                        let _ = self.shared.tx.send(Media::AudioFormat(ct));
                        let data = UdpSocket::bind(("0.0.0.0", 0)).await?;
                        let control = UdpSocket::bind(("0.0.0.0", 0)).await?;
                        r.insert("dataPort".into(), int(data.local_addr()?.port().into()));
                        r.insert(
                            "controlPort".into(),
                            int(control.local_addr()?.port().into()),
                        );
                        self.tasks.push(
                            tokio::spawn(stream::audio(
                                data,
                                control,
                                key,
                                iv,
                                self.shared.tx.clone(),
                            ))
                            .abort_handle(),
                        );
                    }
                    96 => {
                        r.insert("dataPort".into(), int(0));
                        r.insert("controlPort".into(), int(0));
                    }
                    _ => tracing::warn!("unknown stream type {ty}"),
                }
                res.push(Value::Dictionary(r));
            }
            out.insert("streams".into(), Value::Array(res));
        }
        Ok(Response::with_body(
            bplist(out),
            "application/x-apple-binary-plist",
        ))
    }

    /// The newest mirroring session wins; an older one is cut off.
    fn claim_mirror(&mut self, task: AbortHandle) {
        let mut owner = self.shared.owner.lock().unwrap();
        if let Some((old, tasks)) = owner.take()
            && old != self.id
        {
            tasks.iter().for_each(AbortHandle::abort);
        }
        let entry = owner.get_or_insert_with(|| (self.id, Vec::new()));
        entry.1.push(task);
        self.mirroring = true;
    }

    /// iOS 27 sends only a typeless TEARDOWN when mirroring stops, so that ends everything.
    fn teardown(&mut self, req: &Request) -> (Response, bool) {
        let types: Vec<u64> = plist::from_bytes::<Dictionary>(&req.body)
            .ok()
            .and_then(|d| d.get("streams").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|s| s.as_dictionary()?.get("type")?.as_unsigned_integer())
            .collect();
        let resp = Response {
            headers: vec![("Connection", "close".into())],
            ..Default::default()
        };
        if types.is_empty() {
            self.cleanup();
            return (resp, true);
        }
        if types.contains(&110) {
            self.stop_mirror();
        }
        (resp, false)
    }

    fn stop_mirror(&mut self) {
        let mut owner = self.shared.owner.lock().unwrap();
        if owner.as_ref().is_some_and(|(id, _)| *id == self.id) {
            let (_, tasks) = owner.take().unwrap();
            tasks.iter().for_each(AbortHandle::abort);
            let _ = self.shared.tx.send(Media::Stopped);
        }
        self.mirroring = false;
    }

    fn cleanup(&mut self) {
        self.tasks.drain(..).for_each(|t| t.abort());
        if self.mirroring {
            self.stop_mirror();
        }
    }
}
