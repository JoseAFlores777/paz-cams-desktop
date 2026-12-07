//! Persistencia local con SQLite. La DB vive en el app data dir del SO:
//! Windows: %APPDATA%\paz-cams\paz-cams.db
//! Mac: ~/Library/Application Support/paz-cams/paz-cams.db
//! Linux: ~/.local/share/paz-cams/paz-cams.db

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraPreset {
    pub id: String,
    pub camera_id: String,
    pub preset_number: u8,
    pub name: String,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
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

impl Db {
    pub fn open(path: PathBuf) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let conn = Connection::open(&path)
            .with_context(|| format!("No pude abrir DB en {:?}", path))?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        db.init()?;
        Ok(db)
    }

    fn init(&self) -> Result<()> {
        let conn = self.conn.lock();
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
            "SELECT id, camera_id, preset_number, name, description, created_at
             FROM camera_presets WHERE camera_id = ?1 ORDER BY preset_number",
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
        conn.execute(
            "INSERT OR REPLACE INTO camera_presets
             (id, camera_id, preset_number, name, description, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                preset.id, preset.camera_id, preset.preset_number,
                preset.name, preset.description, preset.created_at.to_rfc3339(),
            ],
        )?;
        Ok(preset)
    }

    pub fn delete_preset(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM camera_presets WHERE id = ?1", [id])?;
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
        };
        db.create_preset(nuevo(5, "Púlpito")).unwrap();
        let p1 = db.create_preset(nuevo(1, "General")).unwrap();

        let lista = db.list_presets(&cam.id).unwrap();
        let numeros: Vec<u8> = lista.iter().map(|p| p.preset_number).collect();
        assert_eq!(numeros, vec![1, 5]);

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
