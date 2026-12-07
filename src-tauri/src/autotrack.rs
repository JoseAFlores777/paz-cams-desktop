//! Auto-tracking: recibe offsets normalizados del tracker y manda comandos VISCA
//! para mantener el objeto centrado.
//!
//! Implementa un controlador proporcional simple con zona muerta y rate-limiting,
//! para que la cámara siga al sujeto sin oscilaciones bruscas.

use crate::db::Camera;
use crate::tracker::TrackerMessage;
use crate::visca::{pan_tilt, pan_tilt_stop, PtzDirection};
use crate::visca_client;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEAD_ZONE: f32 = 0.10; // ±10% del centro: no movemos
const MAX_SPEED_PAN: u8 = 14;
const MAX_SPEED_TILT: u8 = 12;
const MIN_INTERVAL: Duration = Duration::from_millis(120); // anti-flood VISCA

#[derive(Default)]
struct State {
    last_command: Option<Instant>,
    last_direction: Option<PtzDirection>,
}

#[derive(Clone, Default)]
pub struct AutoTracker {
    /// camera.id -> state
    states: Arc<Mutex<HashMap<String, State>>>,
}

impl AutoTracker {
    pub async fn handle(&self, msg: &TrackerMessage, cameras: &[Camera]) {
        let TrackerMessage::TrackOffset {
            camera_slug, dx, dy,
        } = msg
        else {
            return;
        };

        let Some(camera) = cameras.iter().find(|c| &c.slug == camera_slug) else {
            return;
        };

        if !camera.tracking_enabled || !camera.ptz_enabled {
            return;
        }

        // Rate-limit por cámara
        let now = Instant::now();
        {
            let mut states = self.states.lock();
            let st = states.entry(camera.id.clone()).or_default();
            if let Some(last) = st.last_command {
                if now.duration_since(last) < MIN_INTERVAL {
                    return;
                }
            }
            st.last_command = Some(now);
        }

        let abs_dx = dx.abs();
        let abs_dy = dy.abs();

        // Si está dentro de la zona muerta -> stop
        if abs_dx < DEAD_ZONE && abs_dy < DEAD_ZONE {
            let mut states = self.states.lock();
            if let Some(st) = states.get_mut(&camera.id) {
                if st.last_direction.is_some() {
                    st.last_direction = None;
                    let cmd = pan_tilt_stop();
                    let ip = camera.ip_address.clone();
                    let port = camera.visca_port;
                    tokio::spawn(async move {
                        let _ = visca_client::send(&ip, port, &cmd).await;
                    });
                }
            }
            return;
        }

        // Dirección dominante o diagonal
        let direction = pick_direction(*dx, *dy);

        // Velocidad proporcional al offset (lineal). Más lejos del centro = más rápido.
        let pan_speed = (abs_dx * MAX_SPEED_PAN as f32).round().clamp(2.0, MAX_SPEED_PAN as f32) as u8;
        let tilt_speed = (abs_dy * MAX_SPEED_TILT as f32).round().clamp(2.0, MAX_SPEED_TILT as f32) as u8;

        {
            let mut states = self.states.lock();
            let st = states.entry(camera.id.clone()).or_default();
            st.last_direction = Some(direction);
        }

        let cmd = pan_tilt(direction, pan_speed, tilt_speed);
        let ip = camera.ip_address.clone();
        let port = camera.visca_port;
        tokio::spawn(async move {
            if let Err(e) = visca_client::send(&ip, port, &cmd).await {
                log::warn!("Auto-track VISCA send falló: {}", e);
            }
        });
    }
}

fn pick_direction(dx: f32, dy: f32) -> PtzDirection {
    // El centro de la cámara está en (0, 0). Si dx > 0 -> objeto a la derecha del centro
    // (la cámara debe paneear a la derecha). dy > 0 -> objeto abajo (cámara abajo).
    let threshold = DEAD_ZONE;
    let horiz = if dx > threshold {
        Some(true) // right
    } else if dx < -threshold {
        Some(false) // left
    } else {
        None
    };
    let vert = if dy > threshold {
        Some(true) // down
    } else if dy < -threshold {
        Some(false) // up
    } else {
        None
    };

    match (horiz, vert) {
        (Some(true), Some(true)) => PtzDirection::DownRight,
        (Some(true), Some(false)) => PtzDirection::UpRight,
        (Some(false), Some(true)) => PtzDirection::DownLeft,
        (Some(false), Some(false)) => PtzDirection::UpLeft,
        (Some(true), None) => PtzDirection::Right,
        (Some(false), None) => PtzDirection::Left,
        (None, Some(true)) => PtzDirection::Down,
        (None, Some(false)) => PtzDirection::Up,
        (None, None) => PtzDirection::Right, // unreachable por dead zone check arriba
    }
}
