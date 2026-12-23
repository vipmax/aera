//! VT100/xterm mouse and keyboard escape-sequence encoders.

use gpui::KeyDownEvent;

use crate::screen::MouseFormat;

/// Mouse button identifiers for VT/xterm mouse reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermMouseButton {
    Left = 0,
    Middle = 1,
    Right = 2,
    Release = 3,
    WheelUp = 64,
    WheelDown = 65,
}

/// Mouse interaction type for VT/xterm mouse reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermMouseEventType {
    Press,
    Release,
    Drag,
    Move,
}

/// Encodes a mouse event into X10 or SGR (`?1006`) escape sequence bytes.
pub fn encode_mouse_event(
    button: TermMouseButton,
    event_type: TermMouseEventType,
    modifiers: gpui::Modifiers,
    col_1based: usize,
    row_1based: usize,
    format: MouseFormat,
) -> Option<Vec<u8>> {
    let col = col_1based.max(1);
    let row = row_1based.max(1);
    let mut code = button as usize;
    match event_type {
        TermMouseEventType::Drag => code += 32,
        TermMouseEventType::Move => code = 35,
        TermMouseEventType::Press | TermMouseEventType::Release => {}
    }
    if modifiers.shift {
        code += 4;
    }
    if modifiers.alt {
        code += 8;
    }
    if modifiers.control {
        code += 16;
    }

    match format {
        MouseFormat::Sgr => {
            let term = if event_type == TermMouseEventType::Release {
                'm'
            } else {
                'M'
            };
            Some(format!("\x1b[<{code};{col};{row}{term}").into_bytes())
        }
        MouseFormat::X10 => {
            if col > 223 || row > 223 {
                return None;
            }
            let btn_byte = if event_type == TermMouseEventType::Release {
                35u8
            } else {
                u8::try_from((32 + code).min(255)).unwrap_or(35)
            };
            Some(vec![
                0x1b,
                b'[',
                b'M',
                btn_byte,
                u8::try_from(32 + col).unwrap_or(255),
                u8::try_from(32 + row).unwrap_or(255),
            ])
        }
    }
}

/// Encodes a GPUI [`KeyDownEvent`] into VT100/xterm bytes.
pub fn encode_key_event(event: &KeyDownEvent, application_cursor_keys: bool) -> Option<Vec<u8>> {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;

    // Let Cmd+ shortcuts be handled by the view (copy/paste/clear/etc.), except
    // macOS line-editing shortcuts: Cmd+Backspace (Ctrl+U), Cmd+Delete (Ctrl+K),
    // Cmd+Left (Ctrl+A), and Cmd+Right (Ctrl+E).
    if mods.platform {
        #[cfg(target_os = "macos")]
        if !mods.control && !mods.alt && !mods.shift {
            match ks.key.as_str() {
                "backspace" => return Some(vec![0x15]),
                "delete" => return Some(vec![0x0b]),
                "left" => return Some(vec![0x01]),
                "right" => return Some(vec![0x05]),
                _ => {}
            }
        }
        return None;
    }

    if mods.control {
        let key_lower = ks.key.to_ascii_lowercase();
        if key_lower.len() == 1 {
            let b = key_lower.as_bytes()[0];
            if b.is_ascii_lowercase() {
                return Some(vec![b - b'a' + 1]);
            }
            match b {
                b'[' => return Some(vec![0x1b]),
                b'\\' => return Some(vec![0x1c]),
                b']' => return Some(vec![0x1d]),
                b'^' | b'6' => return Some(vec![0x1e]),
                b'_' | b'-' => return Some(vec![0x1f]),
                b' ' => return Some(vec![0x00]),
                _ => {}
            }
        }
    }

    let mod_param =
        1 + u8::from(mods.shift) + (u8::from(mods.alt) << 1) + (u8::from(mods.control) << 2);

    let ss3_or_csi = |ch: u8| -> Vec<u8> {
        if mod_param > 1 {
            format!("\x1b[1;{mod_param}{}", ch as char).into_bytes()
        } else if application_cursor_keys {
            vec![0x1b, b'O', ch]
        } else {
            vec![0x1b, b'[', ch]
        }
    };

    match ks.key.as_str() {
        "enter" => return Some(vec![b'\r']),
        "backspace" => {
            if mods.control && !mods.alt {
                return Some(vec![0x17]);
            }
            if mods.alt {
                return Some(vec![0x1b, 0x7f]);
            }
            return Some(vec![0x7f]);
        }
        "tab" => {
            if mods.shift {
                return Some(b"\x1b[Z".to_vec());
            }
            return Some(vec![b'\t']);
        }
        "escape" => return Some(vec![0x1b]),
        "up" => return Some(ss3_or_csi(b'A')),
        "down" => return Some(ss3_or_csi(b'B')),
        "right" => {
            if mods.alt && !mods.control && !mods.shift {
                return Some(b"\x1bf".to_vec());
            }
            return Some(ss3_or_csi(b'C'));
        }
        "left" => {
            if mods.alt && !mods.control && !mods.shift {
                return Some(b"\x1bb".to_vec());
            }
            return Some(ss3_or_csi(b'D'));
        }
        "home" => {
            if mod_param > 1 {
                return Some(format!("\x1b[1;{mod_param}H").into_bytes());
            }
            return Some(b"\x1b[H".to_vec());
        }
        "end" => {
            if mod_param > 1 {
                return Some(format!("\x1b[1;{mod_param}F").into_bytes());
            }
            return Some(b"\x1b[F".to_vec());
        }
        "delete" => {
            if mods.alt && !mods.control && !mods.shift {
                return Some(b"\x1bd".to_vec());
            }
            if mod_param > 1 {
                return Some(format!("\x1b[3;{mod_param}~").into_bytes());
            }
            return Some(b"\x1b[3~".to_vec());
        }
        "pageup" => return Some(b"\x1b[5~".to_vec()),
        "pagedown" => return Some(b"\x1b[6~".to_vec()),
        "space" => {
            if mods.alt {
                return Some(vec![0x1b, b' ']);
            }
            return Some(vec![b' ']);
        }
        _ => {}
    }

    if let Some(ch) = &ks.key_char {
        let mut bytes = Vec::new();
        if mods.alt {
            bytes.push(0x1b);
        }
        bytes.extend_from_slice(ch.as_bytes());
        return Some(bytes);
    }

    None
}
