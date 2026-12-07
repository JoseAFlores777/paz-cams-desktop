//! Gestor del sidecar Python que hace detección + auto-tracking.
//!
//! Por cada cámara con tracking habilitado, se lanza un proceso Python
//! que lee RTSP, corre YOLOv8 y emite eventos JSON por stdout.
//! Los eventos se reenvían al frontend vía Tauri events.

use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tauri_plugin_shell::process::{CommandChild, CommandEvent};
use tauri_plugin_shell::ShellExt;
use tokio::sync::broadcast;

use crate::db::{Camera, DetectionEvent, Db};

/// Mensaje emitido por el Python sidecar (una línea JSON por mensaje).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TrackerMessage {
    Started { camera_slug: String },
    Detection {
        camera_slug: String,
        label: String,
        score: f32,
        // bbox normalizado (0..1) relativo al frame
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    TrackOffset {
        camera_slug: String,
        // offset normalizado (-1..1) del centro del objeto al centro del frame
        dx: f32,
        dy: f32,
    },
    Error { camera_slug: String, message: String },
    Stopped { camera_slug: String },
}

#[derive(Clone)]
pub struct TrackerManager {
    inner: Arc<Mutex<Inner>>,
    db: Db,
    app: AppHandle,
}

struct Inner {
    /// camera.id -> CommandChild (de tauri-plugin-shell)
    processes: HashMap<String, CommandChild>,
    /// canal interno para distribución
    bus: broadcast::Sender<TrackerMessage>,
}

impl TrackerManager {
    pub fn new(app: AppHandle, db: Db) -> Self {
        let (tx, _rx) = broadcast::channel(256);
        Self {
            inner: Arc::new(Mutex::new(Inner {
                processes: HashMap::new(),
                bus: tx,
            })),
            db,
            app,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TrackerMessage> {
        self.inner.lock().bus.subscribe()
    }

    pub async fn start(&self, camera: &Camera) -> Result<()> {
        let id = camera.id.clone();
        if self.inner.lock().processes.contains_key(&id) {
            log::info!("Tracker para {} ya está corriendo", camera.slug);
            return Ok(());
        }

        let rtsp_url = build_rtsp_url(camera);
        log::info!("Lanzando tracker para {} en {}", camera.slug, rtsp_url);

        // El binario sidecar se llama "tracker" y Tauri lo resuelve según OS.
        let cmd = self
            .app
            .shell()
            .sidecar("tracker")
            .context("No se pudo encontrar sidecar 'tracker'. ¿Lo compilaste con PyInstaller?")?
            .args([
                "--slug",
                &camera.slug,
                "--rtsp",
                &rtsp_url,
                "--tracking",
                if camera.tracking_enabled { "1" } else { "0" },
            ]);

        // Tauri 2: spawn() devuelve (Receiver<CommandEvent>, CommandChild),
        // ya line-buffered por default. No necesitamos tocar Stdio.
        let (mut rx, child) = cmd
            .spawn()
            .context("No se pudo lanzar Python sidecar")?;

        let bus = self.inner.lock().bus.clone();
        let app = self.app.clone();
        let db = self.db.clone();
        let slug = camera.slug.clone();

        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                match event {
                    CommandEvent::Stdout(bytes) => {
                        let raw = String::from_utf8_lossy(&bytes);
                        let line = raw.trim();
                        if line.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<TrackerMessage>(line) {
                            Ok(msg) => {
                                if let TrackerMessage::Detection {
                                    camera_slug, label, score, x, y, w, h,
                                } = &msg
                                {
                                    let _ = db.create_event(DetectionEvent {
                                        id: String::new(),
                                        camera_slug: camera_slug.clone(),
                                        label: label.clone(),
                                        start_time: chrono::Utc::now(),
                                        end_time: None,
                                        top_score: *score,
                                        bbox_x: *x,
                                        bbox_y: *y,
                                        bbox_w: *w,
                                        bbox_h: *h,
                                        snapshot_path: None,
                                        clip_path: None,
                                    });
                                }
                                let _ = bus.send(msg.clone());
                                let _ = app.emit("tracker-event", &msg);
                            }
                            Err(e) => {
                                log::warn!("[{}] línea no parseable: {} ({})", slug, line, e);
                            }
                        }
                    }
                    CommandEvent::Stderr(bytes) => {
                        let line = String::from_utf8_lossy(&bytes);
                        log::debug!("[tracker:{}] {}", slug, line.trim());
                    }
                    CommandEvent::Error(err) => {
                        log::warn!("[tracker:{}] error: {}", slug, err);
                    }
                    CommandEvent::Terminated(payload) => {
                        log::info!(
                            "[tracker:{}] terminado (code={:?}, signal={:?})",
                            slug, payload.code, payload.signal
                        );
                        break;
                    }
                    _ => {}
                }
            }
        });

        self.inner.lock().processes.insert(id, child);
        Ok(())
    }

    pub async fn stop(&self, camera_id: &str) -> Result<()> {
        let proc = self.inner.lock().processes.remove(camera_id);
        if let Some(child) = proc {
            // CommandChild::kill consume self
            let _ = child.kill();
            log::info!("Tracker {} detenido", camera_id);
        }
        Ok(())
    }

    pub async fn stop_all(&self) {
        let ids: Vec<String> = self.inner.lock().processes.keys().cloned().collect();
        for id in ids {
            let _ = self.stop(&id).await;
        }
    }

    pub fn is_running(&self, camera_id: &str) -> bool {
        self.inner.lock().processes.contains_key(camera_id)
    }
}

fn build_rtsp_url(cam: &Camera) -> String {
    let auth = match (&cam.rtsp_user, &cam.rtsp_password) {
        (Some(u), Some(p)) if !u.is_empty() => format!("{}:{}@", u, p),
        _ => String::new(),
    };
    format!(
        "rtsp://{}{}:{}{}",
        auth, cam.ip_address, cam.rtsp_port, cam.rtsp_path
    )
}
