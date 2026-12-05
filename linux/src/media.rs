//! GStreamer decoding: H.264/H.265 (VA-API when available) to RGBA frames, AAC-ELD to audio out.

use crate::airplay::Media;
use anyhow::{Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA.
    pub rgba: Vec<u8>,
}

/// Events for the window.
#[derive(Debug)]
pub enum Event {
    /// A new decoded frame is waiting in [`Shared::frame`].
    Frame,
    Session {
        name: String,
        model: String,
    },
    Paused,
    Stopped,
}

#[derive(Default)]
pub struct Shared {
    /// Newest decoded frame; older ones are dropped.
    pub frame: Mutex<Option<Frame>>,
    overlay: Mutex<Option<gst::Element>>,
    hint: Mutex<String>,
}

impl Shared {
    /// Text drawn over the video (empty hides it).
    pub fn set_hint(&self, text: &str) {
        *self.hint.lock().unwrap() = text.into();
        if let Some(o) = self.overlay.lock().unwrap().as_ref() {
            o.set_property("text", text);
            o.set_property("silent", text.is_empty());
        }
    }
}

fn launch(desc: &str) -> Result<gst::Pipeline> {
    let p = gst::parse::launch(desc)
        .with_context(|| format!("building pipeline {desc}"))?
        .downcast::<gst::Pipeline>()
        .unwrap();
    p.bus().unwrap().set_sync_handler(|_, msg| {
        match msg.view() {
            gst::MessageView::Error(e) => {
                tracing::error!("gstreamer: {} ({:?})", e.error(), e.debug())
            }
            gst::MessageView::Warning(w) => tracing::warn!("gstreamer: {}", w.error()),
            _ => {}
        }
        gst::BusSyncReply::Drop
    });
    Ok(p)
}

fn appsrc(p: &gst::Pipeline) -> gst_app::AppSrc {
    p.by_name("src").unwrap().downcast().unwrap()
}

fn video_pipeline(
    hevc: bool,
    shared: Arc<Shared>,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> Result<(gst::Pipeline, gst_app::AppSrc)> {
    let (caps, parse, dec) = if hevc {
        ("video/x-h265", "h265parse", "avdec_h265")
    } else {
        ("video/x-h264", "h264parse", "avdec_h264")
    };
    // libav, not VA-API: vah264dec holds every frame until the next one arrives, and iOS sends
    // frames only when the screen changes, so the last change could stay hidden for seconds.
    let p = launch(&format!(
        "appsrc name=src is-live=true do-timestamp=true format=time \
           caps={caps},stream-format=byte-stream,alignment=au ! {parse} ! {dec} ! \
         videoconvert n-threads=0 ! video/x-raw,format=RGBA ! \
         textoverlay name=hint valignment=top halignment=center font-desc=\"Sans Bold 28\" silent=true ! \
         appsink name=sink sync=false max-buffers=1 drop=true"
    ))?;
    let overlay = p.by_name("hint").unwrap();
    let hint = shared.hint.lock().unwrap().clone();
    overlay.set_property("text", &hint);
    overlay.set_property("silent", hint.is_empty());
    *shared.overlay.lock().unwrap() = Some(overlay);
    let sink: gst_app::AppSink = p.by_name("sink").unwrap().downcast().unwrap();
    let mut lat = Vec::new();
    sink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                let (Some(buf), Some(caps)) = (sample.buffer(), sample.caps()) else {
                    return Ok(gst::FlowSuccess::Ok);
                };
                // PTS is the arrival time (do-timestamp), so this is decode + convert time.
                if let (Some(pts), Some(now)) = (buf.pts(), sink.current_running_time()) {
                    lat.push(now.saturating_sub(pts).nseconds() as f64 / 1e6);
                    if lat.len() >= 300 {
                        lat.sort_by(f64::total_cmp);
                        tracing::info!(
                            "video latency (arrival to decoded frame): median {:.1} ms, p95 {:.1} ms, max {:.1} ms",
                            lat[lat.len() / 2],
                            lat[lat.len() * 95 / 100],
                            lat[lat.len() - 1]
                        );
                        lat.clear();
                    }
                }
                let info =
                    gst_video::VideoInfo::from_caps(caps).map_err(|_| gst::FlowError::Error)?;
                let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buf, &info)
                    .map_err(|_| gst::FlowError::Error)?;
                let (w, h) = (info.width(), info.height());
                let stride = frame.plane_stride()[0] as usize;
                let data = frame.plane_data(0).map_err(|_| gst::FlowError::Error)?;
                let row = w as usize * 4;
                let mut rgba = Vec::with_capacity(row * h as usize);
                for y in 0..h as usize {
                    rgba.extend_from_slice(&data[y * stride..y * stride + row]);
                }
                let was_empty = shared
                    .frame
                    .lock()
                    .unwrap()
                    .replace(Frame {
                        width: w,
                        height: h,
                        rgba,
                    })
                    .is_none();
                if was_empty {
                    notify(Event::Frame);
                }
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
    let src = appsrc(&p);
    p.set_state(gst::State::Playing)?;
    Ok((p, src))
}

fn audio_pipeline(ct: u64) -> Result<(gst::Pipeline, gst_app::AppSrc, gst::Element)> {
    // AudioSpecificConfig: AAC-LC or AAC-ELD (480 samples per frame), 44.1 kHz stereo
    let config = if ct == 4 { "1210" } else { "f8e85000" };
    let p = launch(&format!(
        "appsrc name=src is-live=true do-timestamp=true format=time \
           caps=audio/mpeg,mpegversion=4,stream-format=raw,codec_data=(buffer){config},rate=44100,channels=2 ! \
         avdec_aac ! audioconvert ! audioresample ! volume name=vol ! autoaudiosink sync=false"
    ))?;
    let vol = p.by_name("vol").unwrap();
    let src = appsrc(&p);
    p.set_state(gst::State::Playing)?;
    Ok((p, src, vol))
}

/// Feed receiver output into GStreamer until the channel closes.
pub fn run(
    rx: Receiver<Media>,
    shared: Arc<Shared>,
    notify: impl Fn(Event) + Send + Sync + Clone + 'static,
) {
    let mut video: Option<(gst::Pipeline, gst_app::AppSrc, bool)> = None;
    let mut audio: Option<(gst::Pipeline, gst_app::AppSrc, gst::Element)> = None;
    let mut pending_params: Option<Vec<u8>> = None;
    let mut audio_ct = 8;
    let mut volume = 1.0f64;
    let stop = |p: &gst::Pipeline| {
        let _ = p.set_state(gst::State::Null);
    };
    for m in rx {
        match m {
            Media::Session { name, model } => notify(Event::Session { name, model }),
            Media::VideoFormat { hevc, params, .. } => {
                if video.as_ref().is_none_or(|v| v.2 != hevc) {
                    if let Some(v) = video.take() {
                        stop(&v.0);
                    }
                    match video_pipeline(hevc, shared.clone(), notify.clone()) {
                        Ok((p, s)) => video = Some((p, s, hevc)),
                        Err(e) => tracing::error!("{e:#}"),
                    }
                }
                pending_params = Some(params);
            }
            Media::Video(au) => {
                let Some((_, src, _)) = &video else { continue };
                let data = match pending_params.take() {
                    Some(mut p) => {
                        p.extend_from_slice(&au);
                        p
                    }
                    None => au,
                };
                let _ = src.push_buffer(gst::Buffer::from_mut_slice(data));
            }
            Media::Audio(frame) => {
                if audio.is_none() {
                    match audio_pipeline(audio_ct) {
                        Ok((p, s, v)) => {
                            v.set_property("volume", volume);
                            audio = Some((p, s, v));
                        }
                        Err(e) => tracing::error!("{e:#}"),
                    }
                }
                if let Some((_, src, _)) = &audio {
                    let _ = src.push_buffer(gst::Buffer::from_mut_slice(frame));
                }
            }
            Media::AudioFormat(ct) => {
                if ct != audio_ct
                    && let Some(a) = audio.take()
                {
                    stop(&a.0);
                }
                audio_ct = ct;
            }
            Media::Volume(db) => {
                volume = if db <= -144.0 {
                    0.0
                } else {
                    10f64.powf(db / 20.0).clamp(0.0, 1.0)
                };
                if let Some((_, _, v)) = &audio {
                    v.set_property("volume", volume);
                }
            }
            Media::Paused => notify(Event::Paused),
            Media::Stopped => {
                for p in [video.take().map(|v| v.0), audio.take().map(|a| a.0)]
                    .into_iter()
                    .flatten()
                {
                    stop(&p);
                }
                *shared.overlay.lock().unwrap() = None;
                notify(Event::Stopped);
            }
        }
    }
}
