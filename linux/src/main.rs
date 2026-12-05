//! iphone-mirror: AirPlay mirroring receiver with Bluetooth HID control.

mod airplay;
mod bt;
mod config;
mod control;
mod hid;
mod keymap;
mod media;
mod render;
mod ui;

use anyhow::{Result, bail};
use bluer::Address;
use config::Config;
use control::Control;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, BufReader};

const USAGE: &str = "usage: iphone-mirror [run|pair|hid|dump <dir>|help]
  run    mirror window with Bluetooth control (default)
  pair   make the PC visible as a Bluetooth keyboard+mouse and save devices that pair
  hid    interactive HID test console for paired devices
  dump   receive a mirroring session and write the raw video stream to <dir>";

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,wgpu=warn,naga=warn".into()),
        )
        .init();
    let cmd = std::env::args().nth(1).unwrap_or_else(|| "run".into());
    let rt = tokio::runtime::Runtime::new()?;
    match cmd.as_str() {
        "run" => run(rt),
        "pair" => rt.block_on(pair()),
        "hid" => rt.block_on(hid_console()),
        "dump" => rt.block_on(dump(
            std::env::args().nth(2).unwrap_or_else(|| ".".into()).into(),
        )),
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => bail!("unknown command {other:?}\n{USAGE}"),
    }
}

fn device_addresses(cfg: &Config) -> Vec<Address> {
    cfg.devices
        .iter()
        .filter_map(|d| d.address.parse().ok())
        .collect()
}

async fn pair() -> Result<()> {
    let mut cfg = Config::load()?;
    let (_hid, mut events) = bt::Hid::start(device_addresses(&cfg), true).await?;
    println!(
        "Advertising as \"iPhone Mirror\". On the device open Settings > Bluetooth and tap it."
    );
    println!("Press Ctrl+C when done.");
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            ev = events.recv() => match ev {
                Some(bt::Event::Paired { address, name }) => {
                    let address = address.to_string();
                    if !cfg.devices.iter().any(|d| d.address == address) {
                        println!("paired {name} ({address}), saved to {}", config::path().display());
                        cfg.devices.push(config::Device { address, name, pointer_gain: None });
                        cfg.save()?;
                    }
                }
                Some(ev) => tracing::info!("{ev:?}"),
                None => break,
            }
        }
    }
    Ok(())
}

async fn hid_console() -> Result<()> {
    let cfg = Config::load()?;
    if cfg.devices.is_empty() {
        bail!(
            "no paired devices in {}; run `iphone-mirror pair` first",
            config::path().display()
        );
    }
    let (hid, mut events) = bt::Hid::start(device_addresses(&cfg), false).await?;
    let ctl = Control::new(hid.clone());
    println!(
        "commands: devices | target <n> | move <dx> <dy> | abs <x> <y> | click [left|right] | absclick <x> <y> \
         | home <x> <y> <gain> | scroll <n> | pan <n> | type <text> | combo <spec> | action <name> | bench <n> | quit"
    );
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    loop {
        let line = tokio::select! {
            ev = events.recv() => {
                if let Some(bt::Event::Ready(a)) = &ev && hid.target().is_none() {
                    hid.set_target(Some(*a));
                }
                println!("{ev:?} (target {:?})", hid.target());
                continue;
            }
            l = lines.next_line() => match l? { Some(l) => l, None => break },
        };
        let mut it = line.split_whitespace();
        let cmd = it.next().unwrap_or_default();
        let args: Vec<&str> = it.collect();
        let num = |i: usize| {
            args.get(i)
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        let rest = line.split_once(' ').map(|(_, r)| r).unwrap_or_default();
        let ok = match cmd {
            "devices" => {
                for (i, d) in cfg.devices.iter().enumerate() {
                    let up = d
                        .address
                        .parse()
                        .is_ok_and(|a: Address| hid.ready().contains(&a));
                    println!(
                        "{i}: {} {} {}",
                        d.name,
                        d.address,
                        if up { "connected" } else { "-" }
                    );
                }
                true
            }
            "target" => {
                let a = cfg
                    .devices
                    .get(num(0) as usize)
                    .and_then(|d| d.address.parse().ok());
                hid.set_target(a);
                a.is_some()
            }
            "move" => ctl.mouse(num(0) as i32, num(1) as i32, 0, 0).await,
            "scroll" => ctl.mouse(0, 0, num(0) as i32, 0).await,
            "pan" => ctl.mouse(0, 0, 0, num(0) as i32).await,
            "click" => {
                ctl.click(control::button_mask(
                    args.first().copied().unwrap_or("left"),
                ))
                .await
            }
            "abs" => ctl.abs_move(num(0), num(1)).await,
            "absclick" => ctl.abs_click(num(0), num(1), hid::button::LEFT).await,
            "home" => ctl.home_and_move(num(0), num(1), num(2)).await,
            "type" => {
                let skipped = ctl.type_text(rest).await;
                if !skipped.is_empty() {
                    println!("no German key for: {skipped}");
                }
                true
            }
            "combo" => match keymap::parse_combo(rest) {
                Ok(c) => ctl.combo(&c).await,
                Err(e) => {
                    println!("{e}");
                    false
                }
            },
            "action" => match cfg.shortcuts.get(rest).map(|s| keymap::parse_combo(s)) {
                Some(Ok(c)) => ctl.combo(&c).await,
                _ => {
                    println!(
                        "unknown action; known: {:?}",
                        cfg.shortcuts.keys().collect::<Vec<_>>()
                    );
                    false
                }
            },
            "bench" => {
                // Time from "event" to the report being written to BlueZ's notify socket.
                let n = (num(0) as usize).max(1);
                let mut times = Vec::with_capacity(n);
                for i in 0..n {
                    let t = Instant::now();
                    ctl.mouse(if i % 2 == 0 { 1 } else { -1 }, 0, 0, 0).await;
                    times.push(t.elapsed().as_secs_f64() * 1000.0);
                    tokio::time::sleep(std::time::Duration::from_millis(8)).await;
                }
                times.sort_by(f64::total_cmp);
                println!(
                    "send latency ms: median {:.3}, p95 {:.3}, max {:.3}",
                    times[n / 2],
                    times[n * 95 / 100],
                    times[n - 1]
                );
                true
            }
            "quit" | "exit" => break,
            "" => continue,
            _ => {
                println!("unknown command");
                continue;
            }
        };
        if !ok {
            println!("not sent (target not connected?)");
        }
    }
    ctl.release_all().await;
    Ok(())
}

/// Receive mirroring sessions and write each video stream to <dir> for checking with ffplay.
async fn dump(dir: std::path::PathBuf) -> Result<()> {
    use airplay::Media;
    use std::io::Write;
    let cfg = Config::load()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut file, mut frames, mut audio) = (None::<std::fs::File>, 0u64, 0u64);
        for m in rx {
            match m {
                Media::VideoFormat { hevc, params, .. } => {
                    let path = dir.join(if hevc { "video.h265" } else { "video.h264" });
                    if file.is_none() {
                        println!("writing {}", path.display());
                        file = std::fs::File::create(&path).ok();
                    }
                    if let Some(f) = file.as_mut() {
                        let _ = f.write_all(&params);
                    }
                }
                Media::Video(au) => {
                    frames += 1;
                    if let Some(f) = file.as_mut() {
                        let _ = f.write_all(&au);
                    }
                }
                Media::Audio(_) => audio += 1,
                Media::Stopped => {
                    println!("stream ended: {frames} video frames, {audio} audio packets");
                    file = None;
                    (frames, audio) = (0, 0);
                }
                other => println!("{other:?}"),
            }
        }
    });
    tokio::select! {
        r = airplay::serve(cfg.airplay_settings(), cfg.seed(), tx) => r,
        _ = tokio::signal::ctrl_c() => Ok(()),
    }
}

/// Mirror window: AirPlay receiver + GStreamer + winit on the main thread.
fn run(rt: tokio::runtime::Runtime) -> Result<()> {
    gstreamer::init()?;
    let cfg = Config::load()?;
    let event_loop = ui::event_loop()?;
    let proxy = event_loop.create_proxy();
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = std::sync::Arc::new(media::Shared::default());
    {
        let shared = shared.clone();
        std::thread::Builder::new()
            .name("media".into())
            .spawn(move || {
                media::run(rx, shared, move |ev| {
                    let _ = proxy.send_event(ui::UserEvent::Media(ev));
                })
            })?;
    }
    let settings = cfg.airplay_settings();
    let seed = cfg.seed();
    rt.spawn(async move {
        if let Err(e) = airplay::serve(settings, seed, tx).await {
            tracing::error!("AirPlay receiver stopped: {e:#}");
        }
    });
    let (hid, input) = match rt.block_on(bt::Hid::start(device_addresses(&cfg), false)) {
        Ok((hid, mut events)) => {
            let proxy = event_loop.create_proxy();
            rt.spawn(async move {
                while let Some(ev) = events.recv().await {
                    let _ = proxy.send_event(ui::UserEvent::Hid(ev));
                }
            });
            let shortcuts = cfg
                .shortcuts
                .iter()
                .filter_map(|(k, v)| keymap::parse_combo(v).ok().map(|c| (k.clone(), c)))
                .collect();
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            rt.spawn(control::pump(
                Control::new(hid.clone()),
                rx,
                shortcuts,
                cfg.pointer_gain,
                cfg.absolute_pointer,
            ));
            (Some(hid), Some(tx))
        }
        Err(e) => {
            tracing::error!("Bluetooth control unavailable: {e:#}");
            (None, None)
        }
    };
    if cfg.devices.is_empty() {
        tracing::warn!("no paired devices; run `iphone-mirror pair` to enable control");
    }
    let mut app = ui::App::new(cfg, shared, hid, input);
    event_loop.run_app(&mut app)?;
    Ok(())
}
