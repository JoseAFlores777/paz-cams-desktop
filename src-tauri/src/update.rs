//! Actualizar la app instalada a la última versión publicada.
//!
//! Cada versión es una etiqueta `vX.Y.Z` (versionado semántico) con su
//! release en GitHub. El workflow de Windows sube al release el instalador
//! firmado y `latest.json`, que dice qué versión es, dónde está el
//! instalador y su firma (formato del plugin de actualizaciones de Tauri).
//!
//! 1. `check`: pregunta a la API de GitHub cuál es el último release y lo
//!    compara con esta versión.
//! 2. `install`: guarda un punto de restauración (copia de la base y copia
//!    de seguridad con los ajustes), anota la actualización pendiente, baja
//!    el instalador con el plugin (que verifica la firma con la clave
//!    pública), detiene go2rtc y el detector (si no, Windows no deja
//!    reemplazar sus archivos) y lo instala. En Windows el plugin cierra la
//!    app, el instalador corre solo y la vuelve a abrir.
//! 3. Al abrir la versión nueva, `Db::open` corre las migraciones (con su
//!    propia copia antes) y `finish_pending` mira si la actualización se
//!    completó, para avisarle al operador.
//!
//! Si algo sale mal, los datos están en `respaldos/`: desde la app se
//! vuelve a un punto de restauración (`request_restore` + reinicio; se
//! aplica en `apply_pending_restore`, antes de abrir la base).
//!
//! Se bajan desde la API de GitHub (también los archivos del release), así
//! funciona con el repositorio privado si la app se compiló con un token de
//! lectura (`EL_CALVARIO_UPDATE_TOKEN`), y sin token si los releases son
//! públicos. La clave pública de la firma llega igual, al compilar
//! (`EL_CALVARIO_UPDATER_PUBKEY`): sin ella la app avisa de versiones nuevas
//! pero no se instala sola.

use crate::db::{Db, RESTORE_DIR};
use anyhow::{anyhow, bail, Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::UpdaterExt;

/// El repositorio de los releases (dueño/nombre).
const REPO: &str = match option_env!("EL_CALVARIO_REPO") {
    Some(r) => r,
    None => "JoseAFlores777/paz-cams-desktop",
};
/// Token de solo lectura para un repositorio privado. Queda dentro del
/// ejecutable: quien tenga el instalador lo puede sacar.
const TOKEN: Option<&str> = option_env!("EL_CALVARIO_UPDATE_TOKEN");
/// Clave pública (minisign, la que da `tauri signer generate`) con que se
/// verifica el instalador bajado.
const PUBKEY: Option<&str> = option_env!("EL_CALVARIO_UPDATER_PUBKEY");
/// El archivo del release que describe la versión para el plugin. El
/// instalador con GPU usa otro (`latest-gpu.json`): así se actualiza a la
/// versión con GPU y no a la normal.
const MANIFEST: &str = match option_env!("EL_CALVARIO_UPDATE_MANIFEST") {
    Some(m) => m,
    None => "latest.json",
};
/// Puntos de restauración que se guardan (los más viejos se borran).
const KEEP_RESTORE_POINTS: usize = 10;
/// En la carpeta de la app: la actualización en curso, y el punto de
/// restauración que hay que aplicar al abrir.
const PENDING_UPDATE: &str = "actualizacion-pendiente.json";
const PENDING_RESTORE: &str = "restaurar-pendiente.txt";
const DB_FILE: &str = "paz-cams.db";
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// Lo que ve la interfaz al buscar actualizaciones.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UpdateInfo {
    pub current: String,
    /// La última versión publicada.
    pub latest: String,
    /// Si es más nueva que esta.
    pub available: bool,
    /// Si se puede instalar desde la app; si no, `why_not` dice por qué.
    pub can_install: bool,
    pub why_not: Option<String>,
    /// Notas del release (Markdown, tal cual).
    pub notes: Option<String>,
    pub published_at: Option<String>,
}

/// Un release, de lo que contesta la API de GitHub.
#[derive(Debug, Clone, PartialEq)]
struct Release {
    version: semver::Version,
    notes: Option<String>,
    published_at: Option<String>,
    /// Dirección (en la API) de `latest.json`, si el release lo trae.
    manifest_url: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    body: Option<String>,
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    /// La dirección en la API: con `Accept: application/octet-stream` da el
    /// archivo (también en un repositorio privado, con el token).
    url: String,
}

/// La actualización en curso, anotada antes de instalar.
#[derive(Debug, Serialize, Deserialize)]
struct Pending {
    from: String,
    to: String,
    restore_point: String,
}

/// Qué pasó con la última actualización, para avisar una vez al abrir.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UpdateOutcome {
    pub ok: bool,
    pub from: String,
    pub to: String,
    pub restore_point: String,
}

/// Un punto de restauración: una copia de la base en `respaldos/`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RestorePoint {
    /// El nombre del archivo, sin `.db`.
    pub name: String,
    /// Por qué se hizo: "update", "migration", "restore" u "other".
    pub kind: &'static str,
    /// Cuándo (hora local, "AAAA-MM-DD HH:MM").
    pub created: String,
}

/// La versión de esta app (la de `tauri.conf.json`).
pub fn current_version(app: &AppHandle) -> String {
    app.package_info().version.to_string()
}

/// Versión de una etiqueta: `v1.2.3` o `1.2.3`.
fn parse_tag(tag: &str) -> Result<semver::Version> {
    semver::Version::parse(tag.trim().trim_start_matches('v'))
        .with_context(|| format!("La etiqueta {tag:?} no es una versión (vX.Y.Z)"))
}

fn parse_release(json: &str) -> Result<Release> {
    let r: GhRelease = serde_json::from_str(json).context("Respuesta rara de GitHub")?;
    if r.draft || r.prerelease {
        bail!("El último release es un borrador o una versión de prueba");
    }
    Ok(Release {
        version: parse_tag(&r.tag_name)?,
        notes: r.body.filter(|b| !b.trim().is_empty()),
        published_at: r.published_at,
        manifest_url: r.assets.into_iter().find(|a| a.name == MANIFEST).map(|a| a.url),
    })
}

fn http_client() -> Result<reqwest::Client> {
    // Como el plugin: rustls con ring, sin una segunda biblioteca de TLS.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)] // igual que el plugin de actualizaciones
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    Ok(reqwest::Client::builder()
        .user_agent(concat!("El-Calvario-Studio/", env!("CARGO_PKG_VERSION")))
        .timeout(HTTP_TIMEOUT)
        .build()?)
}

async fn latest_release() -> Result<Release> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut req = http_client()?
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = TOKEN {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.map_err(|e| anyhow!("No se pudo conectar con GitHub: {e}"))?;
    match resp.status().as_u16() {
        200 => parse_release(&resp.text().await?),
        404 if TOKEN.is_none() => bail!("No hay versiones publicadas a la vista: el repositorio es privado y esta copia no trae acceso"),
        404 => bail!("Todavía no hay ninguna versión publicada"),
        401 | 403 => bail!("GitHub no dio acceso a las versiones (el token venció o no alcanza)"),
        s => bail!("GitHub contestó {s}"),
    }
}

/// Busca la última versión publicada.
pub async fn check(app: &AppHandle) -> Result<UpdateInfo> {
    let current = current_version(app);
    let release = latest_release().await?;
    Ok(info_for(&current, &release, cfg!(windows), PUBKEY.is_some_and(|k| !k.is_empty())))
}

fn info_for(current: &str, release: &Release, windows: bool, signed: bool) -> UpdateInfo {
    let available = semver::Version::parse(current).map_or(true, |c| release.version > c);
    let why_not = if !windows {
        Some("En esta computadora se instala con el instalador del release.".to_string())
    } else if !signed {
        Some("Esta copia de la app no se compiló para actualizarse sola: instala la versión nueva a mano.".to_string())
    } else if release.manifest_url.is_none() {
        Some("El release todavía no trae el instalador para actualizar (quizá se está compilando).".to_string())
    } else {
        None
    };
    UpdateInfo {
        current: current.to_string(),
        latest: release.version.to_string(),
        available,
        can_install: available && why_not.is_none(),
        why_not: available.then_some(why_not).flatten(),
        notes: release.notes.clone(),
        published_at: release.published_at.clone(),
    }
}

/// En qué va la actualización. Vive en Rust, no en la pantalla (José,
/// 2026-12-20: «cuando salgo de esa pantalla y vuelvo, no me da la barra de
/// instalación» y «que pueda utilizar la aplicación mientras se está
/// instalando … que solo me dé un cuadrito de refrescar»). Se baja en
/// segundo plano mientras la app sigue funcionando; ya bajada, espera a que
/// el operador toque «Reiniciar y actualizar»: la app nunca se reinicia
/// sola, para no cortar nada al aire. Cada cambio sale en el evento
/// `update-status`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct UpdateStatus {
    /// "idle", "checking", "downloading", "ready" (bajada, esperando que se
    /// toque reiniciar), "installing" o "error".
    pub phase: &'static str,
    /// Lo último que se supo de las versiones, si se buscó.
    pub info: Option<UpdateInfo>,
    /// Bajando: cuánto lleva y de cuánto.
    pub downloaded: u64,
    pub total: Option<u64>,
    /// La versión ya bajada, lista para instalar.
    pub ready: Option<String>,
    /// Qué falló, si falló.
    pub error: Option<String>,
}

impl Default for UpdateStatus {
    fn default() -> Self {
        Self { phase: "idle", info: None, downloaded: 0, total: None, ready: None, error: None }
    }
}

/// Lo bajado, guardado hasta que el operador decida reiniciar.
struct Downloaded {
    update: tauri_plugin_updater::Update,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct UpdaterInner {
    status: UpdateStatus,
    downloaded: Option<Downloaded>,
}

/// Cada cuánto, como mucho, se avisa del progreso de la descarga.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

#[derive(Clone, Default)]
pub struct Updater {
    inner: std::sync::Arc<parking_lot::Mutex<UpdaterInner>>,
}

impl Updater {
    pub fn status(&self) -> UpdateStatus {
        self.inner.lock().status.clone()
    }

    fn change(&self, app: &AppHandle, f: impl FnOnce(&mut UpdateStatus)) {
        let status = {
            let mut inner = self.inner.lock();
            f(&mut inner.status);
            inner.status.clone()
        };
        let _ = app.emit("update-status", status);
    }

    /// Busca la última versión. Mientras se baja o ya está bajada, no
    /// cambia en qué va: solo lo que se sabe de las versiones.
    pub async fn check(&self, app: &AppHandle) -> Result<UpdateInfo> {
        let busy = |p: &str| matches!(p, "downloading" | "ready" | "installing");
        self.change(app, |s| {
            if !busy(s.phase) {
                s.phase = "checking";
                s.error = None;
            }
        });
        let result = check(app).await;
        self.change(app, |s| {
            if let Ok(info) = &result {
                s.info = Some(info.clone());
            }
            if !busy(s.phase) {
                s.phase = "idle";
                s.error = result.as_ref().err().map(|e| format!("{e:#}"));
            }
        });
        result
    }

    /// Empieza a bajar la última versión en segundo plano y vuelve enseguida.
    /// Si ya se está bajando o ya está lista, no hace nada.
    pub fn start_download(&self, app: &AppHandle) {
        {
            let mut inner = self.inner.lock();
            if matches!(inner.status.phase, "downloading" | "ready" | "installing") {
                return;
            }
            inner.status.phase = "downloading";
            inner.status.downloaded = 0;
            inner.status.total = None;
            inner.status.error = None;
        }
        let _ = app.emit("update-status", self.status());
        let (me, app) = (self.clone(), app.clone());
        tauri::async_runtime::spawn(async move {
            match download(&me, &app).await {
                Ok(d) => {
                    let version = d.update.version.clone();
                    log::info!("Versión {version} bajada: espera a que se toque reiniciar");
                    me.inner.lock().downloaded = Some(d);
                    me.change(&app, |s| {
                        s.phase = "ready";
                        s.ready = Some(version);
                    });
                }
                Err(e) => {
                    log::warn!("No se pudo bajar la actualización: {e:#}");
                    me.change(&app, |s| {
                        s.phase = "error";
                        s.error = Some(format!("No se pudo bajar la versión nueva. Nada cambió. {e:#}"));
                    });
                }
            }
        });
    }

    /// Instala lo ya bajado: guarda un punto de restauración (con
    /// `settings`, los ajustes de la interfaz), detiene el video y el
    /// detector y corre el instalador. En Windows no vuelve: el instalador
    /// necesita la app cerrada para reemplazar sus archivos, y la vuelve a
    /// abrir sola.
    pub async fn apply(&self, app: &AppHandle, db: &Db, app_data: &Path, settings: serde_json::Value) -> Result<()> {
        let Some(d) = self.inner.lock().downloaded.take() else {
            bail!("Todavía no hay una versión bajada");
        };
        let current = current_version(app);
        let point = match create_restore_point(db, app_data, &format!("antes-de-v{}", d.update.version), settings) {
            Ok(p) => p,
            Err(e) => {
                // Sigue bajada: se puede volver a intentar.
                self.inner.lock().downloaded = Some(d);
                return Err(e);
            }
        };
        log::info!("Actualizando de {current} a {}: punto de restauración {point}", d.update.version);
        self.change(app, |s| s.phase = "installing");
        let pending = Pending { from: current, to: d.update.version.clone(), restore_point: point };
        std::fs::write(app_data.join(PENDING_UPDATE), serde_json::to_string(&pending)?)?;
        // El instalador reemplaza go2rtc y el detector: no pueden estar
        // corriendo. Con `.await`: estamos en una tarea async, y el
        // `stop_sidecars` síncrono (`block_on`) entraba en pánico aquí y cerraba
        // la app sin instalar (pasó de 0.2.0 a 0.3.0).
        crate::stop_sidecars_async(app).await;
        if let Err(e) = d.update.install(&d.bytes) {
            // No llegó a instalar nada: se vuelve a abrir tal cual, y al abrir
            // avisa que no se completó.
            log::error!("No se pudo instalar la actualización: {e:#}");
            app.restart();
        }
        // Fuera de Windows el plugin no cierra la app: se reinicia en la nueva.
        app.restart();
    }
}

/// Baja la última versión (verifica su firma), avisando del progreso.
async fn download(me: &Updater, app: &AppHandle) -> Result<Downloaded> {
    let current = current_version(app);
    let release = latest_release().await?;
    let info = info_for(&current, &release, cfg!(windows), PUBKEY.is_some_and(|k| !k.is_empty()));
    if !info.available {
        bail!("Ya está en la última versión ({current})");
    }
    if let Some(why) = info.why_not {
        bail!(why);
    }
    let manifest = release.manifest_url.as_deref().expect("revisado en info_for");
    let mut builder = app
        .updater_builder()
        .pubkey(PUBKEY.unwrap_or_default())
        .endpoints(vec![manifest.parse()?])?
        // `latest.json` y el instalador se piden a la API de GitHub.
        .header("Accept", "application/octet-stream")?;
    if let Some(token) = TOKEN {
        builder = builder.header("Authorization", format!("Bearer {token}"))?;
    }
    let update = builder
        .build()?
        .check()
        .await
        .context("No se pudo leer la versión nueva")?
        .ok_or_else(|| anyhow!("El release no trae una versión más nueva para esta computadora"))?;

    let mut downloaded = 0u64;
    let mut told = std::time::Instant::now() - PROGRESS_EVERY;
    let (me2, app2) = (me.clone(), app.clone());
    let bytes = update
        .download(
            move |chunk, total| {
                downloaded += chunk as u64;
                // Sin el límite serían miles de eventos por segundo.
                if told.elapsed() >= PROGRESS_EVERY || total == Some(downloaded) {
                    told = std::time::Instant::now();
                    me2.change(&app2, |s| {
                        s.downloaded = downloaded;
                        s.total = total;
                    });
                }
            },
            || {},
        )
        .await
        .context("No se pudo bajar la versión nueva (o su firma no es válida)")?;
    Ok(Downloaded { update, bytes })
}

/// Al abrir: si había una actualización en curso, si se completó.
pub fn finish_pending(app_data: &Path, current: &str) -> Option<UpdateOutcome> {
    let path = app_data.join(PENDING_UPDATE);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let p: Pending = serde_json::from_str(&text).ok()?;
    let ok = current == p.to;
    if ok {
        log::info!("Se actualizó de {} a {}", p.from, p.to);
    } else {
        log::warn!("La actualización de {} a {} no se completó (está la {current})", p.from, p.to);
    }
    Some(UpdateOutcome { ok, from: p.from, to: p.to, restore_point: p.restore_point })
}

fn restore_dir(app_data: &Path) -> PathBuf {
    app_data.join(RESTORE_DIR)
}

/// Guarda la base (`.db`) y una copia de seguridad con los ajustes y las
/// contraseñas (`.json`, la misma que «Guardar copia»: se puede cargar en
/// otra computadora). Devuelve el nombre del punto.
pub fn create_restore_point(db: &Db, app_data: &Path, label: &str, settings: serde_json::Value) -> Result<String> {
    let dir = restore_dir(app_data);
    std::fs::create_dir_all(&dir)?;
    let name = format!("{}_{label}", Local::now().format("%Y-%m-%d_%H%M%S"));
    db.snapshot_to(&dir.join(format!("{name}.db")))?;
    let backup = db.export_backup(true, settings)?;
    std::fs::write(dir.join(format!("{name}.json")), serde_json::to_string_pretty(&backup)?)?;
    prune(&dir);
    Ok(name)
}

/// Deja los `KEEP_RESTORE_POINTS` más nuevos.
fn prune(dir: &Path) {
    let points = list_in(dir);
    for p in points.iter().skip(KEEP_RESTORE_POINTS) {
        for ext in ["db", "json"] {
            let _ = std::fs::remove_file(dir.join(format!("{}.{ext}", p.name)));
        }
    }
}

pub fn list_restore_points(app_data: &Path) -> Vec<RestorePoint> {
    list_in(&restore_dir(app_data))
}

/// Los puntos de una carpeta, el más nuevo primero. El nombre empieza con
/// la fecha (o la lleva al final, en las copias de antes de migrar).
fn list_in(dir: &Path) -> Vec<RestorePoint> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut points: Vec<(std::time::SystemTime, RestorePoint)> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "db"))
        .filter_map(|e| {
            let name = e.path().file_stem()?.to_string_lossy().to_string();
            let modified = e.metadata().and_then(|m| m.modified()).ok()?;
            let kind = if name.contains("antes-de-migrar") {
                "migration"
            } else if name.contains("antes-de-restaurar") {
                "restore"
            } else if name.contains("antes-de-v") {
                "update"
            } else {
                "other"
            };
            let created = chrono::DateTime::<Local>::from(modified).format("%Y-%m-%d %H:%M").to_string();
            Some((modified, RestorePoint { name, kind, created }))
        })
        .collect();
    points.sort_by(|a, b| b.0.cmp(&a.0));
    points.into_iter().map(|(_, p)| p).collect()
}

/// Anota que al abrir se vuelva a `name`. Hay que reiniciar la app.
pub fn request_restore(app_data: &Path, name: &str) -> Result<()> {
    if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
        bail!("Nombre de punto de restauración inválido");
    }
    if !restore_dir(app_data).join(format!("{name}.db")).is_file() {
        bail!("Ese punto de restauración ya no existe");
    }
    std::fs::write(app_data.join(PENDING_RESTORE), name)?;
    Ok(())
}

/// Al abrir, antes de abrir la base: si se pidió volver a un punto, guarda
/// la base de ahora como otro punto y pone la del punto en su lugar.
pub fn apply_pending_restore(app_data: &Path) -> Result<Option<String>> {
    let marker = app_data.join(PENDING_RESTORE);
    let Ok(name) = std::fs::read_to_string(&marker) else { return Ok(None) };
    std::fs::remove_file(&marker)?;
    let name = name.trim().to_string();
    let dir = restore_dir(app_data);
    let from = dir.join(format!("{name}.db"));
    if name.contains(['/', '\\']) || name.contains("..") || !from.is_file() {
        bail!("El punto de restauración {name:?} no existe");
    }
    let db = app_data.join(DB_FILE);
    if db.is_file() {
        let keep = dir.join(format!("{}_antes-de-restaurar.db", Local::now().format("%Y-%m-%d_%H%M%S")));
        std::fs::copy(&db, &keep).context("No se pudo guardar la base de ahora")?;
    }
    for ext in ["-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(app_data.join(format!("{DB_FILE}{ext}")));
    }
    std::fs::copy(&from, &db).context("No se pudo poner la base del punto de restauración")?;
    log::info!("Se volvió al punto de restauración {name}");
    Ok(Some(name))
}

#[cfg(test)]
mod tests {

    /// Por qué falló la actualización de 0.2.0 a 0.3.0: `install` corre en
    /// una tarea async y llamaba al `stop_sidecars` síncrono, que usa
    /// `block_on`; ahí tokio entra en pánico (y con `panic = "abort"` la
    /// app se cerraba sin instalar). Ahora `install` usa
    /// `stop_sidecars_async`.
    #[test]
    fn block_on_dentro_de_una_tarea_async_entra_en_panico() {
        let task = tauri::async_runtime::spawn(async {
            tauri::async_runtime::block_on(async {});
        });
        let result = tauri::async_runtime::block_on(task);
        assert!(result.is_err(), "block_on dentro del runtime debería entrar en pánico");
    }
    use super::*;

    fn release(tag: &str, with_manifest: bool) -> String {
        let assets = if with_manifest {
            r#"[{"name":"El-Calvario-Studio-0.2.0-windows.exe","url":"https://api.github.com/repos/o/r/releases/assets/1"},
                {"name":"latest.json","url":"https://api.github.com/repos/o/r/releases/assets/2"}]"#
        } else {
            "[]"
        };
        format!(
            r#"{{"tag_name":"{tag}","body":"Notas","published_at":"2026-12-12T10:00:00Z","draft":false,"prerelease":false,"assets":{assets}}}"#
        )
    }

    #[test]
    fn lee_el_release_de_github() {
        let r = parse_release(&release("v0.2.0", true)).unwrap();
        assert_eq!(r.version, semver::Version::new(0, 2, 0));
        assert_eq!(r.manifest_url.as_deref(), Some("https://api.github.com/repos/o/r/releases/assets/2"));
        assert_eq!(r.notes.as_deref(), Some("Notas"));
        assert!(parse_release(&release("v0.2", true)).is_err());
        assert!(parse_release(&release("estable", true)).is_err());
    }

    #[test]
    fn solo_ofrece_versiones_mas_nuevas() {
        let r = parse_release(&release("v0.10.0", true)).unwrap();
        // Versionado semántico, no texto: 0.10 es más nueva que 0.9.
        assert!(info_for("0.9.3", &r, true, true).can_install);
        let igual = info_for("0.10.0", &r, true, true);
        assert!(!igual.available && !igual.can_install && igual.why_not.is_none());
        assert!(!info_for("1.0.0", &r, true, true).available);
    }

    #[test]
    fn dice_por_que_no_se_puede_instalar() {
        let r = parse_release(&release("v0.2.0", true)).unwrap();
        let mac = info_for("0.1.0", &r, false, true);
        assert!(mac.available && !mac.can_install && mac.why_not.is_some());
        assert!(!info_for("0.1.0", &r, true, false).can_install);
        let sin = parse_release(&release("v0.2.0", false)).unwrap();
        let i = info_for("0.1.0", &sin, true, true);
        assert!(!i.can_install && i.why_not.unwrap().contains("instalador"));
    }

    fn carpeta(nombre: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("paz-cams-update-{nombre}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn camara(slug: &str) -> crate::db::Camera {
        crate::db::Camera {
            id: String::new(),
            slug: slug.into(),
            name: slug.into(),
            location: "Templo".into(),
            ip_address: "192.168.0.19".into(),
            rtsp_port: 554,
            visca_port: 1259,
            rtsp_path: "/1".into(),
            rtsp_user: None,
            rtsp_password: Some("secreta".into()),
            ptz_enabled: true,
            tracking_enabled: false,
            active: true,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn vuelve_a_un_punto_de_restauracion_sin_perder_la_base_de_ahora() {
        let dir = carpeta("restaurar");
        let db = Db::open(dir.join(DB_FILE)).unwrap();
        db.create_camera(camara("templo")).unwrap();
        let settings = serde_json::json!({"paz-cams:live-layout": "2x2"});
        let point = create_restore_point(&db, &dir, "antes-de-v0.2.0", settings).unwrap();
        // La copia de seguridad trae los ajustes y la contraseña.
        let json = std::fs::read_to_string(dir.join(RESTORE_DIR).join(format!("{point}.json"))).unwrap();
        assert!(json.contains("2x2") && json.contains("secreta"));
        // Después de "actualizar", se agregó otra cámara.
        db.create_camera(camara("balcon")).unwrap();
        drop(db);

        assert!(request_restore(&dir, "../paz-cams").is_err());
        assert!(request_restore(&dir, "no-existe").is_err());
        request_restore(&dir, &point).unwrap();
        assert_eq!(apply_pending_restore(&dir).unwrap(), Some(point.clone()));
        // Una sola vez.
        assert_eq!(apply_pending_restore(&dir).unwrap(), None);
        let db = Db::open(dir.join(DB_FILE)).unwrap();
        assert_eq!(db.list_cameras().unwrap().len(), 1);
        // La de antes de restaurar quedó como otro punto.
        let points = list_restore_points(&dir);
        assert!(points.iter().any(|p| p.kind == "restore"), "{points:?}");
        assert!(points.iter().any(|p| p.kind == "update" && p.name == point));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn guarda_solo_los_puntos_mas_nuevos() {
        let dir = carpeta("podar");
        let db = Db::open(dir.join(DB_FILE)).unwrap();
        for i in 0..KEEP_RESTORE_POINTS + 3 {
            create_restore_point(&db, &dir, &format!("antes-de-v0.{i}.0"), serde_json::Value::Null).unwrap();
            // Fechas de archivo distintas (los nombres ya lo son).
            std::thread::sleep(Duration::from_millis(5));
        }
        let points = list_restore_points(&dir);
        assert_eq!(points.len(), KEEP_RESTORE_POINTS);
        assert!(points[0].name.ends_with(&format!("v0.{}.0", KEEP_RESTORE_POINTS + 2)), "{points:?}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn al_abrir_dice_si_la_actualizacion_se_completo() {
        let dir = carpeta("pendiente");
        let pending = Pending { from: "0.1.0".into(), to: "0.2.0".into(), restore_point: "p".into() };
        let write = || std::fs::write(dir.join(PENDING_UPDATE), serde_json::to_string(&pending).unwrap()).unwrap();
        write();
        assert!(finish_pending(&dir, "0.2.0").unwrap().ok);
        assert_eq!(finish_pending(&dir, "0.2.0"), None);
        write();
        assert!(!finish_pending(&dir, "0.1.0").unwrap().ok);
        std::fs::remove_dir_all(dir).ok();
    }
}
