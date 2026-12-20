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

/// Zoom con velocidad elegida: p de 0 (lo más lento) a 7. El de arriba usa
/// la velocidad estándar de la cámara.
pub fn zoom_tele_speed(p: u8) -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x07, 0x20 | p.min(7), 0xff]
}

pub fn zoom_wide_speed(p: u8) -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x07, 0x30 | p.min(7), 0xff]
}

/// Zoom despacio, para la cámara que está al aire.
pub const ZOOM_SPEED_GENTLE: u8 = 1;

pub fn zoom_stop() -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x07, 0x00, 0xff]
}

/// Enfoque (José, 2026-12-20: «falló el autofocus, empezó a regularse y
/// perdió el foco completamente»). Bytes de la lista VISCA de PTZOptics
/// (downloads.ptzoptics.com/docs/visca-api, CAM_Focus y CAM_AFSensitivity).
/// Enfoque automático.
pub fn focus_auto() -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x38, 0x02, 0xff]
}

/// Enfoque manual: la cámara deja de buscar foco y queda donde está.
pub fn focus_manual() -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x38, 0x03, 0xff]
}

/// Enfoca una vez y se queda en manual («Snap Focus» de PTZOptics).
pub fn focus_snap() -> Vec<u8> {
    vec![0x81, 0x01, 0x04, 0x38, 0x04, 0xff]
}

/// Sensibilidad del enfoque automático: cuánto cambio hace falta para que
/// vuelva a buscar foco. `Low` busca menos (no se pone a regularse por
/// cualquier cosa que pase delante o por el zoom).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfSensitivity {
    #[allow(dead_code)]
    High,
    Normal,
    Low,
}

pub fn af_sensitivity(s: AfSensitivity) -> Vec<u8> {
    let p = match s {
        AfSensitivity::High => 0x01,
        AfSensitivity::Normal => 0x02,
        AfSensitivity::Low => 0x03,
    };
    vec![0x81, 0x01, 0x04, 0x58, p, 0xff]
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

/// Velocidad con la que la cámara va a una posición guardada ("Preset Speed
/// Direct" de la lista VISCA de PTZOptics G2): 0x01 lento … 0x18 rápido. Es
/// un ajuste de la cámara, no de una orden: queda puesto para las siguientes,
/// así que la app lo manda antes de cada `recall_preset`. Los modelos viejos
/// pueden no entenderlo (contestan error de sintaxis y van a su velocidad).
pub fn preset_speed(speed: u8) -> Vec<u8> {
    vec![0x81, 0x01, 0x06, 0x01, speed.clamp(0x01, 0x18), 0xff]
}

/// Ir a una posición como siempre.
pub const PRESET_SPEED_NORMAL: u8 = 0x18;
/// Ir despacio: Shift + número, el modo Suave y el plan B (que pasa con la
/// cámara quizá al aire). Sin calibrar con la cámara de la iglesia.
pub const PRESET_SPEED_GENTLE: u8 = 0x06;

/// Apaga el seguimiento automático propio de las PTZOptics que lo traen.
/// Mientras está encendido la cámara contesta "no ejecutable" (`90 6x 41 FF`)
/// al joystick, al zoom y a Inicio.
pub fn own_tracking_off() -> Vec<u8> {
    vec![0x81, 0x0a, 0x11, 0x54, 0x03, 0xff]
}

pub fn set_preset(preset: u8) -> Vec<u8> {
    let p = preset.min(254);
    vec![0x81, 0x01, 0x04, 0x3f, 0x01, p, 0xff]
}

/// Pregunta en qué posición está el zoom. Responde `90 50 0p 0q 0r 0s FF`.
/// Lleva el zoom a una posición (CAM_Zoom Direct, `81 01 04 47 0p 0q 0r 0s
/// FF`, como la respuesta de `zoom_inquiry`). Para volver a una versión
/// anterior de una posición guardada.
pub fn zoom_direct(zoom: u16) -> Vec<u8> {
    vec![
        0x81,
        0x01,
        0x04,
        0x47,
        (zoom >> 12) as u8 & 0x0f,
        (zoom >> 8) as u8 & 0x0f,
        (zoom >> 4) as u8 & 0x0f,
        zoom as u8 & 0x0f,
        0xff,
    ]
}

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

/// Pregunta dónde están el pan y el tilt. Responde
/// `90 50 0p 0p 0p 0p 0t 0t 0t 0t FF` (cada posición en 4 nibbles, con signo).
pub fn pan_tilt_inquiry() -> Vec<u8> {
    vec![0x81, 0x09, 0x06, 0x12, 0xff]
}

/// Pan y tilt (posiciones con signo de la cámara) de una respuesta a
/// `pan_tilt_inquiry`.
pub fn parse_pan_tilt_position(reply: &[u8]) -> Option<(i16, i16)> {
    match reply {
        [0x90, 0x50, p @ .., 0xff] if p.len() == 8 => {
            let word = |n: &[u8]| {
                n.iter().fold(0u16, |acc, b| (acc << 4) | u16::from(b & 0x0f)) as i16
            };
            Some((word(&p[..4]), word(&p[4..])))
        }
        _ => None,
    }
}

/// Ir a una posición absoluta de pan y tilt (`81 01 06 02 VV WW 0Y 0Y 0Y 0Y
/// 0Z 0Z 0Z 0Z FF`), a velocidad `pan_speed` (1-24) y `tilt_speed` (1-20).
pub fn pan_tilt_absolute(pan_speed: u8, tilt_speed: u8, pan: i16, tilt: i16) -> Vec<u8> {
    let nibbles = |v: i16| {
        let v = v as u16;
        [(v >> 12) as u8 & 0x0f, (v >> 8) as u8 & 0x0f, (v >> 4) as u8 & 0x0f, v as u8 & 0x0f]
    };
    let mut cmd = vec![0x81, 0x01, 0x06, 0x02, pan_speed.clamp(1, 24), tilt_speed.clamp(1, 20)];
    cmd.extend(nibbles(pan));
    cmd.extend(nibbles(tilt));
    cmd.push(0xff);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{:02x}", x)).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn zoom_con_velocidad() {
        assert_eq!(hex(&zoom_tele_speed(1)), "81 01 04 07 21 ff");
        assert_eq!(hex(&zoom_wide_speed(1)), "81 01 04 07 31 ff");
        assert_eq!(hex(&zoom_tele_speed(9)), "81 01 04 07 27 ff", "p llega hasta 7");
    }

    #[test]
    fn velocidad_de_posiciones() {
        assert_eq!(hex(&preset_speed(PRESET_SPEED_GENTLE)), "81 01 06 01 06 ff");
        assert_eq!(hex(&preset_speed(PRESET_SPEED_NORMAL)), "81 01 06 01 18 ff");
        assert_eq!(hex(&preset_speed(0)), "81 01 06 01 01 ff");
        assert_eq!(hex(&preset_speed(0x30)), "81 01 06 01 18 ff");
    }

    #[test]
    fn apagar_el_seguimiento_propio() {
        assert_eq!(hex(&own_tracking_off()), "81 0a 11 54 03 ff");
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
    fn zoom_a_una_posicion() {
        assert_eq!(hex(&zoom_direct(0x1234)), "81 01 04 47 01 02 03 04 ff");
        // Lo que contesta la cámara, de vuelta a la misma posición.
        let z = parse_zoom_position(&[0x90, 0x50, 0x02, 0x00, 0x00, 0x0a, 0xff]).unwrap();
        assert_eq!(hex(&zoom_direct(z)), "81 01 04 47 02 00 00 0a ff");
    }

    #[test]
    fn enfoque() {
        assert_eq!(hex(&focus_auto()), "81 01 04 38 02 ff");
        assert_eq!(hex(&focus_manual()), "81 01 04 38 03 ff");
        assert_eq!(hex(&focus_snap()), "81 01 04 38 04 ff");
        assert_eq!(hex(&af_sensitivity(AfSensitivity::High)), "81 01 04 58 01 ff");
        assert_eq!(hex(&af_sensitivity(AfSensitivity::Normal)), "81 01 04 58 02 ff");
        assert_eq!(hex(&af_sensitivity(AfSensitivity::Low)), "81 01 04 58 03 ff");
    }

    #[test]
    fn posicion_de_pan_y_tilt() {
        assert_eq!(hex(&pan_tilt_inquiry()), "81 09 06 12 ff");
        // Pan 0x0123 a la derecha, tilt -16 (0xfff0).
        let reply = [0x90, 0x50, 0x00, 0x01, 0x02, 0x03, 0x0f, 0x0f, 0x0f, 0x00, 0xff];
        assert_eq!(parse_pan_tilt_position(&reply), Some((0x0123, -16)));
        // La respuesta del zoom (4 nibbles) o un error no son esto.
        assert_eq!(parse_pan_tilt_position(&[0x90, 0x50, 0x01, 0x00, 0x07, 0x02, 0xff]), None);
        assert_eq!(parse_pan_tilt_position(&[0x90, 0x61, 0x41, 0xff]), None);
    }

    #[test]
    fn ir_a_una_posicion() {
        assert_eq!(
            hex(&pan_tilt_absolute(12, 10, 0x0123, -16)),
            "81 01 06 02 0c 0a 00 01 02 03 0f 0f 0f 00 ff"
        );
        // Velocidades fuera de rango se recortan.
        assert_eq!(hex(&pan_tilt_absolute(0, 99, 0, 0)), "81 01 06 02 01 14 00 00 00 00 00 00 00 00 ff");
        // Ida y vuelta.
        let cmd = pan_tilt_absolute(5, 5, -1234, 567);
        let mut reply = vec![0x90, 0x50];
        reply.extend(&cmd[6..14]);
        reply.push(0xff);
        assert_eq!(parse_pan_tilt_position(&reply), Some((-1234, 567)));
    }

    #[test]
    fn speeds_are_clamped() {
        // 99 > 24 → debe cerrar a 24
        let cmd = pan_tilt(PtzDirection::Up, 99, 99);
        assert_eq!(cmd[4], 24);
        assert_eq!(cmd[5], 20);
    }
}
