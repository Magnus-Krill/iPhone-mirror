//! Mirror window (winit + wgpu) with KVM-style input capture.

use crate::bt::{self, Hid};
use crate::config::Config;
use crate::control::Input;
use crate::hid::{button, modifier};
use crate::keymap::{self, Combo};
use crate::media::{self, Event as MediaEvent};
use crate::render::{Look, Renderer};
use bluer::Address;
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
        let s = a.to_string();
        self.cfg
            .devices
            .iter()
            .find(|d| d.address == s)
            .map(|d| d.name.clone())
            .unwrap_or(s)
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
        self.cfg
            .devices
            .iter()
            .filter(|d| d.name.to_lowercase() == client)
            .filter_map(|d| d.address.parse().ok())
            .find(|a| self.ready.contains(a))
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
        w.set_title(&format!("iPhone Mirror - {screen} - input: {input}"));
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
        if self.captured && !repeat {
            self.send(Input::Key { usage, down });
        }
    }

    fn look(&self) -> Look {
        Look {
            radius: 0.0,
            border: if self.captured { 3.0 } else { 0.0 },
            border_color: [0.05, 0.45, 1.0],
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("iPhone Mirror")
            .with_inner_size(LogicalSize::new(400.0, 860.0))
            .with_window_level(if self.cfg.always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            });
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

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.release();
                el.exit();
            }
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
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    self.key(code, event.state, event.repeat);
                }
            }
            WindowEvent::MouseInput {
                state, button: b, ..
            } => {
                let down = state == ElementState::Pressed;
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
            WindowEvent::MouseWheel { delta, .. } if self.captured => {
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
        {
            self.send(Input::Motion {
                dx,
                dy,
                at: Instant::now(),
            });
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Media(MediaEvent::Frame) => {
                let frame = self.shared.frame.lock().unwrap().take();
                if let (Some(f), Some(r)) = (frame, &mut self.renderer) {
                    if r.video_size() != Some((f.width, f.height)) {
                        tracing::info!("showing {}x{} video", f.width, f.height);
                    }
                    r.upload(&f);
                }
            }
            UserEvent::Media(MediaEvent::Session { name, .. }) => {
                self.client = Some(name);
                if let Some(a) = self.mirroring_device() {
                    self.set_target(Some(a));
                }
                self.refresh();
            }
            UserEvent::Media(MediaEvent::Paused) => {}
            UserEvent::Media(MediaEvent::Stopped) => {
                self.client = None;
                self.release();
                if let Some(r) = &mut self.renderer {
                    r.clear_video();
                }
                self.refresh();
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
