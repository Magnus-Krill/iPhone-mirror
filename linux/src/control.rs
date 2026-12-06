//! High-level input on top of the HID reports: pointer, clicks, scrolling, text, shortcuts.
//!
//! iOS (AssistiveTouch) ignores mouse buttons outside the absolute report and scrolls system
//! lists only by touch, so everything goes through the absolute report: the pointer sits exactly
//! where the PC says, clicks land there, and scrolling is a short drag like a finger swipe.
//! iPads are the exception for scrolling: they read the native wheel everywhere.

use crate::bt::Hid;
use crate::hid::{self, Keyboard, button};
use crate::keymap::{self, Combo};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio::time::sleep;

/// One input cycle on iOS; a press and release closer than this can be lost.
const FRAME: Duration = Duration::from_millis(16);
/// Drag distance per wheel tick, as a fraction of the screen height.
const SCROLL_STEP: f64 = 0.05;
/// Moves per scroll drag, 32 ms apart.
const DRAG_STEPS: u32 = 3;

pub struct Control {
    pub hid: Hid,
    kb: Mutex<Keyboard>,
    buttons: Mutex<u8>,
    /// Last absolute position; None until the pointer was placed.
    abs: Mutex<Option<(f64, f64)>>,
    /// How far wheel scrolling moved the held finger away from the PC pointer; added to every
    /// position until the left button is released, so the next mouse move does not undo it.
    shift: Mutex<(f64, f64)>,
}

impl Control {
    pub fn new(hid: Hid) -> Self {
        Self {
            hid,
            kb: Mutex::new(Keyboard::default()),
            buttons: Mutex::new(0),
            abs: Mutex::new(None),
            shift: Mutex::new((0.0, 0.0)),
        }
    }

    pub async fn key(&self, usage: u8, down: bool) -> bool {
        let report = {
            let mut kb = self.kb.lock().await;
            if down {
                kb.press(usage)
            } else {
                kb.release(usage)
            }
            kb.report()
        };
        self.hid.send(hid::KEYBOARD, &report).await
    }

    async fn abs_report(&self, buttons: u8, x: f64, y: f64) -> bool {
        self.hid
            .send(hid::ABS_MOUSE, &hid::abs_mouse(buttons, x, y))
            .await
    }

    /// Release every key and button, e.g. when capture ends or the target changes.
    pub async fn release_all(&self) {
        *self.kb.lock().await = Keyboard::default();
        *self.buttons.lock().await = 0;
        *self.shift.lock().await = (0.0, 0.0);
        self.hid.send(hid::KEYBOARD, &[0; 8]).await;
        self.hid.send(hid::CONSUMER, &[0, 0]).await;
        if let Some((x, y)) = *self.abs.lock().await {
            self.abs_report(0, x, y).await;
        }
    }

    /// Press or release at the current pointer position; placed in the center if it never moved.
    pub async fn button(&self, mask: u8, down: bool) -> bool {
        let b = {
            let mut b = self.buttons.lock().await;
            if down {
                *b |= mask
            } else {
                *b &= !mask
            }
            *b
        };
        if b & button::LEFT == 0 {
            *self.shift.lock().await = (0.0, 0.0);
        }
        let pos = *self.abs.lock().await;
        let (x, y) = match pos {
            Some(p) => p,
            None => {
                self.hover(0.5, 0.5).await;
                (0.5, 0.5)
            }
        };
        self.abs_report(b, x, y).await
    }

    pub async fn click(&self, mask: u8) -> bool {
        let ok = self.button(mask, true).await;
        sleep(FRAME).await;
        self.button(mask, false).await && ok
    }

    /// Put the pointer at a normalized screen position (0..1). iOS can ignore the first
    /// absolute sample after connecting, so a nudged one goes first.
    pub async fn hover(&self, x: f64, y: f64) -> bool {
        let b = *self.buttons.lock().await;
        let (dx, dy) = *self.shift.lock().await;
        let (x, y) = ((x + dx).clamp(0.0, 1.0), (y + dy).clamp(0.0, 1.0));
        if self.abs.lock().await.replace((x, y)).is_none() {
            let nudge = if x > 0.5 { -0.01 } else { 0.01 };
            self.abs_report(b, x + nudge, y).await;
            sleep(FRAME).await;
        }
        self.abs_report(b, x, y).await
    }

    pub async fn abs_click(&self, x: f64, y: f64, mask: u8) -> bool {
        self.hover(x, y).await;
        sleep(FRAME).await;
        self.click(mask).await
    }

    /// Native wheel on the relative report. iPadOS ignores values other than ±1, so each notch
    /// is its own report. It scrolls naturally, so the vertical sign flips to match the drag;
    /// AC Pan already does.
    async fn wheel(&self, v: i32, h: i32) -> bool {
        let mut ok = true;
        for i in 0..v.abs().max(h.abs()) {
            let notch = |n: i32| {
                if i < n.abs() {
                    n.signum() as i8 as u8
                } else {
                    0
                }
            };
            ok &= self
                .hid
                .send(hid::MOUSE, &[0, 0, 0, 0, 0, notch(-v), notch(h)])
                .await;
            sleep(FRAME).await;
        }
        ok
    }

    /// Scroll by dragging from the pointer: wheel up (`v > 0`) pulls the content down, then the
    /// pointer returns. iOS adds a short glide, so one notch moves about a quarter screen and
    /// settles within half a second. Shorter or slower drags stop dead but move unreliably,
    /// because iOS eats the first ~10 pt as touch slop. With the left button already held the
    /// finger stays down and keeps the offset. iPads get the native wheel instead, except while
    /// the left button is held: a wheel event ends the touch there.
    pub async fn scroll(&self, v: i32, h: i32) -> bool {
        let held = *self.buttons.lock().await;
        if self.hid.target_is_tablet() && held & button::LEFT == 0 {
            return self.wheel(v, h).await;
        }
        let Some((x, y)) = *self.abs.lock().await else {
            return false;
        };
        let b = held | button::LEFT;
        let step = |n: i32| (f64::from(n) * SCROLL_STEP).clamp(-0.3, 0.3);
        let (tx, ty) = ((x + step(h)).clamp(0.0, 1.0), (y + step(v)).clamp(0.0, 1.0));
        let mut ok = self.abs_report(b, x, y).await;
        // Two connection intervals apart, so BLE never delivers two moves at once (a fake flick).
        for i in 1..=DRAG_STEPS {
            sleep(FRAME * 2).await;
            let t = f64::from(i) / f64::from(DRAG_STEPS);
            ok &= self.abs_report(b, x + (tx - x) * t, y + (ty - y) * t).await;
        }
        if held & button::LEFT != 0 {
            let mut s = self.shift.lock().await;
            (s.0, s.1) = (s.0 + tx - x, s.1 + ty - y);
            *self.abs.lock().await = Some((tx, ty));
            return ok;
        }
        sleep(FRAME * 2).await;
        ok &= self.abs_report(b & !button::LEFT, tx, ty).await;
        sleep(FRAME).await;
        self.abs_report(b & !button::LEFT, x, y).await && ok
    }

    pub async fn combo(&self, c: &Combo) -> bool {
        let mut ok = true;
        if c.button != 0 {
            ok &= self.click(c.button).await;
        }
        if c.globe {
            ok &= self
                .hid
                .send(hid::CONSUMER, &hid::consumer(hid::GLOBE))
                .await;
        }
        if let Some(u) = c.consumer {
            ok &= self.hid.send(hid::CONSUMER, &hid::consumer(u)).await;
        }
        let mut kb = Keyboard::default();
        kb.modifiers = c.modifiers;
        if c.modifiers != 0 {
            ok &= self.hid.send(hid::KEYBOARD, &kb.report()).await;
        }
        for &k in &c.keys {
            kb.press(k);
        }
        if !c.keys.is_empty() {
            ok &= self.hid.send(hid::KEYBOARD, &kb.report()).await;
        }
        sleep(FRAME * 3).await;
        if c.modifiers != 0 || !c.keys.is_empty() {
            self.hid.send(hid::KEYBOARD, &[0; 8]).await;
        }
        if c.globe || c.consumer.is_some() {
            self.hid.send(hid::CONSUMER, &[0, 0]).await;
        }
        *self.kb.lock().await = Keyboard::default();
        ok
    }

    /// Type text by German-layout keystrokes. Returns the characters that have no key.
    pub async fn type_text(&self, text: &str) -> String {
        let mut skipped = String::new();
        for ch in text.chars() {
            let Some((usage, mods)) = keymap::german_char(ch) else {
                skipped.push(ch);
                continue;
            };
            self.hid
                .send(hid::KEYBOARD, &[mods, 0, usage, 0, 0, 0, 0, 0])
                .await;
            sleep(Duration::from_millis(8)).await;
            self.hid.send(hid::KEYBOARD, &[0; 8]).await;
            sleep(Duration::from_millis(8)).await;
        }
        skipped
    }
}

pub fn button_mask(name: &str) -> u8 {
    match name {
        "right" => button::RIGHT,
        "middle" => button::MIDDLE,
        _ => button::LEFT,
    }
}

/// Input from the window, in event order.
#[derive(Debug)]
pub enum Input {
    /// Pointer at a normalized screen position, stamped when the window saw the movement.
    Hover {
        x: f64,
        y: f64,
        at: Instant,
    },
    Button {
        mask: u8,
        down: bool,
    },
    /// Wheel ticks (positive = up/right).
    Wheel {
        v: i32,
        h: i32,
    },
    Key {
        usage: u8,
        down: bool,
    },
    /// Run a shortcut from the config by action name.
    Action(String),
    ReleaseAll,
}

/// Apply window input to the current HID target. Pointer reports go out at most once per
/// `interval`; positions that arrive in between are merged, so BlueZ never queues a backlog
/// and the pointer stays on the mouse.
pub async fn pump(
    ctl: Control,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Input>,
    shortcuts: std::collections::HashMap<String, Combo>,
    interval: Duration,
) {
    let mut paced = tokio::time::Instant::now();
    let mut lat = Vec::new();
    let mut next = None;
    while let Some(ev) = match next.take() {
        Some(e) => Some(e),
        None => rx.recv().await,
    } {
        match ev {
            Input::Hover { mut x, mut y, at } => {
                tokio::time::sleep_until(paced).await;
                paced = tokio::time::Instant::now() + interval;
                while let Ok(e) = rx.try_recv() {
                    match e {
                        Input::Hover { x: nx, y: ny, .. } => (x, y) = (nx, ny),
                        other => {
                            next = Some(other);
                            break;
                        }
                    }
                }
                if ctl.hover(x, y).await {
                    lat.push(at.elapsed().as_secs_f64() * 1000.0);
                    if lat.len() >= 500 {
                        lat.sort_by(f64::total_cmp);
                        tracing::info!(
                            "input latency (event to BLE socket): median {:.2} ms, p95 {:.2} ms, max {:.2} ms",
                            lat[lat.len() / 2],
                            lat[lat.len() * 95 / 100],
                            lat[lat.len() - 1]
                        );
                        lat.clear();
                    }
                }
            }
            Input::Button { mask, down } => {
                ctl.button(mask, down).await;
            }
            Input::Wheel { mut v, mut h } => {
                while let Ok(e) = rx.try_recv() {
                    match e {
                        Input::Wheel { v: nv, h: nh } => (v, h) = (v + nv, h + nh),
                        other => {
                            next = Some(other);
                            break;
                        }
                    }
                }
                ctl.scroll(v, h).await;
            }
            Input::Key { usage, down } => {
                ctl.key(usage, down).await;
            }
            Input::Action(name) => match shortcuts.get(&name) {
                Some(c) => {
                    ctl.combo(c).await;
                }
                None => tracing::warn!("no shortcut for action {name:?}"),
            },
            Input::ReleaseAll => ctl.release_all().await,
        }
    }
}
