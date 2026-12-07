//! VISCA over IP command builder for PTZOptics cameras.
//!
//! PTZOptics expone VISCA via UDP/1259. Estructura: 8x 01 ... FF
//! (x = camera ID, siempre 1 en PTZOptics IP).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PtzDirection {
    Up,
    Down,
    Left,
    Right,
    UpLeft,
    UpRight,
    DownLeft,
    DownRight,
}

pub fn power_on() -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x00, 0x02, 0xff]
}

pub fn power_off() -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x00, 0x03, 0xff]
}

pub fn zoom_tele() -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x07, 0x02, 0xff]
}

pub fn zoom_wide() -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x07, 0x03, 0xff]
}

pub fn zoom_stop() -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x07, 0x00, 0xff]
}

pub fn pan_tilt_home() -> Vec<u8> {
    vec![0x81, 0x01, 0x06, 0x04, 0xff]
}

pub fn pan_tilt_stop() -> Vec<u8> {
    vec![0x81, 0x01, 0x06, 0x01, 0x00, 0x00, 0x03, 0x03, 0xff]
}

/// Pan/tilt con velocidades. pan: 1-24, tilt: 1-20.
pub fn pan_tilt(direction: PtzDirection, pan_speed: u8, tilt_speed: u8) -> Vec<u8> {
    let (pan_dir, tilt_dir) = match direction {
        PtzDirection::Left => (0x01, 0x03),
        PtzDirection::Right => (0x02, 0x03),
        PtzDirection::Up => (0x03, 0x01),
        PtzDirection::Down => (0x03, 0x02),
        PtzDirection::UpLeft => (0x01, 0x01),
        PtzDirection::UpRight => (0x02, 0x01),
        PtzDirection::DownLeft => (0x01, 0x02),
        PtzDirection::DownRight => (0x02, 0x02),
    };
    let pan = pan_speed.clamp(1, 24);
    let tilt = tilt_speed.clamp(1, 20);
    vec![0x81, 0x01, 0x06, 0x01, pan, tilt, pan_dir, tilt_dir, 0xff]
}

pub fn recall_preset(preset: u8) -> Vec<u8> {
    let p = preset.min(254);
    vec![0x81, 0x01, 0x04, 0x3f, 0x02, p, 0xff]
}

pub fn set_preset(preset: u8) -> Vec<u8> {
    let p = preset.min(254);
    vec![0x81, 0x01, 0x04, 0x3f, 0x01, p, 0xff]
}

/// Pregunta en qué posición está el zoom. Responde `90 50 0p 0q 0r 0s FF`.
pub fn zoom_inquiry() -> Vec<u8> {
    vec![0x81, 0x09, 0x04, 0x47, 0xff]
}

/// Posición del zoom (0x0000 abierto … 0x4000 cerrado en la PTZOptics de
/// prueba) de una respuesta a `zoom_inquiry`.
pub fn parse_zoom_position(reply: &[u8]) -> Option<u16> {
    match reply {
        [0x90, 0x50, p, q, r, s, 0xff] => Some(
            (u16::from(p & 0x0f) << 12)
                | (u16::from(q & 0x0f) << 8)
                | (u16::from(r & 0x0f) << 4)
                | u16::from(s & 0x0f),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{:02x}", x)).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn power_on_bytes() {
        assert_eq!(hex(&power_on()), "81 01 04 00 02 ff");
    }

    #[test]
    fn move_up_speed16() {
        assert_eq!(hex(&pan_tilt(PtzDirection::Up, 0x10, 0x10)), "81 01 06 01 10 10 03 01 ff");
    }

    #[test]
    fn move_right() {
        assert_eq!(hex(&pan_tilt(PtzDirection::Right, 0x10, 0x10)), "81 01 06 01 10 10 02 03 ff");
    }

    #[test]
    fn pt_stop() {
        assert_eq!(hex(&pan_tilt_stop()), "81 01 06 01 00 00 03 03 ff");
    }

    #[test]
    fn recall_5() {
        assert_eq!(hex(&recall_preset(5)), "81 01 04 3f 02 05 ff");
    }

    #[test]
    fn zoom_inquiry_bytes() {
        assert_eq!(hex(&zoom_inquiry()), "81 09 04 47 ff");
    }

    #[test]
    fn lee_la_posicion_del_zoom() {
        assert_eq!(parse_zoom_position(&[0x90, 0x50, 0x01, 0x00, 0x07, 0x02, 0xff]), Some(0x1072));
        // Un error ("no ejecutable") o un ACK no son una posición.
        assert_eq!(parse_zoom_position(&[0x90, 0x61, 0x41, 0xff]), None);
        assert_eq!(parse_zoom_position(&[0x90, 0x41, 0xff]), None);
    }

    #[test]
    fn speeds_are_clamped() {
        // 99 > 24 → debe cerrar a 24
        let cmd = pan_tilt(PtzDirection::Up, 99, 99);
        assert_eq!(cmd[4], 24);
        assert_eq!(cmd[5], 20);
    }
}
