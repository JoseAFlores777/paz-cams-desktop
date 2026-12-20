//! Gestor del detector (tracker.py empaquetado con PyInstaller).
//!
//! Por cada cámara se lanza un proceso que lee RTSP, corre YOLOv8 con
//! BoT-SORT y emite mensajes JSON por stdout: las personas que ve, cada una
//! con un número fijo. Los mensajes van a `AutoTracker` (que mueve la cámara
//! hacia quien el operador eligió) y a la interfaz (evento "tracker-event").

use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::path::BaseDirectory;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_shell::process::{CommandChild, CommandEvent};
use tauri_plugin_shell::ShellExt;
use tokio::sync::broadcast;

use crate::db::{Camera, DetectionEvent, Db, OverviewCamera};
use crate::overview::OVERVIEW_SLUG;

/// Una persona u objeto en un cuadro, con el número que le dio BoT-SORT.
/// La caja va normalizada (0..1) respecto al cuadro.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackObject {
    pub id: u32,
    pub label: String,
    pub score: f32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Colores de la ropa (histograma que suma 1, ver `look_of` en
    /// tracker.py), para reconocer a alguien después de un cruce. No va a la
    /// interfaz.
    #[serde(default, skip_serializing)]
    pub look: Option<Vec<f32>>,
    /// La misma ropa, pero suponiendo que la caja es solo la parte de arriba
    /// de la persona (detrás del púlpito se le ve del pecho para arriba). Solo
    /// en cajas anchas para alguien de pie (ver `cut_off` en tracker.py).
    #[serde(default, skip_serializing)]
    pub look_top: Option<Vec<f32>>,
}

/// Ver a alguien otra vez antes de esto sigue siendo la misma visita en el
/// historial (el detector avisa cada 5 s mientras lo ve).
const VISIT_GAP_SECS: i64 = 60;

/// Mensaje emitido por el detector (una línea JSON por mensaje).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TrackerMessage {
    Started {
        camera_slug: String,
        /// Dónde corre la detección: "mps" (GPU de Apple), "cuda" o "cpu".
        #[serde(default)]
        device: Option<String>,
        /// El nombre de la tarjeta NVIDIA, si detecta con ella.
        #[serde(default)]
        gpu: Option<String>,
    },
    /// Todo lo que se ve en un cuadro. Llega en cada cuadro analizado,
    /// aunque venga vacío.
    Tracks {
        camera_slug: String,
        objects: Vec<TrackObject>,
    },
    /// Una vez por etiqueta cada pocos segundos: alimenta el historial.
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
    Error { camera_slug: String, message: String },
    Stopped { camera_slug: String },
    /// Una foto chica del cuadro (JPEG en data URL): solo la cámara fija, que
    /// puede llegar por NDI y la interfaz no sabe mostrar.
    Snapshot { camera_slug: String, jpeg: String },
}

/// Cada cuánto manda una foto el detector de la cámara fija.
const OVERVIEW_SNAPSHOT_EVERY: &str = "0.5";
/// Lo que espera `list_ndi_sources` a que conteste el detector (que busca
/// 3 s, más lo que tarda en arrancar).
/// Lo que espera `list_webcams`: el detector carga OpenCV y abre cada número
/// (en Windows, uno que no existe contesta enseguida).
const WEBCAM_LIST_TIMEOUT: Duration = Duration::from_secs(30);

/// Una webcam conectada a la PC, como la ve el detector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Webcam {
    pub index: u32,
    pub width: u32,
    pub height: u32,
}

/// La respuesta de `--list-webcams`, entre las líneas que imprima el detector.
fn parse_webcams(stdout: &str) -> Result<Vec<Webcam>> {
    #[derive(Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum Reply {
        Webcams { devices: Vec<Webcam> },
        Error { message: String },
    }
    for line in stdout.lines() {
        match serde_json::from_str::<Reply>(line.trim()) {
            Ok(Reply::Webcams { devices }) => return Ok(devices),
            Ok(Reply::Error { message }) => anyhow::bail!(message),
            Err(_) => {}
        }
    }
    anyhow::bail!("El detector no dijo qué webcams hay")
}

const NDI_LIST_TIMEOUT: Duration = Duration::from_secs(20);

/// Ejecutable del detector dentro de los recursos de la app
/// (bundle.resources lleva sidecar/tracker-dist/ a detector/). La carpeta no
/// se llama "tracker" porque así se llamaba el sidecar anterior, de un solo
/// archivo, y en target/ de una compilación vieja chocan.
#[cfg(windows)]
const TRACKER_EXE: &str = "detector/tracker.exe";
#[cfg(not(windows))]
const TRACKER_EXE: &str = "detector/tracker";

/// Cada cuánto como mínimo se le mandan las cajas a la interfaz (~15 por s).
const UI_TRACKS_EVERY: Duration = Duration::from_millis(66);

/// Dónde corre la detección: `device` es "mps", "cuda" o "cpu"; `gpu`, el
/// nombre de la tarjeta NVIDIA.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TrackerDevice {
    pub device: Option<String>,
    pub gpu: Option<String>,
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
    /// camera.id de los detectores que se están lanzando: así dos
    /// «Detectar personas» seguidos no lanzan dos detectores para la misma
    /// cámara (José, 2026-12-20, video con la 0.3.5: la caja de quien se
    /// seguía pasaba de amarilla a azul varias veces por segundo, perdía al
    /// predicador y tocarlo no lo tomaba; dos detectores de la misma cámara
    /// le dan números distintos a la misma persona y se turnan los cuadros).
    starting: HashSet<String>,
    /// camera.id -> dónde detecta su detector (llega con "started"), para
    /// mostrarlo al abrir la cámara con el detector ya prendido.
    devices: HashMap<String, TrackerDevice>,
    /// canal interno para distribución
    bus: broadcast::Sender<TrackerMessage>,
}

impl TrackerManager {
    pub fn new(app: AppHandle, db: Db) -> Self {
        let (tx, _rx) = broadcast::channel(256);
        Self {
            inner: Arc::new(Mutex::new(Inner {
                processes: HashMap::new(),
                starting: HashSet::new(),
                devices: HashMap::new(),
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
        // Ver y reservar en el mismo candado: entre ver que no corre y
        // anotarlo pasa el lanzamiento del proceso (en Windows, con el
        // antivirus mirando la carpeta del detector, puede tardar), y un
        // segundo pedido en ese rato lanzaba otro.
        {
            let mut inner = self.inner.lock();
            if inner.processes.contains_key(&camera.id) || !inner.starting.insert(camera.id.clone()) {
                log::info!("Tracker para {} ya está corriendo", camera.slug);
                return Ok(());
            }
        }
        let rtsp_path = tracking_rtsp_path(&camera.rtsp_path);
        let rtsp_url = build_rtsp_url(camera, rtsp_path);
        log::info!("Lanzando tracker para {} (stream {})", camera.slug, rtsp_path);
        let result = self.spawn(&camera.id, &camera.slug, vec!["--rtsp".into(), rtsp_url]).await;
        self.inner.lock().starting.remove(&camera.id);
        result
    }

    /// El detector de la cámara fija (ver `overview.rs`): por NDI o RTSP, y
    /// con una foto chica cada medio segundo para la interfaz. Si ya corría,
    /// lo reinicia (cambió la fuente).
    pub async fn start_overview(&self, o: &OverviewCamera) -> Result<()> {
        self.stop(OVERVIEW_SLUG).await?;
        let mut args = match o.source_kind.as_str() {
            "ndi" => {
                let mut a = vec!["--ndi".to_string(), o.source.clone()];
                if let Some(ip) = o.ndi_ip.as_deref().map(str::trim).filter(|ip| !ip.is_empty()) {
                    a.extend(["--ndi-ip".to_string(), ip.to_string()]);
                }
                a
            }
            "webcam" => vec!["--webcam".to_string(), o.source.clone()],
            _ => vec!["--rtsp".to_string(), o.source.clone()],
        };
        args.extend(["--snapshot-every".to_string(), OVERVIEW_SNAPSHOT_EVERY.to_string()]);
        log::info!("Lanzando el detector de la cámara fija ({})", o.source_kind);
        self.spawn(OVERVIEW_SLUG, OVERVIEW_SLUG, args).await
    }

    /// Las fuentes NDI que se ven en la red (y en `ip`, si se da).
    pub async fn list_ndi_sources(&self, ip: Option<&str>) -> Result<Vec<String>> {
        let exe = self.exe()?;
        let mut args = vec!["--list-ndi".to_string()];
        if let Some(ip) = ip.map(str::trim).filter(|ip| !ip.is_empty()) {
            args.extend(["--ndi-ip".to_string(), ip.to_string()]);
        }
        let cmd = self.app.shell().command(exe).current_dir(self.work_dir()?).args(args);
        let out = tokio::time::timeout(NDI_LIST_TIMEOUT, cmd.output())
            .await
            .context("El detector tardó demasiado en buscar fuentes NDI")?
            .context("No se pudo lanzar el detector")?;
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Reply {
            NdiSources { names: Vec<String> },
            Error { message: String },
        }
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            match serde_json::from_str::<Reply>(line.trim()) {
                Ok(Reply::NdiSources { names }) => return Ok(names),
                Ok(Reply::Error { message }) => anyhow::bail!(message),
                Err(_) => {}
            }
        }
        anyhow::bail!("El detector no dijo qué fuentes NDI hay")
    }

    /// Las webcams conectadas a esta PC, por número (el detector las abre una
    /// por una: OpenCV no sabe sus nombres).
    pub async fn list_webcams(&self) -> Result<Vec<Webcam>> {
        let exe = self.exe()?;
        let cmd = self.app.shell().command(exe).current_dir(self.work_dir()?).args(["--list-webcams"]);
        let out = tokio::time::timeout(WEBCAM_LIST_TIMEOUT, cmd.output())
            .await
            .context("El detector tardó demasiado en buscar webcams")?
            .context("No se pudo lanzar el detector")?;
        parse_webcams(&String::from_utf8_lossy(&out.stdout))
    }

    /// Una app abierta desde Finder trabaja en "/", donde no se puede
    /// escribir; cualquier archivo que cree el tracker cae en app data.
    fn work_dir(&self) -> Result<std::path::PathBuf> {
        self.app.path().app_data_dir().context("No se pudo obtener app data dir")
    }

    /// El detector es una carpeta (PyInstaller --onedir) que viaja como
    /// recurso de la app, no un sidecar de un solo archivo: así arranca en
    /// segundos en vez de desempaquetar ~220 MB cada vez.
    fn exe(&self) -> Result<std::path::PathBuf> {
        let exe = self
            .app
            .path()
            .resolve(TRACKER_EXE, BaseDirectory::Resource)
            .context("No se pudo ubicar la carpeta de recursos de la app")?;
        if !exe.exists() {
            anyhow::bail!(
                "Falta el detector en {}. Corre src-tauri/sidecar/tracker/build.sh (build.ps1 en Windows) y vuelve a compilar.",
                exe.display()
            );
        }
        Ok(exe)
    }

    /// Lanza el detector con la fuente en `source_args` y publica lo que
    /// diga. `id` es la clave del proceso (el id de la cámara, o
    /// `OVERVIEW_SLUG`).
    async fn spawn(&self, id: &str, slug: &str, source_args: Vec<String>) -> Result<()> {
        let id = id.to_string();
        // El modelo viaja con la app (bundle.resources). Sin --model el
        // tracker intenta bajarlo de internet a su carpeta de trabajo.
        let model = self
            .app
            .path()
            .resolve("yolov8n.pt", BaseDirectory::Resource)
            .context("No se pudo ubicar la carpeta de recursos de la app")?;
        if !model.exists() {
            anyhow::bail!(
                "Falta el modelo de detección en {}. Corre scripts/fetch-model.sh (fetch-model.ps1 en Windows) y vuelve a compilar.",
                model.display()
            );
        }
        let model = model.to_string_lossy().into_owned();
        let mut args = vec!["--slug".to_string(), slug.to_string()];
        args.extend(source_args);
        args.extend(["--model".to_string(), model]);
        let cmd = self.app.shell().command(self.exe()?).current_dir(self.work_dir()?).args(args);

        // Tauri 2: spawn() devuelve (Receiver<CommandEvent>, CommandChild),
        // ya line-buffered por default. No necesitamos tocar Stdio.
        let (mut rx, child) = cmd
            .spawn()
            .context("No se pudo lanzar Python sidecar")?;

        // Se registra antes de leer su salida: si el proceso muere enseguida,
        // el aviso de Terminated tiene que encontrarlo para sacarlo del mapa.
        let pid = child.pid();
        // Si de algún modo ya había otro para esta cámara, se cierra: dos a
        // la vez se turnan los cuadros con números distintos.
        if let Some(old) = self.inner.lock().processes.insert(id.clone(), child) {
            log::warn!("Ya había un detector para {slug}: se cierra el anterior");
            tokio::spawn(terminate(old));
        }

        let inner = self.inner.clone();
        let bus = self.inner.lock().bus.clone();
        let app = self.app.clone();
        let db = self.db.clone();
        let slug = slug.to_string();

        tokio::spawn(async move {
            // AutoTracker recibe todos los cuadros; la interfaz, a lo sumo
            // UI_TRACKS_EVERY: dibujar cajas a 30 por segundo no se nota y
            // carga el WebView.
            let mut last_ui_tracks: Option<Instant> = None;
            let mut publish = |msg: TrackerMessage| {
                let to_ui = match &msg {
                    TrackerMessage::Tracks { .. } => {
                        let now = Instant::now();
                        let due = last_ui_tracks.map_or(true, |t| now.duration_since(t) >= UI_TRACKS_EVERY);
                        if due {
                            last_ui_tracks = Some(now);
                        }
                        due
                    }
                    _ => true,
                };
                let _ = bus.send(msg.clone());
                if to_ui {
                    let _ = app.emit("tracker-event", &msg);
                }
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
                        // Un detector que ya no es el de esta cámara (lo
                        // reemplazó otro) no habla por ella.
                        if inner.lock().processes.get(&id).map(|c| c.pid()) != Some(pid) {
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
                                // La cámara fija no va al historial: ahí está
                                // lo que vio cada cámara.
                                if let TrackerMessage::Detection {
                                    camera_slug, label, score, x, y, w, h,
                                } = &msg
                                {
                                    if camera_slug != OVERVIEW_SLUG {
                                        let _ = db.record_detection(DetectionEvent {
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
                                        }, chrono::Duration::seconds(VISIT_GAP_SECS));
                                    }
                                }
                                match &msg {
                                    TrackerMessage::Started { device, gpu, .. } => {
                                        inner.lock().devices.insert(
                                            id.clone(),
                                            TrackerDevice { device: device.clone(), gpu: gpu.clone() },
                                        );
                                    }
                                    // Si la tarjeta falla, sigue con el procesador.
                                    TrackerMessage::Error { message, .. } if message.contains("Falló la GPU") => {
                                        inner.lock().devices.insert(
                                            id.clone(),
                                            TrackerDevice { device: Some("cpu".into()), gpu: None },
                                        );
                                    }
                                    _ => {}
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
                        // Si otro lo reemplazó, el que sigue corriendo es la
                        // cámara: no se avisa que se detuvo.
                        let replaced = {
                            let mut inner = inner.lock();
                            match inner.processes.get(&id).map(|c| c.pid()) {
                                Some(p) if p == pid => {
                                    inner.processes.remove(&id);
                                    false
                                }
                                Some(_) => true,
                                None => false,
                            }
                        };
                        if replaced {
                            break;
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

    /// Cierra los detectores que corren desde la carpeta del detector de
    /// esta app pero que la app no lleva (quedaron de una versión anterior,
    /// de un cierre de golpe o de los dos detectores de la 0.3.5). Antes hay
    /// que llamar `stop_all`: los que lleva la app también caerían. Devuelve
    /// cuántos cerró.
    pub async fn kill_strays(&self) -> usize {
        let Some(dir) = self.exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) else {
            return 0;
        };
        let prefix = format!("{}{}", dir.to_string_lossy(), std::path::MAIN_SEPARATOR);
        tauri::async_runtime::spawn_blocking(move || kill_started_from(&prefix)).await.unwrap_or(0)
    }

    /// Cuántos detectores lleva la app encendidos.
    pub fn running_count(&self) -> usize {
        self.inner.lock().processes.len()
    }

    pub fn is_running(&self, camera_id: &str) -> bool {
        self.inner.lock().processes.contains_key(camera_id)
    }

    /// Dónde detecta el detector de esta cámara, si está prendido y ya lo dijo.
    pub fn device(&self, camera_id: &str) -> Option<TrackerDevice> {
        let inner = self.inner.lock();
        if !inner.processes.contains_key(camera_id) {
            return None;
        }
        inner.devices.get(camera_id).cloned()
    }
}

/// Cierra el detector.
///
/// Con SIGTERM tracker.py avisa "stopped" y suelta la conexión RTSP. No se
/// usa `CommandChild::kill` de entrada: manda SIGKILL, y con el empaquetado
/// anterior (PyInstaller --onefile, un lanzador con Python como proceso hijo)
/// dejaba huérfano a Python, que seguía detectando y moviendo la cámara
/// después de pulsar "Detener". Si no responde, se fuerza a él y a sus hijos.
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

/// Cierra a la fuerza los procesos cuyo ejecutable empieza con `prefix` (una
/// carpeta con su separador al final, o la ruta de un ejecutable). Devuelve
/// cuántos. Windows: con PowerShell.
#[cfg(windows)]
pub fn kill_started_from(prefix: &str) -> usize {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let d = prefix.replace('\'', "''");
    let script = format!(
        "$d = '{d}'; $n = 0; \
         Get-CimInstance Win32_Process | Where-Object {{ $_.ExecutablePath -and $_.ExecutablePath.StartsWith($d, [StringComparison]::OrdinalIgnoreCase) }} | \
         ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue; $n++ }}; $n"
    );
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
}

/// Mac y Linux: `pkill -f` con la ruta.
#[cfg(not(windows))]
pub fn kill_started_from(prefix: &str) -> usize {
    let pattern = format!("^{}", regex_escape(prefix));
    let count = std::process::Command::new("pgrep")
        .args(["-f", &pattern])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().count())
        .unwrap_or(0);
    if count > 0 {
        let _ = std::process::Command::new("pkill").args(["-9", "-f", &pattern]).output();
    }
    count
}

#[cfg(not(windows))]
fn regex_escape(s: &str) -> String {
    s.chars()
        .flat_map(|c| if "\\.^$|?*+()[]{}".contains(c) { vec!['\\', c] } else { vec![c] })
        .collect()
}

/// En Windows no hay SIGTERM: taskkill /T cierra el lanzador y sus hijos.
#[cfg(windows)]
async fn terminate(child: CommandChild) {
    use std::os::windows::process::CommandExt;
    // Sin esto taskkill abre una consola negra por un instante.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &child.pid().to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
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

    #[cfg(not(windows))]
    #[test]
    fn cierra_los_procesos_sueltos_de_una_carpeta() {
        let dir = std::env::temp_dir().join(format!("sueltos-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("dormilon");
        std::fs::copy("/bin/sleep", &exe).unwrap();
        let mut hijo = std::process::Command::new(&exe).arg("30").spawn().unwrap();
        // Uno de otra carpeta no se toca.
        let mut otro = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let prefix = format!("{}/", dir.to_string_lossy());
        assert_eq!(kill_started_from(&prefix), 1);
        assert!(hijo.wait().is_ok());
        assert!(otro.try_wait().unwrap().is_none());
        let _ = otro.kill();
        let _ = std::fs::remove_dir_all(&dir);
    }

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
    fn entiende_los_mensajes_del_detector() {
        let m: TrackerMessage = serde_json::from_str(
            r#"{"type":"tracks","camera_slug":"c","objects":[{"id":3,"label":"person","score":0.91,"x":0.1,"y":0.2,"w":0.3,"h":0.4}]}"#,
        )
        .unwrap();
        let TrackerMessage::Tracks { objects, .. } = m else { panic!("debía ser tracks") };
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].id, 3);

        let m: TrackerMessage =
            serde_json::from_str(r#"{"type":"tracks","camera_slug":"c","objects":[]}"#).unwrap();
        assert!(matches!(m, TrackerMessage::Tracks { objects, .. } if objects.is_empty()));

        // Un detector viejo no manda "device".
        let m: TrackerMessage = serde_json::from_str(r#"{"type":"started","camera_slug":"c"}"#).unwrap();
        assert!(matches!(m, TrackerMessage::Started { device: None, .. }));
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

    #[test]
    fn lee_las_webcams_que_contesta_el_detector() {
        let out = "algo suelto\n{\"type\":\"webcams\",\"devices\":[{\"index\":0,\"width\":1280,\"height\":720}]}\n";
        assert_eq!(parse_webcams(out).unwrap(), vec![Webcam { index: 0, width: 1280, height: 720 }]);
        assert_eq!(parse_webcams("{\"type\":\"webcams\",\"devices\":[]}").unwrap(), vec![]);
        let err = parse_webcams("{\"type\":\"error\",\"message\":\"sin OpenCV\"}").unwrap_err();
        assert_eq!(err.to_string(), "sin OpenCV");
        assert!(parse_webcams("").is_err());
    }
}
