//! Gestor de go2rtc, el media server que convierte RTSP de las PTZOptics
//! en streams WebRTC (latencia <200ms en LAN) consumibles por el WebView.
//!
//! Flujo:
//!   1. Al arrancar la app, escribimos un go2rtc.yaml con todas las cámaras activas.
//!   2. Lanzamos el binario sidecar `go2rtc -config <path>`.
//!   3. go2rtc expone su API HTTP en 127.0.0.1:1984 y WebRTC en el puerto 8555.
//!      La API escucha solo en esta máquina: no pide contraseña y muestra las
//!      URLs RTSP con las credenciales de las cámaras.
//!   4. El frontend crea el RTCPeerConnection y le pasa el offer SDP a Rust
//!      (`webrtc_offer`), que lo manda a /api/webrtc?src=<slug> y devuelve el
//!      answer. El WebView no habla con la API de go2rtc: go2rtc no manda
//!      cabeceras CORS y el navegador bloquearía la petición.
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
    /// Sube en cada arranque: el aviso de que terminó un go2rtc viejo (tras
    /// reiniciarlo) no debe borrar al nuevo.
    generation: u64,
}

impl Go2rtcManager {
    pub fn new(app: AppHandle, config_path: PathBuf) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner { process: None, generation: 0 })),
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
        let generation = {
            let mut inner = self.inner.lock();
            inner.generation += 1;
            inner.generation
        };
        let inner = self.inner.clone();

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
                        // Si se cerró solo, que `start` lo vuelva a lanzar en
                        // vez de creer que sigue corriendo.
                        let mut inner = inner.lock();
                        if inner.generation == generation {
                            inner.process = None;
                        }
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

    /// Cierra go2rtc y lo vuelve a lanzar con las cámaras de ahora. Para
    /// cuando se traba (ver CLAUDE.md): el detector y el seguimiento leen la
    /// cámara directo y no se cortan.
    pub async fn restart(&self, cameras: &[Camera]) -> Result<()> {
        self.stop();
        // Que suelte los puertos antes de abrirlos otra vez.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        self.start(cameras).await
    }

    pub fn stop(&self) {
        if let Some(child) = self.inner.lock().process.take() {
            let _ = child.kill();
            log::info!("go2rtc detenido");
        }
    }

    fn write_config(&self, cameras: &[Camera]) -> Result<()> {
        let yaml = build_config(cameras);
        if let Some(parent) = self.config_path.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        std::fs::write(&self.config_path, yaml)
            .with_context(|| format!("No pude escribir {:?}", self.config_path))?;
        log::info!("go2rtc config escrita en {:?}", self.config_path);
        Ok(())
    }
}

/// YAML de go2rtc. La API y el RTSP van atados a 127.0.0.1: la app es su
/// único cliente (el tracker lee el RTSP directo de la cámara), y abiertos a
/// la red dejarían a cualquiera ver las credenciales RTSP y cambiar streams.
/// El puerto WebRTC sí escucha en todas las interfaces: el WebView no ofrece
/// candidatos ICE de loopback y con 127.0.0.1 el video no conecta. Ese puerto
/// solo atiende sesiones negociadas antes por la API, que sigue cerrada.
/// `ice_servers: []` quita el STUN de Google que go2rtc usa por defecto: en
/// LAN no hace falta, retrasaba cada answer ~5 s y metía la IP pública en el SDP.
fn build_config(cameras: &[Camera]) -> String {
    let mut yaml = String::from(
        "# Generado automáticamente por El Calvario Studio. NO EDITAR MANUALMENTE.\n\
         api:\n  listen: \"127.0.0.1:1984\"\n\n\
         webrtc:\n  listen: \":8555\"\n  candidates:\n    - 127.0.0.1:8555\n  ice_servers: []\n\n\
         rtsp:\n  listen: \"127.0.0.1:8554\"\n\n\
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
    yaml
}

/// Un SDP normal de navegador mide entre 2 y 6 KB.
const MAX_SDP_BYTES: usize = 64 * 1024;

/// Negocia WebRTC (WHEP) con go2rtc en nombre del WebView: manda el offer SDP
/// y devuelve el answer.
pub async fn webrtc_offer(slug: &str, offer_sdp: &str) -> Result<String> {
    webrtc_offer_at(GO2RTC_API_BASE, slug, offer_sdp).await
}

async fn webrtc_offer_at(base: &str, slug: &str, offer_sdp: &str) -> Result<String> {
    if offer_sdp.trim().is_empty() {
        anyhow::bail!("El offer SDP llegó vacío");
    }
    if offer_sdp.len() > MAX_SDP_BYTES {
        anyhow::bail!("El offer SDP es demasiado grande ({} bytes)", offer_sdp.len());
    }
    let url = format!("{}/api/webrtc?src={}", base, urlencoding(slug));
    let resp = reqwest_lite::Client::new()
        .post(&url, "application/sdp", offer_sdp)
        .await
        .context("go2rtc no respondió al offer WebRTC")?;
    if !(200..300).contains(&resp.status) {
        anyhow::bail!(
            "go2rtc devolvió {} para {}: {}",
            resp.status,
            slug,
            resp.body.trim()
        );
    }
    Ok(resp.body)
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
    use anyhow::{anyhow, bail, Context, Result};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    /// go2rtc corre en esta misma máquina y responde en milisegundos. Con STUN
    /// activado tardaba ~5 s por answer, así que el margen queda por encima.
    const TIMEOUT: Duration = Duration::from_secs(10);

    pub struct Client;

    pub struct Response {
        pub status: u16,
        pub body: String,
    }

    impl Client {
        pub fn new() -> Self {
            Client
        }

        pub async fn put(&self, url: &str) -> Result<()> {
            self.request("PUT", url, None).await.map(|_| ())
        }

        pub async fn delete(&self, url: &str) -> Result<()> {
            self.request("DELETE", url, None).await.map(|_| ())
        }

        pub async fn get(&self, url: &str) -> Result<String> {
            Ok(self.request("GET", url, None).await?.body)
        }

        pub async fn post(&self, url: &str, content_type: &str, body: &str) -> Result<Response> {
            self.request("POST", url, Some((content_type, body))).await
        }

        async fn request(
            &self,
            method: &str,
            url: &str,
            body: Option<(&str, &str)>,
        ) -> Result<Response> {
            tokio::time::timeout(TIMEOUT, send(method, url, body))
                .await
                .map_err(|_| anyhow!("{} {} no respondió en {:?}", method, url, TIMEOUT))?
        }
    }

    async fn send(method: &str, url: &str, body: Option<(&str, &str)>) -> Result<Response> {
        let parsed = parse_url(url)?;
        let mut stream = TcpStream::connect((parsed.host.as_str(), parsed.port)).await?;
        let mut req = format!(
            "{} {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n",
            method, parsed.path, parsed.host, parsed.port
        );
        match body {
            Some((content_type, body)) => {
                req.push_str(&format!(
                    "Content-Type: {}\r\nContent-Length: {}\r\n\r\n{}",
                    content_type,
                    body.len(),
                    body
                ));
            }
            None if method == "GET" => req.push_str("\r\n"),
            None => req.push_str("Content-Length: 0\r\n\r\n"),
        }
        stream.write_all(req.as_bytes()).await?;
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await?;
        parse_response(&buf)
    }

    /// Separa estado y cuerpo. Go (go2rtc) responde con `Transfer-Encoding:
    /// chunked` cuando el cuerpo pasa de ~2 KB, así que hay que decodificarlo.
    pub fn parse_response(raw: &[u8]) -> Result<Response> {
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| anyhow!("Respuesta HTTP incompleta"))?;
        let head = String::from_utf8_lossy(&raw[..split]);
        let rest = &raw[split + 4..];
        let mut lines = head.lines();
        let status_line = lines.next().unwrap_or_default();
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| anyhow!("Línea de estado HTTP inválida: {}", status_line))?;

        let mut chunked = false;
        let mut length = None;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                let value = value.trim();
                if name.eq_ignore_ascii_case("transfer-encoding") {
                    chunked = value.to_ascii_lowercase().contains("chunked");
                } else if name.eq_ignore_ascii_case("content-length") {
                    length = value.parse::<usize>().ok();
                }
            }
        }

        let body = if chunked {
            decode_chunked(rest)?
        } else if let Some(n) = length {
            rest[..n.min(rest.len())].to_vec()
        } else {
            rest.to_vec()
        };
        Ok(Response {
            status,
            body: String::from_utf8_lossy(&body).into_owned(),
        })
    }

    fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            let line_end = data
                .windows(2)
                .position(|w| w == b"\r\n")
                .ok_or_else(|| anyhow!("Chunk HTTP sin fin de línea"))?;
            let size_line = String::from_utf8_lossy(&data[..line_end]);
            let size_hex = size_line.split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(size_hex, 16)
                .with_context(|| format!("Tamaño de chunk inválido: {}", size_hex))?;
            data = &data[line_end + 2..];
            if size == 0 {
                return Ok(out);
            }
            if data.len() < size {
                bail!("Chunk HTTP truncado");
            }
            out.extend_from_slice(&data[..size]);
            data = data[size..].strip_prefix(b"\r\n").unwrap_or(&data[size..]);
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn camara(slug: &str, activa: bool) -> Camera {
        Camera {
            id: slug.to_string(),
            slug: slug.to_string(),
            name: slug.to_string(),
            location: "Prueba".to_string(),
            ip_address: "192.168.0.19".to_string(),
            rtsp_port: 554,
            visca_port: 1259,
            rtsp_path: "/1".to_string(),
            rtsp_user: Some("admin".to_string()),
            rtsp_password: Some("secreta".to_string()),
            ptz_enabled: true,
            tracking_enabled: false,
            active: activa,
            created_at: chrono::Utc::now(),
        }
    }

    /// Servidor HTTP de una sola petición: responde `respuesta` y devuelve la
    /// petición que recibió, para revisarla en el test.
    async fn servidor_falso(respuesta: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            loop {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if buf.len() >= pos + 4 + len {
                        break;
                    }
                }
            }
            sock.write_all(respuesta.as_bytes()).await.unwrap();
            sock.shutdown().await.ok();
            String::from_utf8_lossy(&buf).into_owned()
        });
        (base, handle)
    }

    #[test]
    fn la_api_y_el_rtsp_escuchan_solo_en_esta_maquina() {
        let yaml = build_config(&[camara("altar", true), camara("vieja", false)]);
        assert!(yaml.contains("api:\n  listen: \"127.0.0.1:1984\""));
        assert!(yaml.contains("rtsp:\n  listen: \"127.0.0.1:8554\""));
        // WebRTC es el único abierto (ver build_config).
        assert!(yaml.contains("webrtc:\n  listen: \":8555\""));
        assert!(yaml.contains("  ice_servers: []\n"), "sin STUN externo");
        assert_eq!(yaml.matches("listen: \":").count(), 1, "solo WebRTC puede abrirse a la red");
        assert!(yaml.contains("  altar: \"rtsp://admin:secreta@192.168.0.19:554/1\"\n"));
        assert!(!yaml.contains("vieja"), "las cámaras inactivas no van en la config");
    }

    #[tokio::test]
    async fn el_offer_webrtc_manda_el_sdp_y_devuelve_el_answer() {
        let (base, servidor) = servidor_falso(
            "HTTP/1.1 201 Created\r\nContent-Type: application/sdp\r\nContent-Length: 9\r\n\r\nv=answer\n",
        )
        .await;
        let answer = webrtc_offer_at(&base, "cam 1", "v=0\r\noffer").await.unwrap();
        assert_eq!(answer, "v=answer\n");

        let peticion = servidor.await.unwrap();
        assert!(peticion.starts_with("POST /api/webrtc?src=cam%201 HTTP/1.1\r\n"));
        assert!(peticion.contains("Content-Type: application/sdp\r\n"));
        assert!(peticion.contains("Content-Length: 10\r\n"));
        assert!(peticion.ends_with("\r\n\r\nv=0\r\noffer"));
    }

    #[tokio::test]
    async fn el_offer_webrtc_falla_si_go2rtc_responde_error() {
        let (base, _servidor) =
            servidor_falso("HTTP/1.1 404 Not Found\r\nContent-Length: 16\r\n\r\nstream not found")
                .await;
        let err = webrtc_offer_at(&base, "nada", "v=0").await.unwrap_err();
        assert!(err.to_string().contains("404"), "{}", err);
        assert!(err.to_string().contains("stream not found"), "{}", err);
    }

    #[tokio::test]
    async fn el_offer_webrtc_rechaza_sdp_vacio_o_enorme() {
        // Puerto 9 (discard): si llegara a conectarse, el test fallaría por otro motivo.
        let base = "http://127.0.0.1:9";
        assert!(webrtc_offer_at(base, "cam", "  \r\n").await.is_err());
        let enorme = "a".repeat(MAX_SDP_BYTES + 1);
        let err = webrtc_offer_at(base, "cam", &enorme).await.unwrap_err();
        assert!(err.to_string().contains("demasiado grande"), "{}", err);
    }

    #[test]
    fn respuesta_chunked_se_decodifica() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3;ext=1\r\n:1}\r\n0\r\n\r\n";
        let resp = reqwest_lite::parse_response(raw).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "{\"a\":1}");
    }

    #[test]
    fn respuesta_con_y_sin_content_length() {
        let con = reqwest_lite::parse_response(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nokEXTRA").unwrap();
        assert_eq!((con.status, con.body.as_str()), (201, "ok"));
        let sin = reqwest_lite::parse_response(b"HTTP/1.0 200 OK\r\n\r\nhasta el cierre").unwrap();
        assert_eq!((sin.status, sin.body.as_str()), (200, "hasta el cierre"));
        assert!(reqwest_lite::parse_response(b"basura sin cabeceras").is_err());
    }
}
