//! Descubrimiento de cámaras ONVIF en la LAN vía WS-Discovery.
//!
//! Manda un Probe SOAP por multicast UDP a 239.255.255.250:3702 filtrando
//! por NetworkVideoTransmitter y agrega los ProbeMatch que regresan dentro
//! de una ventana de tiempo. PTZOptics (y cualquier otra cámara ONVIF Profile S)
//! responde con su IP, hardware/modelo y URL del servicio ONVIF.
//!
//! No requiere credenciales — sólo descubre. La autenticación se asume
//! `admin/admin` (default PTZOptics) al importar.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::{timeout, Instant};
use uuid::Uuid;

const WS_DISCOVERY_ADDR: &str = "239.255.255.250:3702";
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredCamera {
    /// IP que extraemos del XAddrs (o del peer si no se pudo parsear).
    pub ip: String,
    /// URL del servicio ONVIF (ej. http://192.168.1.100/onvif/device_service).
    pub xaddrs: String,
    /// Modelo del hardware (ej. "PTZOptics-G2-12X"), del scope `hardware/`.
    pub hardware: Option<String>,
    /// Nombre de la cámara, del scope `name/`.
    pub name: Option<String>,
    /// Ubicación auto-reportada por la cámara, del scope `location/`.
    pub location: Option<String>,
}

pub async fn discover() -> Result<Vec<DiscoveredCamera>> {
    let sock = UdpSocket::bind("0.0.0.0:0")
        .await
        .context("No se pudo abrir socket UDP para discovery")?;
    sock.set_multicast_loop_v4(false).ok();

    let msg_id = format!("uuid:{}", Uuid::new_v4());
    let probe = build_probe(&msg_id);

    sock.send_to(probe.as_bytes(), WS_DISCOVERY_ADDR)
        .await
        .context("No se pudo enviar probe multicast (¿interfaz de red sin multicast?)")?;

    let mut found: Vec<DiscoveredCamera> = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    let deadline = Instant::now() + PROBE_TIMEOUT;

    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline - now;
        match timeout(remaining, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, addr))) => {
                let body = String::from_utf8_lossy(&buf[..n]);
                if let Some(cam) = parse_probe_match(&body, &addr.ip().to_string()) {
                    if !found.iter().any(|c| c.ip == cam.ip) {
                        log::info!(
                            "ONVIF discover: {} ({})",
                            cam.ip,
                            cam.hardware.as_deref().unwrap_or("modelo desconocido")
                        );
                        found.push(cam);
                    }
                }
            }
            // Timeout o socket error → terminamos la ventana
            _ => break,
        }
    }

    Ok(found)
}

fn build_probe(msg_id: &str) -> String {
    // SOAP 1.2 envelope. Filtramos por NetworkVideoTransmitter para no
    // recibir responses de otros dispositivos ONVIF (ej. NVRs, sensors).
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<e:Envelope xmlns:e="http://www.w3.org/2003/05/soap-envelope" xmlns:w="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl">
<e:Header>
<w:MessageID>{msg_id}</w:MessageID>
<w:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</w:To>
<w:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</w:Action>
</e:Header>
<e:Body><d:Probe><d:Types>dn:NetworkVideoTransmitter</d:Types></d:Probe></e:Body>
</e:Envelope>"#
    )
}

fn parse_probe_match(soap: &str, peer_ip: &str) -> Option<DiscoveredCamera> {
    // Filtro débil: si no es ProbeMatch, ignorar. (También llegan Hello/Bye.)
    if !soap.contains("ProbeMatch") {
        return None;
    }

    let xaddrs_raw = extract_tag_local(soap, "XAddrs").unwrap_or_default();
    let scopes_raw = extract_tag_local(soap, "Scopes").unwrap_or_default();

    // XAddrs puede traer varias URLs separadas por espacio. Tomamos la primera http.
    let xaddrs_first = xaddrs_raw
        .split_whitespace()
        .find(|u| u.starts_with("http://") || u.starts_with("https://"))
        .unwrap_or("")
        .to_string();
    let ip = extract_host_from_url(&xaddrs_first).unwrap_or_else(|| peer_ip.to_string());

    let mut hardware = None;
    let mut name = None;
    let mut location = None;
    for token in scopes_raw.split_whitespace() {
        // Formato: onvif://www.onvif.org/<kind>/<value>
        // value viene URL-encoded (espacios como %20, etc.)
        if let Some(rest) = token.strip_prefix("onvif://www.onvif.org/") {
            if let Some((kind, val)) = rest.split_once('/') {
                let val = url_decode(val);
                match kind {
                    "hardware" => hardware = Some(val),
                    "name" => name = Some(val),
                    "location" => location = Some(val),
                    _ => {}
                }
            }
        }
    }

    Some(DiscoveredCamera {
        ip,
        xaddrs: xaddrs_first,
        hardware,
        name,
        location,
    })
}

/// Extrae el contenido de la primera ocurrencia de un tag por su local-name,
/// ignorando prefijos de namespace (ej. encuentra `<d:XAddrs>` o `<XAddrs>`).
fn extract_tag_local(xml: &str, local_name: &str) -> Option<String> {
    // Buscamos `local_name>` con `<` o `<prefix:` antes.
    let needle = format!("{}>", local_name);
    let mut search = 0usize;
    let bytes = xml.as_bytes();
    while let Some(pos) = xml[search..].find(&needle) {
        let abs = search + pos;
        // Confirmar que es un open tag (carácter previo es '<' o ':' después de '<...:').
        let mut i = abs;
        while i > 0 && bytes[i - 1] != b'<' && bytes[i - 1] != b' ' && bytes[i - 1] != b'/' {
            i -= 1;
        }
        let is_open = i > 0 && bytes[i - 1] == b'<';
        if !is_open {
            search = abs + needle.len();
            continue;
        }
        let value_start = abs + needle.len();
        if let Some(end_rel) = xml[value_start..].find('<') {
            return Some(xml[value_start..value_start + end_rel].trim().to_string());
        }
        return None;
    }
    None
}

fn extract_host_from_url(url: &str) -> Option<String> {
    let after_scheme = url.split("://").nth(1)?;
    let host_with_port = after_scheme.split('/').next()?;
    let host = host_with_port.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

fn url_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let h1 = chars.next();
            let h2 = chars.next();
            if let (Some(a), Some(b)) = (h1, h2) {
                if let Ok(byte) = u8::from_str_radix(&format!("{}{}", a, b), 16) {
                    out.push(byte as char);
                    continue;
                }
            }
        } else if c == '+' {
            out.push(' ');
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PROBE_MATCH: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope"
    xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing"
    xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery">
<SOAP-ENV:Body>
<d:ProbeMatches>
<d:ProbeMatch>
<d:XAddrs>http://192.168.1.108:80/onvif/device_service</d:XAddrs>
<d:Scopes>onvif://www.onvif.org/type/video_encoder onvif://www.onvif.org/hardware/PTZOptics-12X-USB onvif://www.onvif.org/name/IPC-PTZOptics onvif://www.onvif.org/location/lobby%20principal</d:Scopes>
</d:ProbeMatch>
</d:ProbeMatches>
</SOAP-ENV:Body>
</SOAP-ENV:Envelope>"#;

    #[test]
    fn parses_probe_match() {
        let cam = parse_probe_match(SAMPLE_PROBE_MATCH, "192.168.1.108").unwrap();
        assert_eq!(cam.ip, "192.168.1.108");
        assert_eq!(cam.xaddrs, "http://192.168.1.108:80/onvif/device_service");
        assert_eq!(cam.hardware.as_deref(), Some("PTZOptics-12X-USB"));
        assert_eq!(cam.name.as_deref(), Some("IPC-PTZOptics"));
        assert_eq!(cam.location.as_deref(), Some("lobby principal"));
    }

    #[test]
    fn ignores_non_probe_match() {
        let bye = r#"<Envelope><Body><d:Bye/></Body></Envelope>"#;
        assert!(parse_probe_match(bye, "1.2.3.4").is_none());
    }

    #[test]
    fn extracts_namespaced_tag() {
        let xml = "<a:XAddrs>http://x.y/z</a:XAddrs>";
        assert_eq!(extract_tag_local(xml, "XAddrs").as_deref(), Some("http://x.y/z"));
    }

    #[test]
    fn host_from_url_with_port() {
        assert_eq!(
            extract_host_from_url("http://192.168.1.50:8080/onvif").as_deref(),
            Some("192.168.1.50")
        );
    }

    #[test]
    fn url_decode_pct_and_plus() {
        assert_eq!(url_decode("lobby%20principal"), "lobby principal");
        assert_eq!(url_decode("a+b"), "a b");
        assert_eq!(url_decode("100%25"), "100%");
    }
}
