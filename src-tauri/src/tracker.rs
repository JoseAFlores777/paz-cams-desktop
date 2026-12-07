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
use tauri::path::BaseDirectory;
use tauri::{AppHandle, Emitter, Manager};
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

        let rtsp_path = tracking_rtsp_path(&camera.rtsp_path);
        let rtsp_url = build_rtsp_url(camera, rtsp_path);
        log::info!("Lanzando tracker para {} (stream {})", camera.slug, rtsp_path);

        // El modelo viaja con la app (bundle.resources). Sin --model el
        // tracker intenta bajarlo de internet a su carpeta de trabajo.
        let model = self
            .app
            .path()
            .resolve("yolov8n.pt", BaseDirectory::Resource)
            .context("No se pudo ubicar la carpeta de recursos de la app")?;
        if !model.exists() {
            anyhow::bail!(
                "Falta el modelo de detección en {}. Corre scripts/fetch-model.sh y vuelve a compilar.",
                model.display()
            );
        }
        let model = model.to_string_lossy().into_owned();
        // Una app abierta desde Finder trabaja en "/", donde no se puede
        // escribir; cualquier archivo que cree el tracker cae en app data.
        let work_dir = self
            .app
            .path()
            .app_data_dir()
            .context("No se pudo obtener app data dir")?;

        // El binario sidecar se llama "tracker" y Tauri lo resuelve según OS.
        // --tracking va siempre en 1: AutoTracker decide con el valor de la
        // base en cada mensaje, así activar el auto-tracking en Configuración
        // funciona sin reiniciar el tracker.
        let cmd = self
            .app
            .shell()
            .sidecar("tracker")
            .context("No se pudo encontrar sidecar 'tracker'. ¿Lo compilaste con PyInstaller?")?
            .current_dir(work_dir)
            .args([
                "--slug",
                &camera.slug,
                "--rtsp",
                &rtsp_url,
                "--tracking",
                "1",
                "--model",
                &model,
            ]);

        // Tauri 2: spawn() devuelve (Receiver<CommandEvent>, CommandChild),
        // ya line-buffered por default. No necesitamos tocar Stdio.
        let (mut rx, child) = cmd
            .spawn()
            .context("No se pudo lanzar Python sidecar")?;

        // Se registra antes de leer su salida: si el proceso muere enseguida,
        // el aviso de Terminated tiene que encontrarlo para sacarlo del mapa.
        let pid = child.pid();
        self.inner.lock().processes.insert(id.clone(), child);

        let inner = self.inner.clone();
        let bus = self.inner.lock().bus.clone();
        let app = self.app.clone();
        let db = self.db.clone();
        let slug = camera.slug.clone();

        tokio::spawn(async move {
            let publish = |msg: TrackerMessage| {
                let _ = bus.send(msg.clone());
                let _ = app.emit("tracker-event", &msg);
            };
            let mut reported_error = false;
            while let Some(event) = rx.recv().await {
                match event {
                    CommandEvent::Stdout(bytes) => {
                        let raw = String::from_utf8_lossy(&bytes);
                        let line = raw.trim();
                        if line.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<TrackerMessage>(line) {
                            Ok(mut msg) => {
                                // tracker.py mete la URL RTSP completa en algunos
                                // errores; la interfaz los muestra, sin contraseña.
                                if let TrackerMessage::Error { message, .. } = &mut msg {
                                    *message = redact_rtsp_credentials(message);
                                    reported_error = true;
                                }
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
                                publish(msg);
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
                        // Solo se saca si sigue siendo este proceso: si lo
                        // detuvieron y arrancaron otro, el nuevo se queda.
                        {
                            let mut inner = inner.lock();
                            if inner.processes.get(&id).map(|c| c.pid()) == Some(pid) {
                                inner.processes.remove(&id);
                            }
                        }
                        if let Some(code) = payload.code.filter(|c| *c != 0) {
                            if !reported_error {
                                publish(TrackerMessage::Error {
                                    camera_slug: slug.clone(),
                                    message: format!("El detector se cerró inesperadamente (código {code})."),
                                });
                            }
                        }
                        publish(TrackerMessage::Stopped { camera_slug: slug.clone() });
                        break;
                    }
                    _ => {}
                }
            }
        });

        Ok(())
    }

    pub async fn stop(&self, camera_id: &str) -> Result<()> {
        let proc = self.inner.lock().processes.remove(camera_id);
        if let Some(child) = proc {
            terminate(child).await;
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

/// Cierra el tracker y el proceso Python que lanza.
///
/// El binario de PyInstaller (--onefile) es un lanzador que arranca Python
/// como proceso hijo. `CommandChild::kill` manda SIGKILL solo al lanzador:
/// el hijo quedaba huérfano, con la conexión RTSP abierta, usando CPU y
/// mandando detecciones por la misma tubería, así que la cámara seguía al
/// sujeto aunque se hubiera pulsado "Detener". Con SIGTERM el lanzador le
/// pasa la señal al hijo y tracker.py se cierra limpio.
#[cfg(unix)]
async fn terminate(child: CommandChild) {
    use std::time::Duration;

    let pid = child.pid() as libc::pid_t;
    // SAFETY: kill(2) solo recibe enteros; pid es el del lanzador que creamos.
    unsafe { libc::kill(pid, libc::SIGTERM) };
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        // SAFETY: la señal 0 solo pregunta si el proceso existe.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return;
        }
    }
    // No respondió en 3 s (p. ej. atorado abriendo el RTSP): a la fuerza,
    // primero los hijos y después el lanzador.
    log::warn!("El tracker {} no se cerró con SIGTERM; se fuerza", pid);
    if let Ok(out) = std::process::Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .output()
    {
        for hijo in String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.trim().parse::<libc::pid_t>().ok())
        {
            // SAFETY: igual que arriba.
            unsafe { libc::kill(hijo, libc::SIGKILL) };
        }
    }
    let _ = child.kill();
}

/// En Windows no hay SIGTERM: taskkill /T cierra el lanzador y sus hijos.
#[cfg(windows)]
async fn terminate(child: CommandChild) {
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &child.pid().to_string(), "/T", "/F"])
        .output();
    let _ = child.kill();
}

/// Stream que lee el tracker. En las PTZOptics `/1` es 1080p y `/2` es
/// 640x360. YOLO reduce la imagen a 640 px igual, así que con `/2` detecta lo
/// mismo; con `/1` el tracker no alcanza a decodificar los 30 cuadros por
/// segundo, se va atrasando y la cámara termina cortando la conexión.
/// El video de la interfaz (go2rtc) sigue usando `rtsp_path`.
fn tracking_rtsp_path(rtsp_path: &str) -> &str {
    if rtsp_path == "/1" {
        "/2"
    } else {
        rtsp_path
    }
}

fn build_rtsp_url(cam: &Camera, rtsp_path: &str) -> String {
    let auth = match (&cam.rtsp_user, &cam.rtsp_password) {
        (Some(u), Some(p)) if !u.is_empty() => format!("{}:{}@", u, p),
        _ => String::new(),
    };
    format!(
        "rtsp://{}{}:{}{}",
        auth, cam.ip_address, cam.rtsp_port, rtsp_path
    )
}

/// Cambia `rtsp://usuario:clave@host` por `rtsp://***@host` en un texto.
fn redact_rtsp_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("rtsp://") {
        let after = start + "rtsp://".len();
        out.push_str(&rest[..after]);
        rest = &rest[after..];
        let host_end = rest
            .find(|c: char| c == '/' || c.is_whitespace())
            .unwrap_or(rest.len());
        if let Some(at) = rest[..host_end].rfind('@') {
            out.push_str("***");
            rest = &rest[at..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn camara(user: Option<&str>, password: Option<&str>) -> Camera {
        Camera {
            id: "id".into(),
            slug: "cam".into(),
            name: "Cam".into(),
            location: "Sala".into(),
            ip_address: "192.168.0.19".into(),
            rtsp_port: 554,
            visca_port: 1259,
            rtsp_path: "/1".into(),
            rtsp_user: user.map(Into::into),
            rtsp_password: password.map(Into::into),
            ptz_enabled: true,
            tracking_enabled: false,
            active: true,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn el_tracker_lee_el_stream_secundario() {
        assert_eq!(tracking_rtsp_path("/1"), "/2");
        assert_eq!(tracking_rtsp_path("/2"), "/2");
        assert_eq!(tracking_rtsp_path("/live/main"), "/live/main");
    }

    #[test]
    fn url_rtsp_con_y_sin_credenciales() {
        assert_eq!(
            build_rtsp_url(&camara(None, None), "/2"),
            "rtsp://192.168.0.19:554/2"
        );
        assert_eq!(
            build_rtsp_url(&camara(Some("admin"), Some("clave")), "/2"),
            "rtsp://admin:clave@192.168.0.19:554/2"
        );
    }

    #[test]
    fn los_errores_no_muestran_la_contrasena() {
        assert_eq!(
            redact_rtsp_credentials("No se pudo abrir RTSP rtsp://admin:cl@ve@192.168.0.19:554/2"),
            "No se pudo abrir RTSP rtsp://***@192.168.0.19:554/2"
        );
        assert_eq!(
            redact_rtsp_credentials("rtsp://192.168.0.19:554/2 caído"),
            "rtsp://192.168.0.19:554/2 caído"
        );
        assert_eq!(redact_rtsp_credentials("Stream caído"), "Stream caído");
    }
}
