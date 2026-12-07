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
    async fn si_no_contesta_no_espera_para_siempre() {
        let port = fake_camera(vec![]).await;
        let r = inquire("127.0.0.1", port, &[0x81, 0x09, 0x04, 0x47, 0xff], Duration::from_millis(100)).await;
        assert!(format!("{:#}", r.unwrap_err()).contains("no respondió a tiempo"));
    }
}
