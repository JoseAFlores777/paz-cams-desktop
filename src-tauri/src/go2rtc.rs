//! Gestor de go2rtc, el media server que convierte RTSP de las PTZOptics
//! en streams WebRTC (latencia <200ms en LAN) consumibles por el WebView.
//!
//! Flujo:
//!   1. Al arrancar la app, escribimos un go2rtc.yaml con todas las cámaras activas.
//!   2. Lanzamos el binario sidecar `go2rtc -config <path>`.
//!   3. go2rtc expone su API HTTP en localhost:1984 y WebRTC en 8555.
//!   4. El frontend abre un WebRTC PeerConnection contra
//!      http://localhost:1984/api/webrtc?src=<slug>
//!
//! Cuando agregamos/editamos cámaras en runtime, llamamos a la API de go2rtc
//! para actualizar streams sin reiniciar (PUT /api/streams).

use crate::db::Camera;
use anyhow::{Context, Result};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::AppHandle;
use tauri_plugin_shell::process::{CommandChild, CommandEvent};
use tauri_plugin_shell::ShellExt;

pub const GO2RTC_API_BASE: &str = "http://127.0.0.1:1984";

#[derive(Clone)]
pub struct Go2rtcManager {
    inner: Arc<Mutex<Inner>>,
    app: AppHandle,
    config_path: PathBuf,
}

struct Inner {
    process: Option<CommandChild>,
}

impl Go2rtcManager {
    pub fn new(app: AppHandle, config_path: PathBuf) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner { process: None })),
            app,
            config_path,
        }
    }

    /// Genera el config YAML y arranca el sidecar.
    pub async fn start(&self, cameras: &[Camera]) -> Result<()> {
        if self.inner.lock().process.is_some() {
            log::info!("go2rtc ya corriendo, recargando config");
            return self.reload(cameras).await;
        }

        self.write_config(cameras)?;

        let cmd = self
            .app
            .shell()
            .sidecar("go2rtc")
            .context("Sidecar 'go2rtc' no encontrado. Descárgalo con scripts/fetch-go2rtc.sh")?
            .args([
                "-config",
                self.config_path
                    .to_str()
                    .context("config path no es UTF-8")?,
            ]);

        let (mut rx, child) = cmd.spawn().context("No se pudo lanzar go2rtc")?;

        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                match event {
                    CommandEvent::Stderr(bytes) => {
                        let line = String::from_utf8_lossy(&bytes);
                        log::debug!("[go2rtc] {}", line.trim());
                    }
                    CommandEvent::Stdout(bytes) => {
                        let line = String::from_utf8_lossy(&bytes);
                        log::debug!("[go2rtc:out] {}", line.trim());
                    }
                    CommandEvent::Error(err) => log::warn!("[go2rtc] error: {}", err),
                    CommandEvent::Terminated(payload) => {
                        log::info!(
                            "[go2rtc] terminado (code={:?}, signal={:?})",
                            payload.code, payload.signal
                        );
                        break;
                    }
                    _ => {}
                }
            }
        });

        log::info!("go2rtc lanzado, API en {}", GO2RTC_API_BASE);
        self.inner.lock().process = Some(child);

        // Esperar un poco a que arranque el HTTP server
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        Ok(())
    }

    /// Recarga la config sin reiniciar: regenera YAML y manda PUT a la API.
    pub async fn reload(&self, cameras: &[Camera]) -> Result<()> {
        self.write_config(cameras)?;

        let client = reqwest_lite::Client::new();

        // 1. Listar streams actuales en go2rtc
        let existing = client
            .get(&format!("{}/api/streams", GO2RTC_API_BASE))
            .await
            .unwrap_or_default();
        let existing_slugs: Vec<String> = serde_json::from_str::<serde_json::Value>(&existing)
            .ok()
            .and_then(|v| v.as_object().map(|m| m.keys().cloned().collect()))
            .unwrap_or_default();

        let active_slugs: Vec<String> = cameras
            .iter()
            .filter(|c| c.active)
            .map(|c| c.slug.clone())
            .collect();

        // 2. Eliminar streams que ya no existen
        for old in &existing_slugs {
            if !active_slugs.contains(old) {
                let url = format!(
                    "{}/api/streams?src={}",
                    GO2RTC_API_BASE,
                    urlencoding(old)
                );
                if let Err(e) = client.delete(&url).await {
                    log::warn!("No pude eliminar stream {} de go2rtc: {}", old, e);
                }
            }
        }

        // 3. Agregar/actualizar streams activos
        for cam in cameras.iter().filter(|c| c.active) {
            let rtsp = build_rtsp_url(cam);
            let url = format!(
                "{}/api/streams?name={}&src={}",
                GO2RTC_API_BASE,
                urlencoding(&cam.slug),
                urlencoding(&rtsp),
            );
            if let Err(e) = client.put(&url).await {
                log::warn!("No pude actualizar stream {} en go2rtc: {}", cam.slug, e);
            }
        }
        Ok(())
    }

    pub fn stop(&self) {
        if let Some(child) = self.inner.lock().process.take() {
            let _ = child.kill();
            log::info!("go2rtc detenido");
        }
    }

    fn write_config(&self, cameras: &[Camera]) -> Result<()> {
        let mut yaml = String::from(
            "# Generado automáticamente por Paz Cams. NO EDITAR MANUALMENTE.\n\
             api:\n  listen: \":1984\"\n\n\
             webrtc:\n  listen: \":8555\"\n  candidates:\n    - 127.0.0.1:8555\n\n\
             rtsp:\n  listen: \":8554\"\n\n\
             log:\n  level: info\n\n\
             streams:\n",
        );
        for cam in cameras.iter().filter(|c| c.active) {
            let rtsp = build_rtsp_url(cam);
            // Doble-quote y escape para YAML
            yaml.push_str(&format!(
                "  {}: \"{}\"\n",
                cam.slug,
                rtsp.replace('"', "\\\"")
            ));
        }

        if let Some(parent) = self.config_path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        std::fs::write(&self.config_path, yaml)
            .with_context(|| format!("No pude escribir {:?}", self.config_path))?;
        log::info!("go2rtc config escrita en {:?}", self.config_path);
        Ok(())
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

fn urlencoding(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{:02X}", b),
        })
        .collect()
}

/// Cliente HTTP minimal para no agregar reqwest entera.
mod reqwest_lite {
    use anyhow::{anyhow, Result};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    pub struct Client;

    impl Client {
        pub fn new() -> Self {
            Client
        }

        pub async fn put(&self, url: &str) -> Result<()> {
            self.request("PUT", url, true).await.map(|_| ())
        }

        pub async fn delete(&self, url: &str) -> Result<()> {
            self.request("DELETE", url, true).await.map(|_| ())
        }

        pub async fn get(&self, url: &str) -> Result<String> {
            let raw = self.request("GET", url, false).await?;
            // Extraer el body después del \r\n\r\n
            if let Some(idx) = raw.find("\r\n\r\n") {
                Ok(raw[idx + 4..].to_string())
            } else {
                Ok(String::new())
            }
        }

        async fn request(&self, method: &str, url: &str, body_empty: bool) -> Result<String> {
            let parsed = parse_url(url)?;
            let mut stream = TcpStream::connect((parsed.host.as_str(), parsed.port)).await?;
            let req = if body_empty {
                format!(
                    "{} {} HTTP/1.1\r\nHost: {}:{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    method, parsed.path, parsed.host, parsed.port
                )
            } else {
                format!(
                    "{} {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
                    method, parsed.path, parsed.host, parsed.port
                )
            };
            stream.write_all(req.as_bytes()).await?;
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await?;
            Ok(String::from_utf8_lossy(&buf).into_owned())
        }
    }

    struct ParsedUrl {
        host: String,
        port: u16,
        path: String,
    }

    fn parse_url(url: &str) -> Result<ParsedUrl> {
        let url = url.strip_prefix("http://").ok_or_else(|| anyhow!("solo http://"))?;
        let (hostport, path) = url.split_once('/').unwrap_or((url, ""));
        let (host, port) = match hostport.split_once(':') {
            Some((h, p)) => (h.to_string(), p.parse()?),
            None => (hostport.to_string(), 80),
        };
        Ok(ParsedUrl {
            host,
            port,
            path: format!("/{}", path),
        })
    }
}
