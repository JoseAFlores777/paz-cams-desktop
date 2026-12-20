//! Persistencia local con SQLite. La DB vive en el app data dir del SO, que
//! sale del identificador `hn.pazopticas.cams` (no del nombre de la app: por
//! eso no se cambió al renombrarla):
//! Windows: %APPDATA%\hn.pazopticas.cams\paz-cams.db
//! Mac: ~/Library/Application Support/hn.pazopticas.cams/paz-cams.db
//! Linux: ~/.local/share/hn.pazopticas.cams/paz-cams.db

use anyhow::{Context, Result};
use chrono::{DateTime, Local, Utc};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Camera {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub location: String,
    pub ip_address: String,
    pub rtsp_port: u16,
    pub visca_port: u16,
    pub rtsp_path: String,
    pub rtsp_user: Option<String>,
    pub rtsp_password: Option<String>,
    pub ptz_enabled: bool,
    pub tracking_enabled: bool,
    pub active: bool,
    pub created_at: DateTime<Utc>,
}

/// Cuántas versiones se guardan de cada posición: la de ahora y 5 de antes.
pub const PRESET_VERSIONS: usize = 6;

/// Una versión guardada de una posición (ver `migration_5`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetVersion {
    pub id: String,
    pub camera_id: String,
    pub preset_number: u8,
    pub name: String,
    pub thumbnail: Option<String>,
    /// Adónde apuntaba, si la cámara lo dijo: sin esto no se puede volver a
    /// ella (las guardadas antes de la 0.3.9 no lo tienen).
    pub pan: Option<i32>,
    pub tilt: Option<i32>,
    pub zoom: Option<u16>,
    pub saved_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraPreset {
    pub id: String,
    pub camera_id: String,
    pub preset_number: u8,
    pub name: String,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Foto chica (JPEG en data URL, ~6 KB) de cómo se veía al guardarla.
    #[serde(default)]
    pub thumbnail: Option<String>,
    /// Su lugar en la lista, como la ordenó el operador (0 la primera). Sin
    /// ordenar todavía, `None`: van al final, por número.
    #[serde(default)]
    pub position: Option<i64>,
}

/// La cámara fija (vista general), opcional: ver `overview.rs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverviewCamera {
    /// "ndi", "rtsp" o "webcam".
    pub source_kind: String,
    /// El nombre de la fuente NDI ("EQUIPO (Cámara)"), la dirección RTSP
    /// completa o el número de la webcam conectada a la PC ("0", "1"…).
    pub source: String,
    /// Con NDI: IP donde buscar la fuente, además de la red (si está en otra
    /// subred o la red no deja pasar el aviso de NDI).
    #[serde(default)]
    pub ndi_ip: Option<String>,
    pub enabled: bool,
}

/// Un punto de la calibración de una PTZ con la cámara fija: alguien parado
/// en `x`, `y` de la vista general (sus pies, ver `overview::ground`)
/// quedaba centrado con este pan y tilt (y este zoom).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverviewPoint {
    pub id: String,
    pub camera_id: String,
    pub x: f32,
    pub y: f32,
    pub pan: i16,
    pub tilt: i16,
    pub zoom: Option<u16>,
    pub created_at: DateTime<Utc>,
}

/// Copia de seguridad: lo necesario para pasar la app a otra computadora.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Backup {
    /// "El Calvario Studio": para reconocer el archivo.
    pub app: String,
    pub version: u32,
    pub exported_at: DateTime<Utc>,
    pub cameras: Vec<Camera>,
    pub presets: Vec<CameraPreset>,
    /// Ajustes que guarda la interfaz (plano seguro, cuadro guía, modo
    /// suave), tal cual: la base no los interpreta.
    #[serde(default)]
    pub settings: serde_json::Value,
    /// La cámara fija y la calibración de cada PTZ con ella (desde la 0.2.0;
    /// las copias de antes no las traen).
    #[serde(default)]
    pub overview: Option<OverviewCamera>,
    #[serde(default)]
    pub overview_points: Vec<OverviewPoint>,
}

pub const BACKUP_APP: &str = "El Calvario Studio";

/// Qué pasó al cargar una copia.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportSummary {
    pub cameras_added: usize,
    pub cameras_updated: usize,
    pub presets: usize,
    pub overview_points: usize,
    /// Identificador de la cámara en la copia → el que tiene aquí (cambia
    /// cuando ya existía una con el mismo nombre interno).
    pub camera_ids: std::collections::HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectionEvent {
    pub id: String,
    pub camera_slug: String,
    pub label: String,
    pub start_time: DateTime<Utc>,
    pub end_time: Option<DateTime<Utc>>,
    pub top_score: f32,
    pub bbox_x: f32,
    pub bbox_y: f32,
    pub bbox_w: f32,
    pub bbox_h: f32,
    pub snapshot_path: Option<String>,
    pub clip_path: Option<String>,
}

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

/// Carpeta (junto a la base) donde quedan las copias automáticas: antes de
/// cada migración y antes de cada actualización (ver `update.rs`).
pub const RESTORE_DIR: &str = "respaldos";

/// Un cambio de la estructura de la base. Cada versión de la app trae la
/// lista entera; al abrir la base se corren, en orden, las que todavía no
/// tiene (`PRAGMA user_version` dice hasta cuál llegó). Nunca se cambia ni
/// se quita una ya publicada: se agrega otra al final.
struct Migration {
    version: u32,
    name: &'static str,
    up: fn(&Connection) -> Result<()>,
}

const MIGRATIONS: &[Migration] = &[
    Migration { version: 1, name: "tablas de cámaras, posiciones e historial", up: migration_1 },
    Migration { version: 2, name: "foto de cada posición", up: migration_2 },
    Migration { version: 3, name: "cámara fija y su calibración", up: migration_3 },
    Migration { version: 4, name: "orden de las posiciones", up: migration_4 },
    Migration { version: 5, name: "historial de cada posición", up: migration_5 },
];

/// Las tablas de la primera versión. Las bases de antes de las migraciones
/// (versión 0.1.0) ya las tienen: por eso `IF NOT EXISTS`.
fn migration_1(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS cameras (
            id TEXT PRIMARY KEY,
            slug TEXT UNIQUE NOT NULL,
            name TEXT NOT NULL,
            location TEXT NOT NULL,
            ip_address TEXT NOT NULL,
            rtsp_port INTEGER NOT NULL DEFAULT 554,
            visca_port INTEGER NOT NULL DEFAULT 1259,
            rtsp_path TEXT NOT NULL DEFAULT '/1',
            rtsp_user TEXT,
            rtsp_password TEXT,
            ptz_enabled INTEGER NOT NULL DEFAULT 1,
            tracking_enabled INTEGER NOT NULL DEFAULT 0,
            active INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS camera_presets (
            id TEXT PRIMARY KEY,
            camera_id TEXT NOT NULL REFERENCES cameras(id) ON DELETE CASCADE,
            preset_number INTEGER NOT NULL,
            name TEXT NOT NULL,
            description TEXT,
            created_at TEXT NOT NULL,
            UNIQUE(camera_id, preset_number)
        );

        CREATE TABLE IF NOT EXISTS detection_events (
            id TEXT PRIMARY KEY,
            camera_slug TEXT NOT NULL,
            label TEXT NOT NULL,
            start_time TEXT NOT NULL,
            end_time TEXT,
            top_score REAL NOT NULL,
            bbox_x REAL NOT NULL,
            bbox_y REAL NOT NULL,
            bbox_w REAL NOT NULL,
            bbox_h REAL NOT NULL,
            snapshot_path TEXT,
            clip_path TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_events_camera_time
            ON detection_events(camera_slug, start_time DESC);
        "#,
    )?;
    Ok(())
}

/// `camera_presets.thumbnail`. Las bases de 0.1.0 que ya la agregaron con el
/// `ALTER TABLE` de antes la tienen.
fn migration_2(conn: &Connection) -> Result<()> {
    let has_thumbnail: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('camera_presets') WHERE name = 'thumbnail'")?
        .exists([])?;
    if !has_thumbnail {
        conn.execute("ALTER TABLE camera_presets ADD COLUMN thumbnail TEXT", [])?;
    }
    Ok(())
}

/// `camera_presets.position`: el orden en que el operador quiere ver sus
/// posiciones.
fn migration_4(conn: &Connection) -> Result<()> {
    conn.execute("ALTER TABLE camera_presets ADD COLUMN position INTEGER", [])?;
    Ok(())
}

/// Cada vez que se guarda una posición, una versión: su nombre, su foto y
/// adónde apuntaba (pan, tilt y zoom que contestó la cámara; sin respuesta,
/// vacíos). La más nueva es la de ahora; se guardan `PRESET_VERSIONS`
/// (José, 2026-12-20: «que las posiciones puedan ser editadas su posición y
/// guardar historial las 5 últimas»). Va por cámara y número, no por el id
/// de la posición: guardar encima le cambia el id.
fn migration_5(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE preset_versions (
            id TEXT PRIMARY KEY,
            camera_id TEXT NOT NULL,
            preset_number INTEGER NOT NULL,
            name TEXT NOT NULL,
            thumbnail TEXT,
            pan INTEGER,
            tilt INTEGER,
            zoom INTEGER,
            saved_at TEXT NOT NULL
        );
        CREATE INDEX preset_versions_by_preset ON preset_versions (camera_id, preset_number, saved_at);
        "#,
    )?;
    Ok(())
}

/// La cámara fija (una sola: `id` siempre 1) y los puntos con que se
/// calibra cada PTZ con ella.
fn migration_3(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS overview_camera (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            source_kind TEXT NOT NULL,
            source TEXT NOT NULL,
            ndi_ip TEXT,
            enabled INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS overview_points (
            id TEXT PRIMARY KEY,
            camera_id TEXT NOT NULL,
            x REAL NOT NULL,
            y REAL NOT NULL,
            pan INTEGER NOT NULL,
            tilt INTEGER NOT NULL,
            zoom INTEGER,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_overview_points_camera ON overview_points(camera_id);
        "#,
    )?;
    Ok(())
}

/// Una dirección RTSP sin la contraseña (`rtsp://usuario:clave@ip/…` →
/// `rtsp://usuario@ip/…`), para la copia sin contraseñas.
fn without_password(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    let (authority, path) = rest.split_once('/').map_or((rest, None), |(a, p)| (a, Some(p)));
    let Some((userinfo, host)) = authority.rsplit_once('@') else { return url.to_string() };
    let user = userinfo.split(':').next().unwrap_or("");
    let mut out = format!("{scheme}://{user}@{host}");
    if let Some(p) = path {
        out.push('/');
        out.push_str(p);
    }
    out
}

/// Hasta qué migración llegó la base.
fn schema_version(conn: &Connection) -> Result<u32> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Copia la base entera (consistente aunque esté abierta) a `to`.
fn snapshot(conn: &Connection, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if to.exists() {
        std::fs::remove_file(to)?;
    }
    conn.execute("VACUUM INTO ?1", [to.to_string_lossy()])
        .with_context(|| format!("No se pudo copiar la base a {:?}", to))?;
    Ok(())
}

/// Corre las migraciones pendientes, cada una en su transacción: si una
/// falla, esa no deja nada a medias. Devuelve hasta cuál llegó.
fn migrate(conn: &Connection, migrations: &[Migration]) -> Result<u32> {
    let from = schema_version(conn)?;
    let mut current = from;
    for m in migrations.iter().filter(|m| m.version > from) {
        log::info!("Base de datos: migración {} ({})", m.version, m.name);
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let done = (m.up)(conn).and_then(|_| {
            conn.execute_batch(&format!("PRAGMA user_version = {}", m.version))?;
            Ok(())
        });
        match done {
            Ok(()) => conn.execute_batch("COMMIT")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e.context(format!("Falló la migración {} ({})", m.version, m.name)));
            }
        }
        current = m.version;
    }
    Ok(current)
}

impl Db {
    /// Abre la base y la pone al día con las migraciones (ver `Migration`).
    /// Si a una base que ya tenía datos le falta alguna, antes la copia a
    /// `respaldos/`; si una migración falla, deja la base como estaba antes
    /// de la primera (desde esa copia) y devuelve el error.
    pub fn open(path: PathBuf) -> Result<Self> {
        Self::open_with(path, MIGRATIONS)
    }

    fn open_with(path: PathBuf, migrations: &[Migration]) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let conn = Connection::open(&path)
            .with_context(|| format!("No pude abrir DB en {:?}", path))?;
        let current = schema_version(&conn)?;
        let target = migrations.last().map_or(0, |m| m.version);
        if current > target {
            // Una versión más nueva de la app ya la migró (se volvió a una
            // anterior): las migraciones solo agregan, así que se usa igual.
            log::warn!("La base está en la versión {current} y esta app conoce hasta la {target}");
        }
        let has_data: bool = conn
            .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?
            .exists([])?;
        let in_memory = path.as_os_str() == ":memory:";
        let backup = (current < target && has_data && !in_memory).then(|| {
            let stamp = Local::now().format("%Y-%m-%d_%H%M%S");
            path.with_file_name(RESTORE_DIR).join(format!("antes-de-migrar-v{current}-a-v{target}_{stamp}.db"))
        });
        if let Some(to) = &backup {
            snapshot(&conn, to).context("No se migró la base: no se pudo hacer la copia de antes")?;
            log::info!("Copia de la base antes de migrar: {:?}", to);
        }
        if let Err(e) = migrate(&conn, migrations) {
            drop(conn);
            if let Some(from) = &backup {
                std::fs::copy(from, &path)
                    .with_context(|| format!("{e:#}. Y no se pudo volver a la copia {:?}", from))?;
                log::error!("{e:#}: la base volvió a como estaba (copia {:?})", from);
            }
            return Err(e);
        }
        Ok(Self { conn: Arc::new(Mutex::new(conn)) })
    }

    /// Copia la base entera a `to` (para los puntos de restauración).
    pub fn snapshot_to(&self, to: &Path) -> Result<()> {
        snapshot(&self.conn.lock(), to)
    }

    /// Hasta qué migración llegó la base.
    pub fn schema_version(&self) -> Result<u32> {
        schema_version(&self.conn.lock())
    }

    // ---------- Cameras ----------

    pub fn list_cameras(&self) -> Result<Vec<Camera>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, slug, name, location, ip_address, rtsp_port, visca_port,
                    rtsp_path, rtsp_user, rtsp_password, ptz_enabled, tracking_enabled,
                    active, created_at
             FROM cameras WHERE active = 1 ORDER BY name",
        )?;
        let cams = stmt
            .query_map([], row_to_camera)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(cams)
    }

    pub fn get_camera(&self, id: &str) -> Result<Option<Camera>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, slug, name, location, ip_address, rtsp_port, visca_port,
                    rtsp_path, rtsp_user, rtsp_password, ptz_enabled, tracking_enabled,
                    active, created_at
             FROM cameras WHERE id = ?1",
        )?;
        let cam = stmt.query_row([id], row_to_camera).ok();
        Ok(cam)
    }

    pub fn create_camera(&self, mut cam: Camera) -> Result<Camera> {
        if cam.id.is_empty() {
            cam.id = Uuid::new_v4().to_string();
        }
        cam.created_at = Utc::now();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO cameras (id, slug, name, location, ip_address, rtsp_port,
                                  visca_port, rtsp_path, rtsp_user, rtsp_password,
                                  ptz_enabled, tracking_enabled, active, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                cam.id, cam.slug, cam.name, cam.location, cam.ip_address,
                cam.rtsp_port, cam.visca_port, cam.rtsp_path, cam.rtsp_user,
                cam.rtsp_password, cam.ptz_enabled as i32,
                cam.tracking_enabled as i32, cam.active as i32,
                cam.created_at.to_rfc3339(),
            ],
        )?;
        Ok(cam)
    }

    pub fn update_camera(&self, cam: &Camera) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE cameras SET slug=?2, name=?3, location=?4, ip_address=?5,
                rtsp_port=?6, visca_port=?7, rtsp_path=?8, rtsp_user=?9,
                rtsp_password=?10, ptz_enabled=?11, tracking_enabled=?12, active=?13
             WHERE id=?1",
            params![
                cam.id, cam.slug, cam.name, cam.location, cam.ip_address,
                cam.rtsp_port, cam.visca_port, cam.rtsp_path, cam.rtsp_user,
                cam.rtsp_password, cam.ptz_enabled as i32,
                cam.tracking_enabled as i32, cam.active as i32,
            ],
        )?;
        Ok(())
    }

    pub fn delete_camera(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("UPDATE cameras SET active = 0 WHERE id = ?1", [id])?;
        Ok(())
    }

    // ---------- Presets ----------

    pub fn list_presets(&self, camera_id: &str) -> Result<Vec<CameraPreset>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, camera_id, preset_number, name, description, created_at, thumbnail, position
             FROM camera_presets WHERE camera_id = ?1
             ORDER BY position IS NULL, position, preset_number",
        )?;
        let rows = stmt
            .query_map([camera_id], row_to_preset)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn create_preset(&self, mut preset: CameraPreset) -> Result<CameraPreset> {
        if preset.id.is_empty() {
            preset.id = Uuid::new_v4().to_string();
        }
        preset.created_at = Utc::now();
        let conn = self.conn.lock();
        // Guardar encima de una posición la deja en su lugar de la lista.
        if preset.position.is_none() {
            preset.position = conn
                .query_row(
                    "SELECT position FROM camera_presets WHERE camera_id = ?1 AND preset_number = ?2",
                    params![preset.camera_id, preset.preset_number],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional()?
                .flatten();
        }
        conn.execute(
            "INSERT OR REPLACE INTO camera_presets
             (id, camera_id, preset_number, name, description, created_at, thumbnail, position)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                preset.id, preset.camera_id, preset.preset_number,
                preset.name, preset.description, preset.created_at.to_rfc3339(),
                preset.thumbnail, preset.position,
            ],
        )?;
        Ok(preset)
    }

    /// Ordena las posiciones de una cámara como `ids` (la primera, la de
    /// arriba). Las que no estén en `ids` quedan después, en su orden.
    pub fn reorder_presets(&self, camera_id: &str, ids: &[String]) -> Result<Vec<CameraPreset>> {
        let current = self.list_presets(camera_id)?;
        let mut order: Vec<&str> = Vec::new();
        for id in ids {
            if current.iter().any(|p| p.id == *id) && !order.contains(&id.as_str()) {
                order.push(id);
            }
        }
        for p in &current {
            if !order.contains(&p.id.as_str()) {
                order.push(&p.id);
            }
        }
        {
            let mut conn = self.conn.lock();
            let tx = conn.transaction()?;
            for (i, id) in order.iter().enumerate() {
                tx.execute(
                    "UPDATE camera_presets SET position = ?1 WHERE id = ?2 AND camera_id = ?3",
                    params![i as i64, id, camera_id],
                )?;
            }
            tx.commit()?;
        }
        self.list_presets(camera_id)
    }

    pub fn delete_preset(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock();
        // Su historial se va con ella: el número queda libre para otra.
        conn.execute(
            "DELETE FROM preset_versions WHERE (camera_id, preset_number) IN
             (SELECT camera_id, preset_number FROM camera_presets WHERE id = ?1)",
            [id],
        )?;
        conn.execute("DELETE FROM camera_presets WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Le cambia el nombre a una posición (no toca la cámara).
    pub fn rename_preset(&self, id: &str, name: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("UPDATE camera_presets SET name = ?1 WHERE id = ?2", params![name, id])?;
        Ok(())
    }

    /// Anota una versión nueva de una posición que se acaba de guardar
    /// (`preset`, ya en la base) con adónde apunta. Si la posición venía de
    /// antes del historial y no tiene versiones, antes anota la que había
    /// (`before`), sin adónde apuntaba. Deja las `PRESET_VERSIONS` más nuevas.
    pub fn add_preset_version(
        &self,
        preset: &CameraPreset,
        before: Option<&CameraPreset>,
        aim: Option<(i32, i32, u16)>,
    ) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM preset_versions WHERE camera_id = ?1 AND preset_number = ?2",
            params![preset.camera_id, preset.preset_number],
            |r| r.get(0),
        )?;
        if count == 0 {
            if let Some(b) = before {
                tx.execute(
                    "INSERT INTO preset_versions (id, camera_id, preset_number, name, thumbnail, saved_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        Uuid::new_v4().to_string(), b.camera_id, b.preset_number,
                        b.name, b.thumbnail, b.created_at.to_rfc3339(),
                    ],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO preset_versions (id, camera_id, preset_number, name, thumbnail, pan, tilt, zoom, saved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                Uuid::new_v4().to_string(), preset.camera_id, preset.preset_number,
                preset.name, preset.thumbnail,
                aim.map(|a| a.0), aim.map(|a| a.1), aim.map(|a| a.2 as i64),
                preset.created_at.to_rfc3339(),
            ],
        )?;
        tx.execute(
            "DELETE FROM preset_versions WHERE camera_id = ?1 AND preset_number = ?2 AND id NOT IN
             (SELECT id FROM preset_versions WHERE camera_id = ?1 AND preset_number = ?2
              ORDER BY saved_at DESC, rowid DESC LIMIT ?3)",
            params![preset.camera_id, preset.preset_number, PRESET_VERSIONS as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Las versiones de una posición, la más nueva (la de ahora) primero.
    pub fn preset_versions(&self, camera_id: &str, preset_number: u8) -> Result<Vec<PresetVersion>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, camera_id, preset_number, name, thumbnail, pan, tilt, zoom, saved_at
             FROM preset_versions WHERE camera_id = ?1 AND preset_number = ?2
             ORDER BY saved_at DESC, rowid DESC",
        )?;
        let rows = stmt
            .query_map(params![camera_id, preset_number], row_to_version)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_preset_version(&self, id: &str) -> Result<Option<PresetVersion>> {
        let conn = self.conn.lock();
        Ok(conn
            .query_row(
                "SELECT id, camera_id, preset_number, name, thumbnail, pan, tilt, zoom, saved_at
                 FROM preset_versions WHERE id = ?1",
                [id],
                row_to_version,
            )
            .optional()?)
    }

    pub fn get_preset(&self, camera_id: &str, preset_number: u8) -> Result<Option<CameraPreset>> {
        let conn = self.conn.lock();
        Ok(conn
            .query_row(
                "SELECT id, camera_id, preset_number, name, description, created_at, thumbnail, position
                 FROM camera_presets WHERE camera_id = ?1 AND preset_number = ?2",
                params![camera_id, preset_number],
                row_to_preset,
            )
            .optional()?)
    }

    // ---------- Cámara fija ----------

    pub fn get_overview(&self) -> Result<Option<OverviewCamera>> {
        let conn = self.conn.lock();
        let row = conn
            .query_row(
                "SELECT source_kind, source, ndi_ip, enabled FROM overview_camera WHERE id = 1",
                [],
                |r| {
                    Ok(OverviewCamera {
                        source_kind: r.get(0)?,
                        source: r.get(1)?,
                        ndi_ip: r.get(2)?,
                        enabled: r.get::<_, i32>(3)? != 0,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn set_overview(&self, o: &OverviewCamera) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO overview_camera (id, source_kind, source, ndi_ip, enabled) VALUES (1, ?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET source_kind = ?1, source = ?2, ndi_ip = ?3, enabled = ?4",
            params![o.source_kind, o.source, o.ndi_ip, o.enabled as i32],
        )?;
        Ok(())
    }

    /// Los puntos de calibración de una cámara (o de todas), en el orden en
    /// que se tomaron.
    pub fn list_overview_points(&self, camera_id: Option<&str>) -> Result<Vec<OverviewPoint>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, camera_id, x, y, pan, tilt, zoom, created_at FROM overview_points
             WHERE ?1 IS NULL OR camera_id = ?1 ORDER BY created_at, rowid",
        )?;
        let rows = stmt
            .query_map([camera_id], |r| {
                let created: String = r.get(7)?;
                Ok(OverviewPoint {
                    id: r.get(0)?,
                    camera_id: r.get(1)?,
                    x: r.get::<_, f64>(2)? as f32,
                    y: r.get::<_, f64>(3)? as f32,
                    pan: r.get(4)?,
                    tilt: r.get(5)?,
                    zoom: r.get(6)?,
                    created_at: DateTime::parse_from_rfc3339(&created)
                        .map(|d| d.with_timezone(&Utc))
                        .unwrap_or_else(|_| Utc::now()),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn add_overview_point(&self, mut p: OverviewPoint) -> Result<OverviewPoint> {
        if p.id.is_empty() {
            p.id = Uuid::new_v4().to_string();
        }
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO overview_points (id, camera_id, x, y, pan, tilt, zoom, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                p.id, p.camera_id, f64::from(p.x), f64::from(p.y), p.pan, p.tilt, p.zoom,
                p.created_at.to_rfc3339(),
            ],
        )?;
        Ok(p)
    }

    pub fn delete_overview_point(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM overview_points WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn clear_overview_points(&self, camera_id: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM overview_points WHERE camera_id = ?1", [camera_id])?;
        Ok(())
    }

    // ---------- Events ----------

    pub fn create_event(&self, mut ev: DetectionEvent) -> Result<DetectionEvent> {
        if ev.id.is_empty() {
            ev.id = Uuid::new_v4().to_string();
        }
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO detection_events
             (id, camera_slug, label, start_time, end_time, top_score,
              bbox_x, bbox_y, bbox_w, bbox_h, snapshot_path, clip_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                ev.id, ev.camera_slug, ev.label,
                ev.start_time.to_rfc3339(),
                ev.end_time.map(|t| t.to_rfc3339()),
                ev.top_score,
                ev.bbox_x, ev.bbox_y, ev.bbox_w, ev.bbox_h,
                ev.snapshot_path, ev.clip_path,
            ],
        )?;
        Ok(ev)
    }

    /// Anota que el detector vio algo. Si es lo mismo, en la misma cámara, y
    /// lo vio hace menos de `gap`, alarga esa visita en vez de sumar una fila:
    /// el detector avisa cada 5 s mientras ve a alguien y en un culto eran
    /// ~1,400 filas por cámara.
    pub fn record_detection(&self, ev: DetectionEvent, gap: chrono::Duration) -> Result<()> {
        {
            let conn = self.conn.lock();
            let last: Option<(String, String, Option<String>, f32)> = conn
                .query_row(
                    "SELECT id, start_time, end_time, top_score FROM detection_events
                     WHERE camera_slug = ?1 AND label = ?2
                     ORDER BY start_time DESC LIMIT 1",
                    params![ev.camera_slug, ev.label],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .ok();
            if let Some((id, start, end, score)) = last {
                let seen = end.as_deref().unwrap_or(&start);
                if let Ok(seen) = DateTime::parse_from_rfc3339(seen) {
                    let since = ev.start_time - seen.with_timezone(&Utc);
                    if since >= chrono::Duration::zero() && since <= gap {
                        conn.execute(
                            "UPDATE detection_events SET end_time = ?2, top_score = ?3 WHERE id = ?1",
                            params![id, ev.start_time.to_rfc3339(), score.max(ev.top_score)],
                        )?;
                        return Ok(());
                    }
                }
            }
        }
        self.create_event(ev).map(|_| ())
    }

    /// Borra lo anterior a `before`. Devuelve cuántas filas borró.
    pub fn delete_events_before(&self, before: DateTime<Utc>) -> Result<usize> {
        let conn = self.conn.lock();
        // Las fechas son RFC 3339 en UTC: se comparan como texto.
        Ok(conn.execute(
            "DELETE FROM detection_events WHERE COALESCE(end_time, start_time) < ?1",
            [before.to_rfc3339()],
        )?)
    }

    pub fn clear_events(&self) -> Result<usize> {
        let conn = self.conn.lock();
        Ok(conn.execute("DELETE FROM detection_events", [])?)
    }

    // ---------- Copia de seguridad ----------

    /// Las cámaras activas y sus posiciones. Las contraseñas solo si se piden.
    pub fn export_backup(&self, with_passwords: bool, settings: serde_json::Value) -> Result<Backup> {
        let mut cameras = self.list_cameras()?;
        if !with_passwords {
            for c in &mut cameras {
                c.rtsp_password = None;
            }
        }
        let mut presets = Vec::new();
        let mut overview_points = Vec::new();
        for c in &cameras {
            presets.extend(self.list_presets(&c.id)?);
            overview_points.extend(self.list_overview_points(Some(&c.id))?);
        }
        let mut overview = self.get_overview()?;
        if let Some(o) = overview.as_mut().filter(|o| !with_passwords && o.source_kind == "rtsp") {
            o.source = without_password(&o.source);
        }
        Ok(Backup {
            app: BACKUP_APP.to_string(),
            version: 1,
            exported_at: Utc::now(),
            cameras,
            presets,
            settings,
            overview,
            overview_points,
        })
    }

    /// Carga una copia sin borrar nada: cada cámara se junta con la que tenga
    /// el mismo identificador o el mismo nombre interno (slug), si existe, y
    /// si no se agrega. Una contraseña que no viene en la copia no borra la
    /// que ya había.
    pub fn import_backup(&self, backup: &Backup) -> Result<ImportSummary> {
        if backup.app != BACKUP_APP {
            anyhow::bail!("Este archivo no es una copia de {}", BACKUP_APP);
        }
        let mut summary = ImportSummary::default();
        let existing: Vec<Camera> = {
            let conn = self.conn.lock();
            let mut stmt = conn.prepare(
                "SELECT id, slug, name, location, ip_address, rtsp_port, visca_port,
                        rtsp_path, rtsp_user, rtsp_password, ptz_enabled, tracking_enabled,
                        active, created_at
                 FROM cameras",
            )?;
            let rows = stmt.query_map([], row_to_camera)?.collect::<Result<Vec<_>, _>>()?;
            rows
        };
        for cam in &backup.cameras {
            let found = existing
                .iter()
                .find(|e| e.id == cam.id)
                .or_else(|| existing.iter().find(|e| e.slug == cam.slug));
            match found {
                Some(old) => {
                    let mut merged = cam.clone();
                    merged.id = old.id.clone();
                    merged.slug = old.slug.clone();
                    merged.active = true;
                    if merged.rtsp_password.is_none() {
                        merged.rtsp_password = old.rtsp_password.clone();
                    }
                    self.update_camera(&merged)?;
                    summary.camera_ids.insert(cam.id.clone(), old.id.clone());
                    summary.cameras_updated += 1;
                }
                None => {
                    let mut new = cam.clone();
                    new.active = true;
                    let created = self.create_camera(new)?;
                    summary.camera_ids.insert(cam.id.clone(), created.id);
                    summary.cameras_added += 1;
                }
            }
        }
        for p in &backup.presets {
            let Some(camera_id) = summary.camera_ids.get(&p.camera_id) else { continue };
            let mut preset = p.clone();
            preset.camera_id = camera_id.clone();
            preset.id = String::new();
            {
                // Reemplaza la del mismo número; el id de la copia puede
                // chocar con otra fila.
                let conn = self.conn.lock();
                conn.execute(
                    "DELETE FROM camera_presets WHERE camera_id = ?1 AND preset_number = ?2",
                    params![preset.camera_id, preset.preset_number],
                )?;
            }
            let created_at = preset.created_at;
            let saved = self.create_preset(preset)?;
            // create_preset pone la fecha de hoy: se conserva la original.
            let conn = self.conn.lock();
            conn.execute(
                "UPDATE camera_presets SET created_at = ?2 WHERE id = ?1",
                params![saved.id, created_at.to_rfc3339()],
            )?;
            summary.presets += 1;
        }
        if let Some(o) = &backup.overview {
            // Sin contraseña en la copia, se conserva la de aquí si es la
            // misma dirección.
            let mut o = o.clone();
            if let Some(here) = self.get_overview()? {
                if o.source_kind == "rtsp" && here.source_kind == "rtsp" && without_password(&here.source) == o.source {
                    o.source = here.source;
                }
            }
            self.set_overview(&o)?;
        }
        // La calibración de cada cámara que la trae reemplaza la de aquí.
        let mut cleared = std::collections::HashSet::new();
        for p in &backup.overview_points {
            let Some(camera_id) = summary.camera_ids.get(&p.camera_id) else { continue };
            if cleared.insert(camera_id.clone()) {
                self.clear_overview_points(camera_id)?;
            }
            self.add_overview_point(OverviewPoint { id: String::new(), camera_id: camera_id.clone(), ..p.clone() })?;
            summary.overview_points += 1;
        }
        Ok(summary)
    }

    pub fn list_events(
        &self,
        camera_slug: Option<&str>,
        label: Option<&str>,
        limit: i64,
    ) -> Result<Vec<DetectionEvent>> {
        let conn = self.conn.lock();
        let (sql, args): (String, Vec<String>) = match (camera_slug, label) {
            (Some(c), Some(l)) => (
                "SELECT id, camera_slug, label, start_time, end_time, top_score,
                        bbox_x, bbox_y, bbox_w, bbox_h, snapshot_path, clip_path
                 FROM detection_events
                 WHERE camera_slug=?1 AND label=?2
                 ORDER BY start_time DESC LIMIT ?3"
                    .to_string(),
                vec![c.to_string(), l.to_string(), limit.to_string()],
            ),
            (Some(c), None) => (
                "SELECT id, camera_slug, label, start_time, end_time, top_score,
                        bbox_x, bbox_y, bbox_w, bbox_h, snapshot_path, clip_path
                 FROM detection_events WHERE camera_slug=?1
                 ORDER BY start_time DESC LIMIT ?2"
                    .to_string(),
                vec![c.to_string(), limit.to_string()],
            ),
            _ => (
                "SELECT id, camera_slug, label, start_time, end_time, top_score,
                        bbox_x, bbox_y, bbox_w, bbox_h, snapshot_path, clip_path
                 FROM detection_events
                 ORDER BY start_time DESC LIMIT ?1"
                    .to_string(),
                vec![limit.to_string()],
            ),
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), row_to_event)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

fn row_to_camera(row: &rusqlite::Row) -> rusqlite::Result<Camera> {
    let created_at: String = row.get(13)?;
    Ok(Camera {
        id: row.get(0)?,
        slug: row.get(1)?,
        name: row.get(2)?,
        location: row.get(3)?,
        ip_address: row.get(4)?,
        rtsp_port: row.get::<_, i64>(5)? as u16,
        visca_port: row.get::<_, i64>(6)? as u16,
        rtsp_path: row.get(7)?,
        rtsp_user: row.get(8)?,
        rtsp_password: row.get(9)?,
        ptz_enabled: row.get::<_, i32>(10)? != 0,
        tracking_enabled: row.get::<_, i32>(11)? != 0,
        active: row.get::<_, i32>(12)? != 0,
        created_at: DateTime::parse_from_rfc3339(&created_at)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
    })
}

fn row_to_version(row: &rusqlite::Row) -> rusqlite::Result<PresetVersion> {
    let saved_at: String = row.get(8)?;
    Ok(PresetVersion {
        id: row.get(0)?,
        camera_id: row.get(1)?,
        preset_number: row.get::<_, i64>(2)? as u8,
        name: row.get(3)?,
        thumbnail: row.get(4)?,
        pan: row.get(5)?,
        tilt: row.get(6)?,
        zoom: row.get::<_, Option<i64>>(7)?.map(|z| z as u16),
        saved_at: DateTime::parse_from_rfc3339(&saved_at)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
    })
}

fn row_to_preset(row: &rusqlite::Row) -> rusqlite::Result<CameraPreset> {
    let created_at: String = row.get(5)?;
    Ok(CameraPreset {
        id: row.get(0)?,
        camera_id: row.get(1)?,
        preset_number: row.get::<_, i64>(2)? as u8,
        name: row.get(3)?,
        description: row.get(4)?,
        created_at: DateTime::parse_from_rfc3339(&created_at)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        thumbnail: row.get(6)?,
        position: row.get(7)?,
    })
}

fn row_to_event(row: &rusqlite::Row) -> rusqlite::Result<DetectionEvent> {
    let start: String = row.get(3)?;
    let end: Option<String> = row.get(4)?;
    Ok(DetectionEvent {
        id: row.get(0)?,
        camera_slug: row.get(1)?,
        label: row.get(2)?,
        start_time: DateTime::parse_from_rfc3339(&start)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        end_time: end.and_then(|s| {
            DateTime::parse_from_rfc3339(&s)
                .ok()
                .map(|d| d.with_timezone(&Utc))
        }),
        top_score: row.get(5)?,
        bbox_x: row.get(6)?,
        bbox_y: row.get(7)?,
        bbox_w: row.get(8)?,
        bbox_h: row.get(9)?,
        snapshot_path: row.get(10)?,
        clip_path: row.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    //! Contrato de la capa de persistencia. Cubren lo que usa la app de
    //! `rusqlite` para que una actualización de la librería (o del SQLite
    //! incluido) no cambie el comportamiento sin que nadie se entere.

    use super::*;
    use chrono::Duration;

    fn db_en_memoria() -> Db {
        Db::open(PathBuf::from(":memory:")).expect("abrir DB en memoria")
    }

    /// Una carpeta temporal nueva para un test.
    fn carpeta(nombre: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("paz-cams-test-{nombre}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Una base como la deja la versión 0.1.0: sin `user_version` y sin la
    /// columna de la foto.
    fn base_vieja(path: &Path) {
        let conn = Connection::open(path).unwrap();
        migration_1(&conn).unwrap();
        conn.execute(
            "INSERT INTO cameras (id, slug, name, location, ip_address, created_at)
             VALUES ('c1', 'templo', 'Templo', 'Nave', '192.168.0.19', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO camera_presets (id, camera_id, preset_number, name, created_at)
             VALUES ('p1', 'c1', 1, 'Púlpito', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
    }

    fn respaldos(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir.join(RESTORE_DIR))
            .map(|r| r.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn migra_una_base_de_la_version_anterior_sin_perder_nada() {
        let dir = carpeta("migra");
        let path = dir.join("paz-cams.db");
        base_vieja(&path);
        let db = Db::open(path.clone()).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.last().unwrap().version);
        let cams = db.list_cameras().unwrap();
        assert_eq!(cams.len(), 1);
        let presets = db.list_presets("c1").unwrap();
        assert_eq!(presets[0].name, "Púlpito");
        assert_eq!(presets[0].thumbnail, None);
        // Antes de migrar, una copia.
        assert_eq!(respaldos(&dir).len(), 1);
        drop(db);
        // Abrirla otra vez no migra ni copia nada.
        Db::open(path).unwrap();
        assert_eq!(respaldos(&dir).len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn cada_posicion_guarda_sus_ultimas_versiones() {
        // José, 2026-12-20: «guardar historial las 5 últimas».
        let dir = carpeta("versiones");
        let path = dir.join("paz-cams.db");
        base_vieja(&path);
        let db = Db::open(path).unwrap();
        // La de antes del historial (sin adónde apuntaba) entra la primera vez.
        let vieja = db.get_preset("c1", 1).unwrap().unwrap();
        let mut p = vieja.clone();
        for i in 0..8 {
            p = db
                .create_preset(CameraPreset { id: String::new(), name: format!("Púlpito {i}"), ..p.clone() })
                .unwrap();
            db.add_preset_version(&p, Some(&vieja), Some((i, -i, 0x1000))).unwrap();
        }
        let v = db.preset_versions("c1", 1).unwrap();
        assert_eq!(v.len(), PRESET_VERSIONS);
        assert_eq!(v[0].name, "Púlpito 7");
        assert_eq!((v[0].pan, v[0].tilt, v[0].zoom), (Some(7), Some(-7), Some(0x1000)));
        assert_eq!(v.last().unwrap().name, "Púlpito 2");
        assert_eq!(db.get_preset_version(&v[1].id).unwrap().unwrap().name, "Púlpito 6");
        // Una que solo tenía la de antes: queda sin adónde apuntaba.
        let mut sola = vieja.clone();
        sola.preset_number = 2;
        let sola = db.create_preset(CameraPreset { id: String::new(), ..sola }).unwrap();
        let antes = sola.clone();
        let nueva = db.create_preset(CameraPreset { id: String::new(), name: "Coro".into(), ..sola }).unwrap();
        db.add_preset_version(&nueva, Some(&antes), None).unwrap();
        let v2 = db.preset_versions("c1", 2).unwrap();
        assert_eq!(v2.len(), 2);
        assert_eq!(v2[1].pan, None);
        // Renombrar no toca el historial; borrar la posición se lo lleva.
        db.rename_preset(&p.id, "Altar").unwrap();
        assert_eq!(db.get_preset("c1", 1).unwrap().unwrap().name, "Altar");
        assert_eq!(db.preset_versions("c1", 1).unwrap().len(), PRESET_VERSIONS);
        db.delete_preset(&p.id).unwrap();
        assert!(db.preset_versions("c1", 1).unwrap().is_empty());
        assert_eq!(db.preset_versions("c1", 2).unwrap().len(), 2);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn una_base_nueva_no_necesita_copia() {
        let dir = carpeta("nueva");
        let db = Db::open(dir.join("paz-cams.db")).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.last().unwrap().version);
        assert!(respaldos(&dir).is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    fn migration_rota(conn: &Connection) -> Result<()> {
        conn.execute("ALTER TABLE cameras ADD COLUMN a_medias TEXT", [])?;
        anyhow::bail!("algo salió mal")
    }

    #[test]
    fn si_una_migracion_falla_la_base_queda_como_estaba() {
        let dir = carpeta("falla");
        let path = dir.join("paz-cams.db");
        base_vieja(&path);
        let con_rota = [
            Migration { version: 1, name: "tablas", up: migration_1 },
            Migration { version: 2, name: "foto", up: migration_2 },
            Migration { version: 3, name: "rota", up: migration_rota },
        ];
        let err = Db::open_with(path.clone(), &con_rota).err().expect("tenía que fallar");
        assert!(format!("{err:#}").contains("migración 3"), "{err:#}");
        // Como antes de abrirla: versión 0, sin la foto ni la columna a medias, con sus datos.
        let conn = Connection::open(&path).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), 0);
        let columnas: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('cameras')")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(!columnas.contains(&"a_medias".to_string()));
        let n: i64 = conn.query_row("SELECT count(*) FROM camera_presets", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        drop(conn);
        // La versión buena de la app la migra bien después.
        assert!(Db::open(path).is_ok());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn la_copia_de_la_base_se_puede_abrir() {
        let dir = carpeta("copia");
        let db = Db::open(dir.join("paz-cams.db")).unwrap();
        db.create_camera(camara("templo", "Templo")).unwrap();
        let copia = dir.join("copia.db");
        db.snapshot_to(&copia).unwrap();
        // Otra vez sobre la misma (VACUUM INTO no sobrescribe solo).
        db.snapshot_to(&copia).unwrap();
        let otra = Db::open(copia).unwrap();
        assert_eq!(otra.list_cameras().unwrap().len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    fn camara(slug: &str, nombre: &str) -> Camera {
        Camera {
            id: String::new(),
            slug: slug.to_string(),
            name: nombre.to_string(),
            location: "Templo".to_string(),
            ip_address: "192.168.1.100".to_string(),
            rtsp_port: 554,
            visca_port: 1259,
            rtsp_path: "/1".to_string(),
            rtsp_user: Some("admin".to_string()),
            rtsp_password: None,
            ptz_enabled: true,
            tracking_enabled: false,
            active: true,
            created_at: Utc::now(),
        }
    }

    fn evento(slug: &str, label: &str, inicio: DateTime<Utc>) -> DetectionEvent {
        DetectionEvent {
            id: String::new(),
            camera_slug: slug.to_string(),
            label: label.to_string(),
            start_time: inicio,
            end_time: None,
            top_score: 0.87,
            bbox_x: 0.1,
            bbox_y: 0.2,
            bbox_w: 0.3,
            bbox_h: 0.4,
            snapshot_path: None,
            clip_path: Some("/tmp/clip.mp4".to_string()),
        }
    }

    #[test]
    fn camaras_crear_leer_actualizar_y_borrar() {
        let db = db_en_memoria();
        let creada = db.create_camera(camara("altar", "Altar")).unwrap();
        assert!(!creada.id.is_empty(), "debe asignar un UUID");

        let leida = db.get_camera(&creada.id).unwrap().expect("existe");
        assert_eq!(leida.slug, "altar");
        assert_eq!(leida.rtsp_port, 554);
        assert_eq!(leida.visca_port, 1259);
        assert_eq!(leida.rtsp_user.as_deref(), Some("admin"));
        assert_eq!(leida.rtsp_password, None);
        assert!(leida.ptz_enabled && !leida.tracking_enabled && leida.active);
        assert_eq!(leida.created_at.timestamp(), creada.created_at.timestamp());

        let mut cambiada = leida.clone();
        cambiada.name = "Altar principal".to_string();
        cambiada.tracking_enabled = true;
        cambiada.rtsp_password = Some("secreta".to_string());
        db.update_camera(&cambiada).unwrap();
        let releida = db.get_camera(&creada.id).unwrap().unwrap();
        assert_eq!(releida.name, "Altar principal");
        assert!(releida.tracking_enabled);
        assert_eq!(releida.rtsp_password.as_deref(), Some("secreta"));

        // El borrado es lógico: desaparece del listado pero sigue en la tabla.
        db.create_camera(camara("coro", "Coro")).unwrap();
        assert_eq!(db.list_cameras().unwrap().len(), 2);
        db.delete_camera(&creada.id).unwrap();
        let activas = db.list_cameras().unwrap();
        assert_eq!(activas.len(), 1);
        assert_eq!(activas[0].slug, "coro");
        assert!(!db.get_camera(&creada.id).unwrap().unwrap().active);
        assert!(db.get_camera("no-existe").unwrap().is_none());
    }

    #[test]
    fn slug_duplicado_falla() {
        let db = db_en_memoria();
        db.create_camera(camara("altar", "Altar")).unwrap();
        assert!(db.create_camera(camara("altar", "Otra")).is_err());
    }

    #[test]
    fn las_posiciones_se_pueden_ordenar() {
        // José, 2026-12-14: editar el orden de las posiciones guardadas.
        let db = db_en_memoria();
        let cam = db.create_camera(camara("altar", "Altar")).unwrap();
        let nuevo = |n: u8, nombre: &str| CameraPreset {
            id: String::new(),
            camera_id: cam.id.clone(),
            preset_number: n,
            name: nombre.to_string(),
            description: None,
            created_at: Utc::now(),
            thumbnail: None,
            position: None,
        };
        let general = db.create_preset(nuevo(1, "General")).unwrap();
        let pulpito = db.create_preset(nuevo(2, "Púlpito")).unwrap();
        let coro = db.create_preset(nuevo(3, "Coro")).unwrap();
        let nombres = |db: &Db| db.list_presets(&cam.id).unwrap().into_iter().map(|p| p.name).collect::<Vec<_>>();

        let lista = db.reorder_presets(&cam.id, &[coro.id.clone(), general.id.clone()]).unwrap();
        // La que no se nombró queda al final.
        assert_eq!(lista.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Coro", "General", "Púlpito"]);

        // Guardar encima de una la deja en su lugar.
        db.create_preset(nuevo(1, "Plano general")).unwrap();
        assert_eq!(nombres(&db), ["Coro", "Plano general", "Púlpito"]);

        // Una nueva va al final.
        db.create_preset(nuevo(4, "Bautisterio")).unwrap();
        assert_eq!(nombres(&db), ["Coro", "Plano general", "Púlpito", "Bautisterio"]);

        // Ids repetidos o de otra cámara no cuentan.
        let lista = db
            .reorder_presets(&cam.id, &[pulpito.id.clone(), pulpito.id.clone(), "otra".into()])
            .unwrap();
        assert_eq!(lista[0].name, "Púlpito");
        assert_eq!(lista.len(), 4);
    }

    #[test]
    fn presets_se_listan_en_orden_y_se_reemplazan() {
        let db = db_en_memoria();
        let cam = db.create_camera(camara("altar", "Altar")).unwrap();
        let nuevo = |n: u8, nombre: &str| CameraPreset {
            id: String::new(),
            camera_id: cam.id.clone(),
            preset_number: n,
            name: nombre.to_string(),
            description: None,
            created_at: Utc::now(),
            thumbnail: (n == 5).then(|| "data:image/jpeg;base64,AAAA".to_string()),
            position: None,
        };
        db.create_preset(nuevo(5, "Púlpito")).unwrap();
        let p1 = db.create_preset(nuevo(1, "General")).unwrap();

        let lista = db.list_presets(&cam.id).unwrap();
        let numeros: Vec<u8> = lista.iter().map(|p| p.preset_number).collect();
        assert_eq!(numeros, vec![1, 5]);
        assert_eq!(lista[1].thumbnail.as_deref(), Some("data:image/jpeg;base64,AAAA"));
        assert_eq!(lista[0].thumbnail, None);

        // INSERT OR REPLACE: mismo número de preset en la misma cámara reemplaza.
        db.create_preset(nuevo(1, "Plano general")).unwrap();
        let lista = db.list_presets(&cam.id).unwrap();
        assert_eq!(lista.len(), 2);
        assert_eq!(lista[0].name, "Plano general");

        db.delete_preset(&lista[0].id).unwrap();
        assert_eq!(db.list_presets(&cam.id).unwrap().len(), 1);
        db.delete_preset(&p1.id).unwrap(); // ya no existe: no debe fallar
    }

    #[test]
    fn eventos_filtran_ordenan_y_respetan_el_limite() {
        let db = db_en_memoria();
        let t0 = Utc::now();
        db.create_event(evento("altar", "person", t0)).unwrap();
        db.create_event(evento("altar", "person", t0 + Duration::seconds(10))).unwrap();
        db.create_event(evento("altar", "dog", t0 + Duration::seconds(20))).unwrap();
        let mut cerrado = evento("coro", "person", t0 + Duration::seconds(30));
        cerrado.end_time = Some(t0 + Duration::seconds(45));
        db.create_event(cerrado).unwrap();

        let todos = db.list_events(None, None, 100).unwrap();
        assert_eq!(todos.len(), 4);
        assert_eq!(todos[0].camera_slug, "coro", "más reciente primero");
        assert_eq!(
            todos[0].end_time.map(|t| t.timestamp()),
            Some((t0 + Duration::seconds(45)).timestamp())
        );
        assert!(todos[1].end_time.is_none());
        assert!((todos[0].top_score - 0.87).abs() < 1e-6);
        assert!((todos[0].bbox_h - 0.4).abs() < 1e-6);
        assert_eq!(todos[0].clip_path.as_deref(), Some("/tmp/clip.mp4"));

        assert_eq!(db.list_events(Some("altar"), None, 100).unwrap().len(), 3);
        assert_eq!(db.list_events(Some("altar"), Some("person"), 100).unwrap().len(), 2);
        // El LIMIT se pasa como texto (params_from_iter de Strings).
        assert_eq!(db.list_events(None, None, 2).unwrap().len(), 2);
        assert_eq!(db.list_events(Some("altar"), None, 1).unwrap().len(), 1);
        assert_eq!(db.list_events(Some("altar"), Some("person"), 1).unwrap().len(), 1);
    }

    #[test]
    fn una_visita_seguida_es_una_sola_fila() {
        let db = db_en_memoria();
        let t0 = Utc::now() - Duration::minutes(30);
        let gap = Duration::seconds(60);
        for s in [0, 5, 10, 50] {
            db.record_detection(evento("altar", "person", t0 + Duration::seconds(s)), gap).unwrap();
        }
        // Otra cámara y otra cosa no se juntan con esa.
        db.record_detection(evento("coro", "person", t0 + Duration::seconds(12)), gap).unwrap();
        // Dos minutos sin verlo: visita nueva.
        db.record_detection(evento("altar", "person", t0 + Duration::seconds(200)), gap).unwrap();

        let altar = db.list_events(Some("altar"), None, 100).unwrap();
        assert_eq!(altar.len(), 2);
        assert_eq!(altar[1].start_time.timestamp(), t0.timestamp());
        assert_eq!(altar[1].end_time.map(|t| t.timestamp()), Some((t0 + Duration::seconds(50)).timestamp()));
        assert_eq!(db.list_events(Some("coro"), None, 100).unwrap().len(), 1);
    }

    #[test]
    fn el_historial_se_borra_por_fecha_y_entero() {
        let db = db_en_memoria();
        let ahora = Utc::now();
        db.create_event(evento("altar", "person", ahora - Duration::days(40))).unwrap();
        let mut largo = evento("altar", "person", ahora - Duration::days(31));
        largo.end_time = Some(ahora - Duration::days(29)); // terminó dentro del plazo
        db.create_event(largo).unwrap();
        db.create_event(evento("coro", "person", ahora - Duration::days(1))).unwrap();

        assert_eq!(db.delete_events_before(ahora - Duration::days(30)).unwrap(), 1);
        assert_eq!(db.list_events(None, None, 100).unwrap().len(), 2);
        assert_eq!(db.clear_events().unwrap(), 2);
        assert!(db.list_events(None, None, 100).unwrap().is_empty());
    }

    #[test]
    fn la_copia_de_seguridad_pasa_a_otra_base() {
        let origen = db_en_memoria();
        let mut altar = camara("altar", "Altar");
        altar.rtsp_password = Some("secreta".to_string());
        let altar = origen.create_camera(altar).unwrap();
        let coro = origen.create_camera(camara("coro", "Coro")).unwrap();
        for (n, nombre) in [(1, "General"), (2, "Púlpito")] {
            origen
                .create_preset(CameraPreset {
                    id: String::new(),
                    camera_id: altar.id.clone(),
                    preset_number: n,
                    name: nombre.to_string(),
                    description: None,
                    created_at: Utc::now(),
                    thumbnail: None,
                    position: None,
                })
                .unwrap();
        }
        let ajustes = serde_json::json!({ "x": 1 });
        let sin_claves = origen.export_backup(false, ajustes.clone()).unwrap();
        assert!(sin_claves.cameras.iter().all(|c| c.rtsp_password.is_none()));
        assert_eq!(sin_claves.presets.len(), 2);
        let con_claves = origen.export_backup(true, ajustes).unwrap();
        // Ida y vuelta por JSON, como en el archivo.
        let texto = serde_json::to_string(&con_claves).unwrap();
        let mut copia: Backup = serde_json::from_str(&texto).unwrap();
        // create_preset pone la fecha de hoy; en la copia son de hace días.
        for p in &mut copia.presets {
            p.created_at = Utc::now() - Duration::days(3);
        }

        // En la otra PC ya había un "coro" (otro id) con su clave.
        let destino = db_en_memoria();
        let mut coro_aqui = camara("coro", "Coro viejo");
        coro_aqui.rtsp_password = Some("de-aqui".to_string());
        let coro_aqui = destino.create_camera(coro_aqui).unwrap();
        let r = destino.import_backup(&copia).unwrap();
        assert_eq!((r.cameras_added, r.cameras_updated, r.presets), (1, 1, 2));
        assert_eq!(r.camera_ids[&altar.id], altar.id, "una cámara nueva conserva su id");
        assert_eq!(r.camera_ids[&coro.id], coro_aqui.id, "se junta por slug");

        let coro_ahora = destino.get_camera(&coro_aqui.id).unwrap().unwrap();
        assert_eq!(coro_ahora.name, "Coro");
        assert_eq!(coro_ahora.rtsp_password.as_deref(), Some("de-aqui"), "la copia no traía clave");
        let altar_ahora = destino.get_camera(&altar.id).unwrap().unwrap();
        assert_eq!(altar_ahora.rtsp_password.as_deref(), Some("secreta"));
        let pos = destino.list_presets(&altar.id).unwrap();
        assert_eq!(pos.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["General", "Púlpito"]);
        assert!(pos[0].created_at < Utc::now() - Duration::days(2), "conserva la fecha");

        // Cargarla dos veces no duplica nada.
        destino.import_backup(&copia).unwrap();
        assert_eq!(destino.list_cameras().unwrap().len(), 2);
        assert_eq!(destino.list_presets(&altar.id).unwrap().len(), 2);

        let mut ajena = copia.clone();
        ajena.app = "Otra app".to_string();
        assert!(destino.import_backup(&ajena).is_err());
    }

    #[test]
    fn guarda_la_camara_fija_y_su_calibracion() {
        let db = db_en_memoria();
        assert_eq!(db.get_overview().unwrap(), None, "sin cámara fija, como siempre");
        let fija = OverviewCamera {
            source_kind: "ndi".into(),
            source: "MESA (Cámara fija)".into(),
            ndi_ip: Some("192.168.0.40".into()),
            enabled: true,
        };
        db.set_overview(&fija).unwrap();
        assert_eq!(db.get_overview().unwrap(), Some(fija));
        let rtsp = OverviewCamera {
            source_kind: "rtsp".into(),
            source: "rtsp://admin:clave@192.168.0.30:554/1".into(),
            ndi_ip: None,
            enabled: false,
        };
        db.set_overview(&rtsp).unwrap();
        assert_eq!(db.get_overview().unwrap(), Some(rtsp.clone()), "hay una sola");

        let altar = db.create_camera(camara("altar", "Altar")).unwrap();
        let coro = db.create_camera(camara("coro", "Coro")).unwrap();
        let punto = |camera_id: &str, x: f32, pan: i16| OverviewPoint {
            id: String::new(),
            camera_id: camera_id.to_string(),
            x,
            y: 0.7,
            pan,
            tilt: -40,
            zoom: Some(0x1000),
            created_at: Utc::now(),
        };
        let p1 = db.add_overview_point(punto(&altar.id, 0.2, -900)).unwrap();
        db.add_overview_point(punto(&altar.id, 0.8, 900)).unwrap();
        db.add_overview_point(punto(&coro.id, 0.5, 10)).unwrap();
        let del_altar = db.list_overview_points(Some(&altar.id)).unwrap();
        assert_eq!(del_altar.iter().map(|p| p.pan).collect::<Vec<_>>(), vec![-900, 900], "en el orden en que se tomaron");
        assert_eq!(del_altar[0].tilt, -40);
        assert_eq!(del_altar[0].zoom, Some(0x1000));
        assert!((del_altar[0].x - 0.2).abs() < 1e-6);
        assert_eq!(db.list_overview_points(None).unwrap().len(), 3);
        db.delete_overview_point(&p1.id).unwrap();
        assert_eq!(db.list_overview_points(Some(&altar.id)).unwrap().len(), 1);

        // En la copia sin contraseñas, la dirección va sin la clave.
        let sin = db.export_backup(false, serde_json::Value::Null).unwrap();
        assert_eq!(sin.overview.as_ref().unwrap().source, "rtsp://admin@192.168.0.30:554/1");
        assert_eq!(sin.overview_points.len(), 2);
        let texto = serde_json::to_string(&sin).unwrap();
        let copia: Backup = serde_json::from_str(&texto).unwrap();

        // Otra PC, con la misma cámara fija (con clave) y el altar con otro
        // id y una calibración vieja.
        let otra = db_en_memoria();
        otra.set_overview(&rtsp).unwrap();
        let altar_alla = otra.create_camera(camara("altar", "Altar")).unwrap();
        otra.add_overview_point(punto(&altar_alla.id, 0.1, 1)).unwrap();
        otra.add_overview_point(punto(&altar_alla.id, 0.3, 2)).unwrap();
        let r = otra.import_backup(&copia).unwrap();
        assert_eq!(r.overview_points, 2);
        assert_eq!(otra.get_overview().unwrap().unwrap().source, rtsp.source, "conserva la clave de aquí");
        let ahora = otra.list_overview_points(Some(&altar_alla.id)).unwrap();
        assert_eq!(ahora.iter().map(|p| p.pan).collect::<Vec<_>>(), vec![900], "reemplaza la calibración de esa cámara");

        // Una copia de antes (sin cámara fija) se sigue cargando.
        let mut vieja: serde_json::Value = serde_json::from_str(&texto).unwrap();
        vieja.as_object_mut().unwrap().remove("overview");
        vieja.as_object_mut().unwrap().remove("overview_points");
        let vieja: Backup = serde_json::from_value(vieja).unwrap();
        assert!(vieja.overview.is_none() && vieja.overview_points.is_empty());
    }

    #[test]
    fn quita_la_clave_de_una_direccion() {
        assert_eq!(without_password("rtsp://admin:x@1.2.3.4:554/1"), "rtsp://admin@1.2.3.4:554/1");
        assert_eq!(without_password("rtsp://1.2.3.4/1"), "rtsp://1.2.3.4/1");
        assert_eq!(without_password("rtsp://admin@1.2.3.4"), "rtsp://admin@1.2.3.4");
        assert_eq!(without_password("rtsp://a:b@c@1.2.3.4/x"), "rtsp://a@1.2.3.4/x");
    }

    #[test]
    fn los_datos_persisten_al_reabrir_el_archivo() {
        let ruta = std::env::temp_dir()
            .join(format!("paz-cams-test-{}", Uuid::new_v4()))
            .join("paz-cams.db");
        {
            let db = Db::open(ruta.clone()).unwrap();
            db.create_camera(camara("altar", "Altar")).unwrap();
        }
        let db = Db::open(ruta.clone()).unwrap(); // init() es idempotente
        assert_eq!(db.list_cameras().unwrap().len(), 1);
        drop(db);
        std::fs::remove_dir_all(ruta.parent().unwrap()).ok();
    }
}
