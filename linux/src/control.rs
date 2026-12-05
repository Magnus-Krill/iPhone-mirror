//! High-level input on top of the HID reports: clicks, scrolling, text, shortcuts,
//! absolute positioning with the iOS quirks, and the relative homing fallback.

use crate::bt::Hid;
use crate::hid::{self, Keyboard, button};
use crate::keymap::{self, Combo};
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::sleep;

/// One input cycle on iOS; a press and release closer than this can be lost.
const FRAME: Duration = Duration::from_millis(16);

pub struct Control {
    pub hid: Hid,
    kb: Mutex<Keyboard>,
    buttons: Mutex<u8>,
    /// Last absolute position; None after relative motion.
    abs: Mutex<Option<(f64, f64)>>,
}

impl Control {
    pub fn new(hid: Hid) -> Self {
        Self {
            hid,
            kb: Mutex::new(Keyboard::default()),
            buttons: Mutex::new(0),
            abs: Mutex::new(None),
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

    /// Release every key and button, e.g. when capture ends or the target changes.
    pub async fn release_all(&self) {
        *self.kb.lock().await = Keyboard::default();
        *self.buttons.lock().await = 0;
        self.hid.send(hid::KEYBOARD, &[0; 8]).await;
        self.hid.send(hid::MOUSE, &hid::mouse(0, 0, 0, 0, 0)).await;
        self.hid.send(hid::CONSUMER, &[0, 0]).await;
    }

    pub async fn mouse(&self, dx: i32, dy: i32, wheel: i32, pan: i32) -> bool {
        if (dx, dy) != (0, 0) {
            *self.abs.lock().await = None;
        }
        let b = *self.buttons.lock().await;
        self.hid
            .send(hid::MOUSE, &hid::mouse(b, dx, dy, wheel, pan))
            .await
    }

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
        match *self.abs.lock().await {
            Some((x, y)) => {
                self.hid
                    .send(hid::ABS_MOUSE, &hid::abs_mouse(b, x, y))
                    .await
            }
            None => self.hid.send(hid::MOUSE, &hid::mouse(b, 0, 0, 0, 0)).await,
        }
    }

    pub async fn click(&self, mask: u8) -> bool {
        let ok = self.button(mask, true).await;
        sleep(FRAME).await;
        self.button(mask, false).await && ok
    }

    /// Put the pointer at a normalized screen position (0..1) with the absolute report.
    /// iOS can ignore the first absolute sample after relative motion, so a nudged one goes first.
    pub async fn hover(&self, x: f64, y: f64) -> bool {
        let b = *self.buttons.lock().await;
        if self.abs.lock().await.replace((x, y)).is_none() {
            let nudge = if x > 0.5 { -0.01 } else { 0.01 };
            self.hid
                .send(hid::ABS_MOUSE, &hid::abs_mouse(b, x + nudge, y))
                .await;
            sleep(FRAME).await;
        }
        self.hid
            .send(hid::ABS_MOUSE, &hid::abs_mouse(b, x, y))
            .await
    }

    pub async fn abs_click(&self, x: f64, y: f64, mask: u8) -> bool {
        self.hover(x, y).await;
        sleep(FRAME).await;
        self.click(mask).await
    }

    /// Relative fallback: slam the pointer into the top-left corner, then move by
    /// `gain` HID counts per screen point. `x`/`y` are in device points.
    pub async fn home_and_move(&self, x: f64, y: f64, gain: f64) -> bool {
        for _ in 0..4 {
            self.mouse(-2000, -2000, 0, 0).await;
        }
        sleep(FRAME).await;
        let (mut tx, mut ty) = ((x * gain).round() as i32, (y * gain).round() as i32);
        // ponytail: fixed 127-count steps, iOS pointer acceleration makes big jumps nonlinear
        while tx != 0 || ty != 0 {
            let (sx, sy) = (tx.clamp(-127, 127), ty.clamp(-127, 127));
            if !self.mouse(sx, sy, 0, 0).await {
                return false;
            }
            tx -= sx;
            ty -= sy;
            sleep(Duration::from_millis(4)).await;
        }
        true
    }

    pub async fn combo(&self, c: &Combo) -> bool {
        let mut ok = true;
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
    /// Relative motion in PC mouse counts, stamped when the window received it.
    Motion {
        dx: f64,
        dy: f64,
        at: std::time::Instant,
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
    /// Pointer over the video at a normalized position (click-to-position mode, absolute pointer).
    Hover {
        x: f64,
        y: f64,
    },
    /// Click at a normalized position without the absolute pointer: home the cursor, then
    /// move relatively. `points` is the device screen size in points.
    PointAt {
        x: f64,
        y: f64,
        points: (f64, f64),
        mask: u8,
    },
    ReleaseAll,
}

/// Apply window input to the current HID target. Motion events that queue up while a
/// report is in flight are merged, so the pointer never lags behind the mouse.
pub async fn pump(
    ctl: Control,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Input>,
    shortcuts: std::collections::HashMap<String, Combo>,
    gain: f64,
) {
    let (mut fx, mut fy) = (0.0, 0.0);
    let mut lat = Vec::new();
    let mut next = None;
    loop {
        let Some(ev) = (match next.take() {
            Some(e) => Some(e),
            None => rx.recv().await,
        }) else {
            break;
        };
        match ev {
            Input::Motion { mut dx, mut dy, at } => {
                while let Ok(e) = rx.try_recv() {
                    match e {
                        Input::Motion { dx: x, dy: y, .. } => (dx, dy) = (dx + x, dy + y),
                        other => {
                            next = Some(other);
                            break;
                        }
                    }
                }
                // Keep the fractional part so slow movements are not lost.
                fx += dx * gain;
                fy += dy * gain;
                let (ix, iy) = (fx.trunc() as i32, fy.trunc() as i32);
                fx -= f64::from(ix);
                fy -= f64::from(iy);
                if (ix, iy) != (0, 0) && ctl.mouse(ix, iy, 0, 0).await {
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
            Input::Wheel { v, h } => {
                ctl.mouse(0, 0, v, h).await;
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
            Input::Hover { mut x, mut y } => {
                while let Ok(e) = rx.try_recv() {
                    match e {
                        Input::Hover { x: nx, y: ny } => (x, y) = (nx, ny),
                        other => {
                            next = Some(other);
                            break;
                        }
                    }
                }
                ctl.hover(x, y).await;
            }
            Input::PointAt { x, y, points, mask } => {
                if ctl.home_and_move(x * points.0, y * points.1, gain).await {
                    ctl.click(mask).await;
                }
            }
            Input::ReleaseAll => ctl.release_all().await,
        }
    }
}
