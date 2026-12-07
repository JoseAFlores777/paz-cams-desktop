//! Cliente VISCA over IP UDP. Latencia ~30-80ms en LAN.

use anyhow::{Context, Result};
use std::net::SocketAddr;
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
