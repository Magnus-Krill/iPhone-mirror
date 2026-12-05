//! PC key -> HID usage mapping, German text typing, and shortcut parsing.
//!
//! Keys are sent by physical position. The device's hardware keyboard layout (German)
//! turns them into characters, so umlauts and ß come from the keys where a German
//! keyboard has them.

use crate::hid::modifier;
use winit::keyboard::KeyCode;

/// HID keyboard usage (page 0x07) of a physical PC key.
pub fn usage(key: KeyCode) -> Option<u8> {
    use KeyCode::*;
    let u = match key {
        KeyA => 0x04,
        KeyB => 0x05,
        KeyC => 0x06,
        KeyD => 0x07,
        KeyE => 0x08,
        KeyF => 0x09,
        KeyG => 0x0A,
        KeyH => 0x0B,
        KeyI => 0x0C,
        KeyJ => 0x0D,
        KeyK => 0x0E,
        KeyL => 0x0F,
        KeyM => 0x10,
        KeyN => 0x11,
        KeyO => 0x12,
        KeyP => 0x13,
        KeyQ => 0x14,
        KeyR => 0x15,
        KeyS => 0x16,
        KeyT => 0x17,
        KeyU => 0x18,
        KeyV => 0x19,
        KeyW => 0x1A,
        KeyX => 0x1B,
        KeyY => 0x1C,
        KeyZ => 0x1D,
        Digit1 => 0x1E,
        Digit2 => 0x1F,
        Digit3 => 0x20,
        Digit4 => 0x21,
        Digit5 => 0x22,
        Digit6 => 0x23,
        Digit7 => 0x24,
        Digit8 => 0x25,
        Digit9 => 0x26,
        Digit0 => 0x27,
        Enter => 0x28,
        Escape => 0x29,
        Backspace => 0x2A,
        Tab => 0x2B,
        Space => 0x2C,
        Minus => 0x2D,        // DE: ß
        Equal => 0x2E,        // DE: ´
        BracketLeft => 0x2F,  // DE: ü
        BracketRight => 0x30, // DE: +
        Backslash => 0x32,    // DE: # (ISO key next to Enter)
        Semicolon => 0x33,    // DE: ö
        Quote => 0x34,        // DE: ä
        Backquote => 0x35,    // DE: ^
        Comma => 0x36,
        Period => 0x37,
        Slash => 0x38, // DE: -
        CapsLock => 0x39,
        F1 => 0x3A,
        F2 => 0x3B,
        F3 => 0x3C,
        F4 => 0x3D,
        F5 => 0x3E,
        F6 => 0x3F,
        F7 => 0x40,
        F8 => 0x41,
        F9 => 0x42,
        F10 => 0x43,
        F11 => 0x44,
        F12 => 0x45,
        Insert => 0x49,
        Home => 0x4A,
        PageUp => 0x4B,
        Delete => 0x4C,
        End => 0x4D,
        PageDown => 0x4E,
        ArrowRight => 0x4F,
        ArrowLeft => 0x50,
        ArrowDown => 0x51,
        ArrowUp => 0x52,
        NumpadDivide => 0x54,
        NumpadMultiply => 0x55,
        NumpadSubtract => 0x56,
        NumpadAdd => 0x57,
        NumpadEnter => 0x58,
        Numpad1 => 0x59,
        Numpad2 => 0x5A,
        Numpad3 => 0x5B,
        Numpad4 => 0x5C,
        Numpad5 => 0x5D,
        Numpad6 => 0x5E,
        Numpad7 => 0x5F,
        Numpad8 => 0x60,
        Numpad9 => 0x61,
        Numpad0 => 0x62,
        NumpadDecimal => 0x63,
        IntlBackslash => 0x64, // DE: < > |
        ControlLeft => 0xE0,
        ShiftLeft => 0xE1,
        AltLeft => 0xE2,
        SuperLeft => 0xE3,
        ControlRight => 0xE4,
        ShiftRight => 0xE5,
        AltRight => 0xE6,
        SuperRight => 0xE7,
        _ => return None,
    };
    Some(u)
}

/// A key combination: keyboard modifiers + keys, optionally with Globe or a consumer usage.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Combo {
    pub modifiers: u8,
    pub keys: Vec<u8>,
    pub globe: bool,
    pub consumer: Option<u16>,
    /// Mouse button mask to click (`button:3` = middle). AssistiveTouch maps extra buttons to
    /// actions such as Control Center that have no keyboard shortcut on the iPhone.
    pub button: u8,
}

/// Parse `"cmd+shift+3"`, `"globe+Up"`, `"consumer:0xE9"` or `"button:4"`.
pub fn parse_combo(s: &str) -> Result<Combo, String> {
    let mut c = Combo::default();
    for part in s.split('+').map(str::trim) {
        let lower = part.to_ascii_lowercase();
        if let Some(hex) = lower.strip_prefix("consumer:") {
            let v = u16::from_str_radix(hex.trim_start_matches("0x"), 16)
                .map_err(|_| format!("bad consumer usage in {s:?}"))?;
            c.consumer = Some(v);
            continue;
        }
        if let Some(n) = lower.strip_prefix("button:") {
            match n.parse::<u8>() {
                Ok(n @ 1..=5) => c.button |= 1 << (n - 1),
                _ => return Err(format!("button must be 1 to 5 in {s:?}")),
            }
            continue;
        }
        match lower.as_str() {
            "ctrl" | "control" => c.modifiers |= modifier::CTRL,
            "shift" => c.modifiers |= modifier::SHIFT,
            "alt" | "option" | "opt" => c.modifiers |= modifier::ALT,
            "cmd" | "command" | "gui" | "super" | "meta" => c.modifiers |= modifier::GUI,
            "globe" | "fn" => c.globe = true,
            _ => c
                .keys
                .push(key_by_name(&lower).ok_or_else(|| format!("unknown key {part:?} in {s:?}"))?),
        }
    }
    if c.keys.is_empty() && c.consumer.is_none() && !c.globe && c.modifiers == 0 && c.button == 0 {
        return Err(format!("empty combo {s:?}"));
    }
    Ok(c)
}

fn key_by_name(name: &str) -> Option<u8> {
    let b = name.as_bytes();
    if b.len() == 1 {
        return match b[0] {
            c @ b'a'..=b'z' => Some(0x04 + c - b'a'),
            b'0' => Some(0x27),
            c @ b'1'..=b'9' => Some(0x1E + c - b'1'),
            _ => None,
        };
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()) {
        return (1..=12).contains(&n).then(|| 0x3A + n - 1);
    }
    Some(match name {
        "enter" | "return" => 0x28,
        "escape" | "esc" => 0x29,
        "backspace" => 0x2A,
        "tab" => 0x2B,
        "space" => 0x2C,
        "delete" => 0x4C,
        "home" => 0x4A,
        "end" => 0x4D,
        "pageup" => 0x4B,
        "pagedown" => 0x4E,
        "right" => 0x4F,
        "left" => 0x50,
        "down" => 0x51,
        "up" => 0x52,
        _ => return None,
    })
}

/// Usage and modifiers that produce `ch` with the Apple German layout on iOS.
pub fn german_char(ch: char) -> Option<(u8, u8)> {
    const S: u8 = modifier::SHIFT;
    const A: u8 = modifier::ALT;
    let lower = ch.to_lowercase().next()?;
    let shift = if ch.is_uppercase() { S } else { 0 };
    let letter = match lower {
        'y' => Some(0x1D),
        'z' => Some(0x1C),
        'ü' => Some(0x2F),
        'ö' => Some(0x33),
        'ä' => Some(0x34),
        c @ 'a'..='x' => Some(0x04 + (c as u8 - b'a')),
        _ => None,
    };
    if let Some(u) = letter {
        return Some((u, shift));
    }
    Some(match ch {
        '1'..='9' => (0x1E + (ch as u8 - b'1'), 0),
        '0' => (0x27, 0),
        '!' => (0x1E, S),
        '"' => (0x1F, S),
        '§' => (0x20, S),
        '$' => (0x21, S),
        '%' => (0x22, S),
        '&' => (0x23, S),
        '/' => (0x24, S),
        '(' => (0x25, S),
        ')' => (0x26, S),
        '=' => (0x27, S),
        'ß' => (0x2D, 0),
        '?' => (0x2D, S),
        '+' => (0x30, 0),
        '*' => (0x30, S),
        '#' => (0x32, 0),
        '\'' => (0x32, S),
        ',' => (0x36, 0),
        ';' => (0x36, S),
        '.' => (0x37, 0),
        ':' => (0x37, S),
        '-' => (0x38, 0),
        '_' => (0x38, S),
        '<' => (0x64, 0),
        '>' => (0x64, S),
        '@' => (0x0F, A),
        '€' => (0x08, A),
        ' ' => (0x2C, 0),
        '\n' => (0x28, 0),
        '\t' => (0x2B, 0),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_positions() {
        // Physical keys where a German keyboard prints the character.
        assert_eq!(usage(KeyCode::Semicolon), Some(0x33)); // ö
        assert_eq!(usage(KeyCode::Quote), Some(0x34)); // ä
        assert_eq!(usage(KeyCode::BracketLeft), Some(0x2F)); // ü
        assert_eq!(usage(KeyCode::Minus), Some(0x2D)); // ß
        assert_eq!(usage(KeyCode::KeyY), Some(0x1C)); // DE z
        assert_eq!(usage(KeyCode::IntlBackslash), Some(0x64)); // <
    }

    #[test]
    fn german_text() {
        assert_eq!(german_char('z'), Some((0x1C, 0)));
        assert_eq!(german_char('Y'), Some((0x1D, modifier::SHIFT)));
        assert_eq!(german_char('Ä'), Some((0x34, modifier::SHIFT)));
        assert_eq!(german_char('ß'), Some((0x2D, 0)));
        assert_eq!(german_char('?'), Some((0x2D, modifier::SHIFT)));
        assert_eq!(german_char('@'), Some((0x0F, modifier::ALT)));
        assert_eq!(german_char('-'), Some((0x38, 0)));
        assert_eq!(german_char('∑'), None);
    }

    #[test]
    fn combos() {
        let c = parse_combo("cmd+shift+3").unwrap();
        assert_eq!(
            (c.modifiers, c.keys.as_slice()),
            (modifier::GUI | modifier::SHIFT, &[0x20][..])
        );
        let c = parse_combo("globe+Up").unwrap();
        assert!(c.globe);
        assert_eq!(c.keys, vec![0x52]);
        assert_eq!(parse_combo("consumer:0xE9").unwrap().consumer, Some(0xE9));
        assert_eq!(parse_combo("cmd+space").unwrap().keys, vec![0x2C]);
        assert_eq!(parse_combo("button:4").unwrap().button, 0x08);
        assert!(parse_combo("button:6").is_err());
        assert!(parse_combo("cmd+nope").is_err());
        assert!(parse_combo("").is_err());
    }
}
