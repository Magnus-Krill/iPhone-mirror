//! Mirror window (winit + wgpu) with KVM-style input capture.

use crate::bt::Address;
use crate::bt::{self, Hid};
use crate::config::Config;
use crate::control::Input;
use crate::hid::{button, modifier};
use crate::keymap::{self, Combo};
use crate::media::{self, Event as MediaEvent};
use crate::render::{Look, Renderer};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{
    DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{ModifiersState, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId, WindowLevel};

/// Pixels of touchpad scrolling per wheel tick.
const PIXELS_PER_TICK: f64 = 40.0;
/// Height of the window-move strip at the top, logical pixels.
const DRAG_STRIP: f64 = 28.0;

pub enum UserEvent {
    Media(MediaEvent),
    Hid(bt::Event),
}

pub struct App {
    cfg: Config,
    shared: Arc<media::Shared>,
    hid: Option<Hid>,
    input: Option<UnboundedSender<Input>>,
    bindings: Vec<(Combo, String)>,
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    client: Option<String>,
    ready: Vec<Address>,
    captured: bool,
    modifiers: ModifiersState,
    scroll: (f64, f64),
    /// Click-to-position mode instead of capture mode.
    point_mode: bool,
    /// Capture-mode pointer as a fraction of the screen; drawn locally so it never waits for the video.
    vcur: (f64, f64),
    /// Last cursor position over the window, physical pixels.
    cursor: Option<(f64, f64)>,
    /// Hardware model of the mirroring client, e.g. iPhone14,5.
    model: String,
}

fn modifier_bits(m: ModifiersState) -> u8 {
    let mut b = 0;
    if m.control_key() {
        b |= modifier::CTRL;
    }
    if m.shift_key() {
        b |= modifier::SHIFT;
    }
    if m.alt_key() {
        b |= modifier::ALT;
    }
    if m.super_key() {
        b |= modifier::GUI;
    }
    b
}

/// Action bound to the pressed key with the held modifiers.
fn find_binding(bindings: &[(Combo, String)], mods: u8, usage: u8) -> Option<&str> {
    bindings
        .iter()
        .find(|(c, _)| c.modifiers == mods && c.keys == [usage])
        .map(|(_, a)| a.as_str())
}

impl App {
    pub fn new(
        cfg: Config,
        shared: Arc<media::Shared>,
        hid: Option<Hid>,
        input: Option<UnboundedSender<Input>>,
    ) -> Self {
        let bindings = cfg
            .bindings
            .iter()
            .filter_map(|(k, a)| match keymap::parse_combo(k) {
                Ok(c) => Some((c, a.clone())),
                Err(e) => {
                    tracing::warn!("ignoring binding: {e}");
                    None
                }
            })
            .collect();
        Self {
            cfg,
            shared,
            hid,
            input,
            bindings,
            window: None,
            renderer: None,
            client: None,
            ready: Vec::new(),
            captured: false,
            modifiers: ModifiersState::empty(),
            scroll: (0.0, 0.0),
            point_mode: true,
            vcur: (0.5, 0.5),
            cursor: None,
            model: String::new(),
        }
    }

    fn send(&self, i: Input) {
        if let Some(tx) = &self.input {
            let _ = tx.send(i);
        }
    }

    fn target(&self) -> Option<Address> {
        self.hid.as_ref().and_then(Hid::target)
    }

    fn device_name(&self, a: Address) -> String {
        self.hid
            .as_ref()
            .map_or_else(|| a.to_string(), |h| h.device_name(a))
    }

    fn set_target(&mut self, a: Option<Address>) {
        let Some(hid) = &self.hid else { return };
        if hid.target() == a {
            return;
        }
        self.send(Input::ReleaseAll);
        hid.set_target(a);
        tracing::info!(
            "input goes to {}",
            a.map(|a| self.device_name(a))
                .unwrap_or_else(|| "nobody".into())
        );
        self.refresh();
    }

    /// The paired device whose Bluetooth name matches the mirroring client, if connected.
    fn mirroring_device(&self) -> Option<Address> {
        let client = self.client.as_ref()?.to_lowercase();
        self.ready
            .iter()
            .copied()
            .find(|a| self.device_name(*a).to_lowercase() == client)
    }

    fn next_device(&mut self) {
        if self.ready.is_empty() {
            return;
        }
        let i = self
            .target()
            .and_then(|t| self.ready.iter().position(|a| *a == t))
            .map_or(0, |i| i + 1);
        self.set_target(Some(self.ready[i % self.ready.len()]));
    }

    fn refresh(&self) {
        let Some(w) = &self.window else { return };
        let input = match (&self.hid, self.target()) {
            (None, _) => "no Bluetooth".to_string(),
            (_, Some(t)) => self.device_name(t),
            (_, None) => "no device connected".to_string(),
        };
        let screen = match &self.client {
            Some(name) => name.clone(),
            None => format!("choose \"{}\" under Screen Mirroring", self.cfg.name),
        };
        let mode = if self.point_mode {
            "click to position"
        } else {
            "capture"
        };
        w.set_title(&format!(
            "iPhone Mirror - {screen} - input: {input} ({mode})"
        ));
        let hint = if self.captured {
            format!("{input}  |  {} releases the mouse", self.cfg.release_key)
        } else {
            String::new()
        };
        self.shared.set_hint(&hint);
        w.request_redraw();
    }

    fn capture(&mut self) {
        let Some(w) = &self.window else { return };
        if self.target().is_none() {
            tracing::warn!(
                "no paired device is connected; pair with `iphone-mirror pair` and wake the device"
            );
            return;
        }
        if w.set_cursor_grab(CursorGrabMode::Locked)
            .or_else(|_| w.set_cursor_grab(CursorGrabMode::Confined))
            .is_err()
        {
            tracing::warn!("pointer grab failed");
            return;
        }
        w.set_cursor_visible(false);
        self.captured = true;
        if let Some(p) = self.normalized() {
            self.vcur = p;
        }
        let (x, y) = self.vcur;
        self.send(Input::Hover {
            x,
            y,
            at: Instant::now(),
        });
        self.refresh();
    }

    fn release(&mut self) {
        if !self.captured {
            return;
        }
        if let Some(w) = &self.window {
            let _ = w.set_cursor_grab(CursorGrabMode::None);
            w.set_cursor_visible(true);
        }
        self.captured = false;
        self.send(Input::ReleaseAll);
        self.refresh();
    }

    fn run_action(&mut self, action: &str) {
        match action {
            "next_device" => self.next_device(),
            "toggle_mode" => {
                self.release();
                self.send(Input::ReleaseAll);
                self.point_mode = !self.point_mode;
                self.refresh();
            }
            _ => self.send(Input::Action(action.into())),
        }
    }

    fn key(&mut self, code: winit::keyboard::KeyCode, state: ElementState, repeat: bool) {
        let down = state == ElementState::Pressed;
        if self.captured && format!("{code:?}") == self.cfg.release_key {
            if down {
                self.release();
            }
            return;
        }
        let Some(usage) = keymap::usage(code) else {
            return;
        };
        if down && !repeat {
            let mods = modifier_bits(self.modifiers);
            if let Some(action) = find_binding(&self.bindings, mods, usage).map(str::to_string) {
                self.run_action(&action);
                return;
            }
        }
        // iOS repeats held keys itself.
        if (self.captured || self.point_mode) && !repeat {
            self.send(Input::Key { usage, down });
        }
    }

    /// Cursor position as a fraction of the shown video, if the cursor is over it.
    fn normalized(&self) -> Option<(f64, f64)> {
        let r = self.renderer.as_ref()?;
        r.video_size()?;
        let (cx, cy) = self.cursor?;
        let [x0, y0, x1, y1] = r.video_rect().map(f64::from);
        let (x, y) = ((cx - x0) / (x1 - x0), (cy - y0) / (y1 - y0));
        ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some((x, y))
    }

    fn point_click(&mut self, b: MouseButton, down: bool) {
        let mask = match b {
            MouseButton::Left => button::LEFT,
            MouseButton::Right => button::RIGHT,
            MouseButton::Middle => button::MIDDLE,
            _ => return,
        };
        if down && let Some((x, y)) = self.normalized() {
            self.send(Input::Hover {
                x,
                y,
                at: Instant::now(),
            });
        }
        self.send(Input::Button { mask, down });
    }

    /// Top strip (logical px) that moves the frameless window instead of capturing.
    fn in_drag_strip(&self) -> bool {
        let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
        self.cursor.is_some_and(|(_, y)| y < DRAG_STRIP * scale)
    }

    /// Device screen corner radius in window pixels.
    fn corner_radius(&self) -> f32 {
        let Some(w) = &self.window else { return 0.0 };
        let size = w.inner_size();
        // Corner radius relative to the long side: iPhone 13 47pt/844pt, iPad (A16) 18pt/1180pt.
        let ratio = if self.model.starts_with("iPad") {
            0.0153
        } else {
            0.056
        };
        size.width.max(size.height) as f32 * ratio
    }

    /// Keep the long side and match the video aspect, so rotation turns the window.
    fn fit_window(&mut self, vw: u32, vh: u32) {
        let Some(w) = &self.window else { return };
        let size = w.inner_size();
        let long = f64::from(size.width.max(size.height));
        let (vw, vh) = (f64::from(vw), f64::from(vh));
        let (nw, nh) = if vw >= vh {
            (long, long * vh / vw)
        } else {
            (long * vw / vh, long)
        };
        // Wayland applies the size at once and sends no Resized event for it, so the surface
        // would keep the old size and the compositor would stretch it.
        if let Some(size) = w.request_inner_size(winit::dpi::PhysicalSize::new(
            nw.round() as u32,
            nh.round() as u32,
        )) && let Some(r) = &mut self.renderer
        {
            r.resize(size.width, size.height);
            w.request_redraw();
        }
    }

    fn look(&self) -> Look {
        Look {
            radius: self.corner_radius(),
            border: if self.captured { 3.0 } else { 0.0 },
            border_color: [0.05, 0.45, 1.0],
            cursor: self
                .captured
                .then(|| self.renderer.as_ref().map(|r| r.video_rect()))
                .flatten()
                .map(|[x0, y0, x1, y1]| {
                    [
                        x0 + (x1 - x0) * self.vcur.0 as f32,
                        y0 + (y1 - y0) * self.vcur.1 as f32,
                    ]
                }),
        }
    }
}

impl App {
    /// The window exists only while a device mirrors; Wayland cannot hide a window, so it is
    /// created and dropped instead.
    fn open_window(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("iPhone Mirror")
            .with_inner_size(LogicalSize::new(400.0, 860.0))
            .with_decorations(false)
            .with_transparent(true)
            .with_window_level(if self.cfg.always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
        // Stable app id / WM_CLASS so a KWin window rule can match the window.
        #[cfg(target_os = "linux")]
        let attrs = winit::platform::x11::WindowAttributesExtX11::with_name(
            winit::platform::wayland::WindowAttributesExtWayland::with_name(
                attrs,
                "iphone-mirror",
                "iphone-mirror",
            ),
            "iphone-mirror",
            "iphone-mirror",
        );
        let window = Arc::new(el.create_window(attrs).expect("creating window"));
        match Renderer::new(window.clone()) {
            Ok(r) => self.renderer = Some(r),
            Err(e) => {
                tracing::error!("{e:#}");
                el.exit();
                return;
            }
        }
        self.window = Some(window);
        self.refresh();
    }

    fn close_window(&mut self) {
        self.release();
        self.renderer = None;
        self.window = None;
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, _: &ActiveEventLoop) {}

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            // Closing hides the mirror; the next Screen Mirroring session opens it again.
            WindowEvent::CloseRequested => self.close_window(),
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.renderer {
                    r.resize(size.width, size.height);
                }
            }
            WindowEvent::RedrawRequested => {
                let look = self.look();
                if let Some(r) = &mut self.renderer {
                    r.render(&look);
                }
            }
            WindowEvent::Focused(false) => self.release(),
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = Some((position.x, position.y));
                if self.point_mode
                    && let Some((x, y)) = self.normalized()
                {
                    self.send(Input::Hover {
                        x,
                        y,
                        at: Instant::now(),
                    });
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                if self.point_mode {
                    self.send(Input::ReleaseAll);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    self.key(code, event.state, event.repeat);
                }
            }
            WindowEvent::MouseInput {
                state, button: b, ..
            } => {
                let down = state == ElementState::Pressed;
                if !self.captured && down && b == MouseButton::Left && self.in_drag_strip() {
                    if let Some(w) = &self.window {
                        let _ = w.drag_window();
                    }
                    return;
                }
                if self.point_mode {
                    self.point_click(b, down);
                    return;
                }
                if !self.captured {
                    if down && b == MouseButton::Left {
                        self.capture();
                    }
                    return;
                }
                let mask = match b {
                    MouseButton::Left => button::LEFT,
                    MouseButton::Right => button::RIGHT,
                    MouseButton::Middle => button::MIDDLE,
                    _ => return,
                };
                self.send(Input::Button { mask, down });
            }
            WindowEvent::MouseWheel { delta, .. } if self.captured || self.point_mode => {
                let (h, v) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y)),
                    MouseScrollDelta::PixelDelta(p) => {
                        self.scroll.0 += p.x / PIXELS_PER_TICK;
                        self.scroll.1 += p.y / PIXELS_PER_TICK;
                        let t = (self.scroll.0.trunc(), self.scroll.1.trunc());
                        self.scroll.0 -= t.0;
                        self.scroll.1 -= t.1;
                        t
                    }
                };
                if (h, v) != (0.0, 0.0) {
                    self.send(Input::Wheel {
                        v: v as i32,
                        h: h as i32,
                    });
                }
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
            && self.captured
            && let Some(r) = &self.renderer
        {
            let [x0, y0, x1, y1] = r.video_rect().map(f64::from);
            let g = self.cfg.pointer_gain;
            let (x, y) = (
                (self.vcur.0 + dx * g / (x1 - x0)).clamp(0.0, 1.0),
                (self.vcur.1 + dy * g / (y1 - y0)).clamp(0.0, 1.0),
            );
            self.vcur = (x, y);
            self.send(Input::Hover {
                x,
                y,
                at: Instant::now(),
            });
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Media(MediaEvent::Frame) => {
                let mut fit = None;
                let frame = self.shared.frame.lock().unwrap().take();
                if let (Some(f), Some(r)) = (frame, &mut self.renderer) {
                    if r.video_size() != Some((f.width, f.height)) {
                        tracing::info!("showing {}x{} video", f.width, f.height);
                        fit = Some((f.width, f.height));
                    }
                    r.upload(&f);
                }
                if let Some((w, h)) = fit {
                    self.fit_window(w, h);
                }
            }
            UserEvent::Media(MediaEvent::Session { name, model }) => {
                self.open_window(el);
                self.model = model;
                self.client = Some(name);
                if let Some(a) = self.mirroring_device() {
                    self.set_target(Some(a));
                }
                self.refresh();
            }
            UserEvent::Media(MediaEvent::Paused) => {}
            UserEvent::Media(MediaEvent::Stopped) => {
                self.client = None;
                self.close_window();
            }
            UserEvent::Hid(bt::Event::Ready(a)) => {
                if !self.ready.contains(&a) {
                    self.ready.push(a);
                }
                tracing::info!("{} connected over Bluetooth", self.device_name(a));
                if self.target().is_none_or(|t| !self.ready.contains(&t))
                    || self.mirroring_device() == Some(a)
                {
                    self.set_target(self.mirroring_device().or(Some(a)));
                }
                self.refresh();
            }
            UserEvent::Hid(bt::Event::Gone(a)) => {
                self.ready.retain(|x| *x != a);
                tracing::info!("{} disconnected", self.device_name(a));
                if self.target() == Some(a) {
                    self.release();
                    self.set_target(self.ready.first().copied());
                }
                self.refresh();
            }
            UserEvent::Hid(_) => {}
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

pub fn event_loop() -> anyhow::Result<EventLoop<UserEvent>> {
    Ok(EventLoop::<UserEvent>::with_user_event().build()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_needs_exact_modifiers() {
        let b = vec![(
            keymap::parse_combo("ctrl+alt+h").unwrap(),
            "home".to_string(),
        )];
        assert_eq!(
            find_binding(&b, modifier::CTRL | modifier::ALT, 0x0B),
            Some("home")
        );
        assert_eq!(find_binding(&b, modifier::CTRL, 0x0B), None);
        assert_eq!(
            find_binding(&b, modifier::CTRL | modifier::ALT | modifier::SHIFT, 0x0B),
            None
        );
        assert_eq!(find_binding(&b, modifier::CTRL | modifier::ALT, 0x0C), None);
    }
}
