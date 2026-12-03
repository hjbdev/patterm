//! Per-connection loopback peer uid check (WebServer.verifyLocalPeer). A background task
//! accepts and checks each socket concurrently; axum only ever sees sockets that passed.
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::net::{TcpListener, TcpStream};

pub struct CheckedListener {
    local: SocketAddr,
    rx: tokio::sync::mpsc::Receiver<(TcpStream, SocketAddr)>,
    pub rejected: Arc<AtomicU64>,
}

impl CheckedListener {
    pub async fn bind(addr: &str, expected_uid: u32) -> std::io::Result<Self> {
        let inner = TcpListener::bind(addr).await?;
        let local = inner.local_addr()?;
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let rejected = Arc::new(AtomicU64::new(0));
        let rej = rejected.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, peer)) = inner.accept().await else { continue };
                let tx = tx.clone();
                let rej = rej.clone();
                tokio::spawn(async move {
                    let server = stream.local_addr().unwrap();
                    if needs_check(server.ip(), peer.ip()) {
                        match peer_uid(peer, server).await {
                            Some(uid) if uid == expected_uid || uid == 0 => {}
                            other => {
                                eprintln!("[peer] rejecting {peer}: uid {other:?} != {expected_uid}");
                                rej.fetch_add(1, Ordering::Relaxed);
                                return; // drop = close
                            }
                        }
                    }
                    let _ = tx.send((stream, peer)).await;
                });
            }
        });
        Ok(Self { local, rx, rejected })
    }
}

impl laravel::axum::serve::Listener for CheckedListener {
    type Io = TcpStream;
    type Addr = SocketAddr;
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(x) => x,
            None => std::future::pending().await,
        }
    }
    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.local)
    }
}

fn needs_check(server: IpAddr, client: IpAddr) -> bool {
    server.is_loopback() || client.is_loopback() // (+ machine addresses in the real server)
}

async fn peer_uid(client: SocketAddr, server: SocketAddr) -> Option<u32> {
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let table = tokio::fs::read_to_string(file).await.unwrap_or_default();
        for line in table.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 8 {
                continue;
            }
            if endpoint(f[1]) == Some(norm(client)) && endpoint(f[2]) == Some(norm(server)) {
                return f[7].parse().ok();
            }
        }
    }
    None
}

fn norm(a: SocketAddr) -> (IpAddr, u16) {
    let ip = match a.ip() {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    (ip, a.port())
}

/// /proc writes each 32-bit word of the address in host (little-endian) order.
fn endpoint(s: &str) -> Option<(IpAddr, u16)> {
    let (hex, port) = s.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let mut bytes = Vec::with_capacity(16);
    for word in hex.as_bytes().chunks(8) {
        let w = u32::from_str_radix(std::str::from_utf8(word).ok()?, 16).ok()?;
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    let ip = match bytes.len() {
        4 => IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?),
        16 => {
            let v6 = std::net::Ipv6Addr::from(<[u8; 16]>::try_from(bytes).ok()?);
            v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6))
        }
        _ => return None,
    };
    Some((ip, port))
}
