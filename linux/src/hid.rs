//! HID report map and report encoding for the emulated keyboard + mice + consumer keys.
//!
//! iOS caches the report map per bonded device: after changing it, forget the PC on the
//! device and pair again.

pub const KEYBOARD: u8 = 1;
pub const MOUSE: u8 = 2;
pub const ABS_MOUSE: u8 = 3;
pub const CONSUMER: u8 = 4;
pub const REPORT_IDS: [u8; 4] = [KEYBOARD, MOUSE, ABS_MOUSE, CONSUMER];

/// Absolute axis range of report 3.
pub const ABS_MAX: u16 = 32767;

#[rustfmt::skip]
pub const REPORT_MAP: &[u8] = &[
    // Keyboard, report 1: modifiers, reserved, 6 key slots
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x85, KEYBOARD,
    0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02,
    0x75, 0x08, 0x95, 0x01, 0x81, 0x01,
    0x75, 0x08, 0x95, 0x06, 0x15, 0x00, 0x25, 0xE7,
    0x05, 0x07, 0x19, 0x00, 0x29, 0xE7, 0x81, 0x00,
    0xC0,
    // Relative mouse, report 2: 5 buttons, X/Y i16, wheel i8, AC Pan i8
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, MOUSE, 0x09, 0x01, 0xA1, 0x00,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x03, 0x95, 0x01, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31,
    0x16, 0x01, 0x80, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06,
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06,
    0x05, 0x0C, 0x0A, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06,
    0xC0, 0xC0,
    // Absolute mouse, report 3: 5 buttons, X/Y u16 in 0..=32767
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, ABS_MOUSE, 0x09, 0x01, 0xA1, 0x00,
    0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x03, 0x95, 0x01, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31,
    0x15, 0x00, 0x26, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x02,
    0xC0, 0xC0,
    // Consumer control, report 4: one 16-bit usage (0 = released)
    0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, CONSUMER,
    0x15, 0x00, 0x26, 0xFF, 0x03, 0x19, 0x00, 0x2A, 0xFF, 0x03,
    0x75, 0x10, 0x95, 0x01, 0x81, 0x00,
    0xC0,
];

pub mod modifier {
    pub const CTRL: u8 = 0x01;
    pub const SHIFT: u8 = 0x02;
    pub const ALT: u8 = 0x04;
    pub const GUI: u8 = 0x08;
}

pub mod button {
    pub const LEFT: u8 = 0x01;
    pub const RIGHT: u8 = 0x02;
    pub const MIDDLE: u8 = 0x04;
}

/// Consumer usage of the Globe/fn key on Apple keyboards (AC Next Keyboard Layout Select).
pub const GLOBE: u16 = 0x029D;

/// Keyboard state: modifier byte plus up to six pressed keys.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Keyboard {
    pub modifiers: u8,
    keys: Vec<u8>,
}

impl Keyboard {
    /// Press a usage. Modifier usages (0xE0..=0xE7) go into the modifier byte.
    pub fn press(&mut self, usage: u8) {
        if (0xE0..=0xE7).contains(&usage) {
            self.modifiers |= 1 << (usage - 0xE0);
        } else if !self.keys.contains(&usage) {
            // ponytail: 6-key rollover, a 7th key is dropped like on real boot keyboards
            if self.keys.len() < 6 {
                self.keys.push(usage);
            }
        }
    }

    pub fn release(&mut self, usage: u8) {
        if (0xE0..=0xE7).contains(&usage) {
            self.modifiers &= !(1 << (usage - 0xE0));
        } else {
            self.keys.retain(|&k| k != usage);
        }
    }

    pub fn report(&self) -> [u8; 8] {
        let mut r = [0u8; 8];
        r[0] = self.modifiers;
        r[2..2 + self.keys.len()].copy_from_slice(&self.keys);
        r
    }
}

pub fn mouse(buttons: u8, dx: i32, dy: i32, wheel: i32, pan: i32) -> [u8; 7] {
    let x = dx.clamp(-32767, 32767) as i16;
    let y = dy.clamp(-32767, 32767) as i16;
    let [x0, x1] = x.to_le_bytes();
    let [y0, y1] = y.to_le_bytes();
    [
        buttons & 0x1F,
        x0,
        x1,
        y0,
        y1,
        wheel.clamp(-127, 127) as i8 as u8,
        pan.clamp(-127, 127) as i8 as u8,
    ]
}

/// Absolute report from normalized coordinates (0.0..=1.0 across the device screen).
pub fn abs_mouse(buttons: u8, x: f64, y: f64) -> [u8; 5] {
    let scale = |v: f64| (v.clamp(0.0, 1.0) * f64::from(ABS_MAX)).round() as u16;
    let [x0, x1] = scale(x).to_le_bytes();
    let [y0, y1] = scale(y).to_le_bytes();
    [buttons & 0x1F, x0, x1, y0, y1]
}

pub fn consumer(usage: u16) -> [u8; 2] {
    usage.to_le_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_map_collections_balance() {
        // Walk short items: every Collection (0xA1) needs an End Collection (0xC0).
        let (mut i, mut depth) = (0, 0i32);
        while i < REPORT_MAP.len() {
            let prefix = REPORT_MAP[i];
            let size = match prefix & 0x03 {
                3 => 4,
                n => n as usize,
            };
            match prefix & 0xFC {
                0xA0 => depth += 1,
                0xC0 => depth -= 1,
                _ => {}
            }
            assert!(depth >= 0);
            i += 1 + size;
        }
        assert_eq!(i, REPORT_MAP.len());
        assert_eq!(depth, 0);
    }

    #[test]
    fn keyboard_modifiers_and_rollover() {
        let mut k = Keyboard::default();
        k.press(0xE1); // left shift
        k.press(0x04);
        k.press(0x04);
        assert_eq!(k.report(), [0x02, 0, 0x04, 0, 0, 0, 0, 0]);
        for u in 5..20 {
            k.press(u);
        }
        assert_eq!(k.report()[2..], [0x04, 5, 6, 7, 8, 9]);
        k.release(0x04);
        k.release(0xE1);
        assert_eq!(k.report(), [0, 0, 5, 6, 7, 8, 9, 0]);
    }

    #[test]
    fn mouse_encoding_clamps() {
        assert_eq!(
            mouse(1, -1, 300, 1, -1),
            [1, 0xFF, 0xFF, 0x2C, 0x01, 1, 0xFF]
        );
        assert_eq!(
            mouse(0, -100_000, 100_000, 500, 0)[1..6],
            [0x01, 0x80, 0xFF, 0x7F, 0x7F]
        );
    }

    #[test]
    fn abs_encoding_scales() {
        assert_eq!(abs_mouse(0, 0.0, 1.0), [0, 0, 0, 0xFF, 0x7F]);
        assert_eq!(abs_mouse(1, 0.5, -3.0), [1, 0x00, 0x40, 0, 0]);
    }
}
