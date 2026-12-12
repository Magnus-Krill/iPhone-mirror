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
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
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

async fn pair() -> Result<()> {
    let (hid, mut events) = bt::Hid::start(true, false, false).await?;
    println!(
        "Advertising as \"{}\". On the device open Settings > Bluetooth and tap it.",
        hid.name
    );
    println!("Press Ctrl+C when done.");
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            ev = events.recv() => match ev {
                Some(bt::Event::Paired { address, name }) => println!("paired {name} ({address})"),
                Some(ev) => tracing::info!("{ev:?}"),
                None => break,
            }
        }
    }
    Ok(())
}

async fn hid_console() -> Result<()> {
    let cfg = Config::load()?;
    let (hid, mut events) = bt::Hid::start(false, false, false).await?;
    let ctl = Control::new(hid.clone());
    println!(
        "commands: devices | target <n> | abs <x> <y> | click [left|right|middle] | absclick <x> <y> \
         | drag <x0> <y0> <x1> <y1> | scroll <n> | pan <n> | type <text> | combo <spec> | action <name> | bench <n> | quit"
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
                for (i, a) in hid.ready().into_iter().enumerate() {
                    println!("{i}: {} {a}", hid.device_name(a));
                }
                true
            }
            "target" => {
                let a = hid.ready().get(num(0) as usize).copied();
                hid.set_target(a);
                a.is_some()
            }
            "scroll" => ctl.scroll(num(0) as i32, 0).await,
            "pan" => ctl.scroll(0, num(0) as i32).await,
            "click" => {
                ctl.click(control::button_mask(
                    args.first().copied().unwrap_or("left"),
                ))
                .await
            }
            "abs" => ctl.hover(num(0), num(1)).await,
            "absclick" => ctl.abs_click(num(0), num(1), hid::button::LEFT).await,
            "drag" => {
                let (x0, y0, x1, y1) = (num(0), num(1), num(2), num(3));
                ctl.hover(x0, y0).await;
                ctl.button(hid::button::LEFT, true).await;
                for i in 1..=15 {
                    let t = f64::from(i) / 15.0;
                    tokio::time::sleep(std::time::Duration::from_millis(16)).await;
                    ctl.hover(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t).await;
                }
                ctl.button(hid::button::LEFT, false).await
            }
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
                    ctl.hover(if i % 2 == 0 { 0.5 } else { 0.501 }, 0.5).await;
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
    let (hid, input) = match rt.block_on(bt::Hid::start(
        cfg.always_pairable,
        cfg.bluetooth_audio,
        cfg.bluetooth_calls,
    )) {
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
                std::time::Duration::from_millis(cfg.report_interval_ms),
            ));
            (Some(hid), Some(tx))
        }
        Err(e) => {
            tracing::error!("Bluetooth control unavailable: {e:#}");
            (None, None)
        }
    };
    let mut app = ui::App::new(cfg, shared, hid, input);
    event_loop.run_app(&mut app)?;
    Ok(())
}
