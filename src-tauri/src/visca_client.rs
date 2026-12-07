//! Cliente VISCA over IP UDP. Latencia ~30-80ms en LAN.

use anyhow::{Context, Result};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::OnceCell;

static SOCKET: OnceCell<UdpSocket> = OnceCell::const_new();

async fn get_socket() -> Result<&'static UdpSocket> {
    SOCKET
        .get_or_try_init(|| async {
            UdpSocket::bind("0.0.0.0:0")
                .await
                .context("No pude abrir socket UDP")
        })
        .await
}

pub async fn send(ip: &str, port: u16, command: &[u8]) -> Result<()> {
    let sock = get_socket().await?;
    let addr: SocketAddr = format!("{}:{}", ip, port)
        .parse()
        .with_context(|| format!("Dirección inválida {}:{}", ip, port))?;
    sock.send_to(command, addr)
        .await
        .with_context(|| format!("VISCA send a {} falló", addr))?;
    log::debug!(
        "VISCA -> {}:{} | {}",
        ip,
        port,
        command.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" ")
    );
    Ok(())
}

/// Manda una pregunta (inquiry) y espera la respuesta con datos (`90 50 …`).
/// Usa un socket propio: así la respuesta no se mezcla con los ACK de las
/// órdenes, que llegan al socket compartido y nadie lee.
pub async fn inquire(ip: &str, port: u16, command: &[u8], timeout: Duration) -> Result<Vec<u8>> {
    let sock = UdpSocket::bind("0.0.0.0:0").await.context("No pude abrir socket UDP")?;
    let addr: SocketAddr = format!("{}:{}", ip, port)
        .parse()
        .with_context(|| format!("Dirección inválida {}:{}", ip, port))?;
    sock.send_to(command, addr)
        .await
        .with_context(|| format!("VISCA send a {} falló", addr))?;
    let mut buf = [0u8; 64];
    tokio::time::timeout(timeout, async {
        loop {
            let (n, from) = sock.recv_from(&mut buf).await?;
            if from.ip() != addr.ip() || n < 3 {
                continue;
            }
            match buf[1] & 0xf0 {
                0x50 => return Ok(buf[..n].to_vec()),
                0x60 => anyhow::bail!("La cámara respondió error {:02x}", buf[2]),
                _ => continue, // ACK
            }
        }
    })
    .await
    .with_context(|| format!("{} no respondió a tiempo", addr))?
}

/// Lo que contestó la cámara a una orden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// ACK (`90 4x FF`) o "listo" (`90 5x FF`).
    Accepted,
    /// Error (`90 6x ee FF`): 02 sintaxis, 03 sin lugar, 41 no ejecutable.
    Rejected(u8),
}

/// Tras el ACK, cuánto se espera por si llega un error: algunas cámaras
/// mandan ACK y enseguida «no ejecutable». El «listo» de ir a una posición
/// llega al terminar de moverse: no se espera.
const AFTER_ACK: Duration = Duration::from_millis(150);

/// Manda una orden y espera a que la cámara diga si la aceptó. Para órdenes
/// sueltas (Inicio, ir a o guardar una posición): las del joystick siguen
/// por `send`, sin esperar. Como `inquire`, usa un socket propio.
pub async fn command(ip: &str, port: u16, command: &[u8], timeout: Duration) -> Result<Reply> {
    let sock = UdpSocket::bind("0.0.0.0:0").await.context("No pude abrir socket UDP")?;
    let addr: SocketAddr = format!("{}:{}", ip, port)
        .parse()
        .with_context(|| format!("Dirección inválida {}:{}", ip, port))?;
    sock.send_to(command, addr)
        .await
        .with_context(|| format!("VISCA send a {} falló", addr))?;
    log::debug!(
        "VISCA -> {}:{} | {} (esperando respuesta)",
        ip,
        port,
        command.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" ")
    );
    let mut buf = [0u8; 64];
    let deadline = tokio::time::Instant::now() + timeout;
    let mut acked_until: Option<tokio::time::Instant> = None;
    loop {
        let until = acked_until.map_or(deadline, |t| t.min(deadline));
        let (n, from) = match tokio::time::timeout_at(until, sock.recv_from(&mut buf)).await {
            Ok(r) => r.with_context(|| format!("VISCA recv de {} falló", addr))?,
            // Con ACK y sin error después: aceptada.
            Err(_) if acked_until.is_some() => return Ok(Reply::Accepted),
            Err(_) => anyhow::bail!("{} no respondió a tiempo", addr),
        };
        if from.ip() != addr.ip() || n < 3 {
            continue;
        }
        match buf[1] & 0xf0 {
            0x40 => {
                if acked_until.is_none() {
                    acked_until = Some(tokio::time::Instant::now() + AFTER_ACK);
                }
            }
            0x50 => return Ok(Reply::Accepted),
            0x60 => return Ok(Reply::Rejected(buf[2])),
            _ => continue,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cámara falsa en 127.0.0.1 que contesta cada pregunta con `replies`.
    async fn fake_camera(replies: Vec<Vec<u8>>) -> u16 {
        let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = sock.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let (_, from) = sock.recv_from(&mut buf).await.unwrap();
            for r in replies {
                sock.send_to(&r, from).await.unwrap();
            }
        });
        port
    }

    #[tokio::test]
    async fn pregunta_y_salta_el_ack() {
        let port = fake_camera(vec![vec![0x90, 0x41, 0xff], vec![0x90, 0x50, 1, 0, 7, 2, 0xff]]).await;
        let reply = inquire("127.0.0.1", port, &[0x81, 0x09, 0x04, 0x47, 0xff], Duration::from_secs(1))
            .await
            .unwrap();
        assert_eq!(reply, vec![0x90, 0x50, 1, 0, 7, 2, 0xff]);
    }

    #[tokio::test]
    async fn un_error_de_la_camara_es_error() {
        let port = fake_camera(vec![vec![0x90, 0x60, 0x02, 0xff]]).await;
        let r = inquire("127.0.0.1", port, &[0x81, 0x09, 0x04, 0x47, 0xff], Duration::from_secs(1)).await;
        assert!(r.is_err());
    }

    #[tokio::test]
    async fn una_orden_aceptada() {
        let port = fake_camera(vec![vec![0x90, 0x41, 0xff], vec![0x90, 0x51, 0xff]]).await;
        let r = command("127.0.0.1", port, &[0x81, 0x01, 0x06, 0x04, 0xff], Duration::from_secs(1)).await;
        assert_eq!(r.unwrap(), Reply::Accepted);
    }

    #[tokio::test]
    async fn una_orden_no_ejecutable() {
        // Así contesta la PTZOptics de prueba con su seguimiento propio encendido.
        let port = fake_camera(vec![vec![0x90, 0x61, 0x41, 0xff]]).await;
        let r = command("127.0.0.1", port, &[0x81, 0x01, 0x06, 0x04, 0xff], Duration::from_secs(1)).await;
        assert_eq!(r.unwrap(), Reply::Rejected(0x41));
    }

    #[tokio::test]
    async fn un_error_despues_del_ack_tambien_cuenta() {
        let port = fake_camera(vec![vec![0x90, 0x41, 0xff], vec![0x90, 0x61, 0x41, 0xff]]).await;
        let r = command("127.0.0.1", port, &[0x81, 0x01, 0x06, 0x04, 0xff], Duration::from_secs(1)).await;
        assert_eq!(r.unwrap(), Reply::Rejected(0x41));
    }

    #[tokio::test]
    async fn solo_el_ack_es_aceptada_sin_esperar_al_listo() {
        // Ir a una posición: el «listo» llega al terminar de moverse.
        let port = fake_camera(vec![vec![0x90, 0x41, 0xff]]).await;
        let t0 = std::time::Instant::now();
        let r = command("127.0.0.1", port, &[0x81, 0x01, 0x04, 0x3f, 0x02, 0x01, 0xff], Duration::from_secs(2)).await;
        assert_eq!(r.unwrap(), Reply::Accepted);
        assert!(t0.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn una_orden_sin_respuesta() {
        let port = fake_camera(vec![]).await;
        let r = command("127.0.0.1", port, &[0x81, 0x01, 0x06, 0x04, 0xff], Duration::from_millis(100)).await;
        assert!(r.is_err());
    }

    #[tokio::test]
    async fn si_no_contesta_no_espera_para_siempre() {
        let port = fake_camera(vec![]).await;
        let r = inquire("127.0.0.1", port, &[0x81, 0x09, 0x04, 0x47, 0xff], Duration::from_millis(100)).await;
        assert!(format!("{:#}", r.unwrap_err()).contains("no respondió a tiempo"));
    }
}
