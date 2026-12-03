//! Only this user and root (tailscaled, for Tailscale Serve) may connect from
//! this machine. Other accounts can reach the loopback listener, and a local
//! process can connect from any of the machine's addresses, so every
//! connection to a loopback listener and every connection from a machine
//! address is checked against `/proc/net/tcp{,6}`.
//!
//! The check runs off the accept path: a task accepts and checks each socket,
//! and axum only sees sockets that passed.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// Sockets waiting for axum. A full queue holds back the accept loop.
const ACCEPTED_QUEUE: usize = 64;

pub struct CheckedListener {
    local: SocketAddr,
    accepted: mpsc::Receiver<(TcpStream, SocketAddr)>,
}

impl CheckedListener {
    pub async fn bind(address: SocketAddr) -> std::io::Result<Self> {
        let listener = TcpListener::bind(address).await?;
        let local = listener.local_addr()?;
        let (sender, accepted) = mpsc::channel(ACCEPTED_QUEUE);
        let uid = nix::unistd::getuid().as_raw();
        tokio::spawn(accept_loop(listener, sender, uid));
        Ok(Self { local, accepted })
    }
}

async fn accept_loop(
    listener: TcpListener,
    sender: mpsc::Sender<(TcpStream, SocketAddr)>,
    uid: u32,
) {
    loop {
        let (stream, client) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    // Such as running out of file descriptors; don't spin.
                    tracing::warn!(%error, "accepting a connection failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = sender.closed() => return,
        };
        let sender = sender.clone();
        tokio::spawn(async move {
            let Ok(server) = stream.local_addr() else {
                return;
            };
            if needs_check(server.ip(), client.ip()) {
                match peer_uid(client, server).await {
                    Some(peer) if peer == uid || peer == 0 => {}
                    peer => {
                        tracing::warn!(%client, ?peer, "refused a local connection from another user");
                        return;
                    }
                }
            }
            // Closed means the server is stopping; the socket just closes.
            let _ = sender.send((stream, client)).await;
        });
    }
}

impl axum::serve::Listener for CheckedListener {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.accepted.recv().await {
            Some(accepted) => accepted,
            // The accept loop only ends once this receiver is gone.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.local)
    }
}

fn needs_check(server: IpAddr, client: IpAddr) -> bool {
    let client = canonical(client);
    canonical(server).is_loopback() || client.is_loopback() || machine_addresses().contains(&client)
}

/// Every address assigned to this machine.
fn machine_addresses() -> Vec<IpAddr> {
    let Ok(interfaces) = nix::ifaddrs::getifaddrs() else {
        return Vec::new();
    };
    interfaces
        .filter_map(|interface| {
            let address = interface.address?;
            address
                .as_sockaddr_in()
                .map(|v4| IpAddr::V4(v4.ip()))
                .or_else(|| address.as_sockaddr_in6().map(|v6| IpAddr::V6(v6.ip())))
        })
        .map(canonical)
        .collect()
}

/// The uid owning the client end: the row whose local end is the client's
/// and whose remote end is the server's.
async fn peer_uid(client: SocketAddr, server: SocketAddr) -> Option<u32> {
    let client = (canonical(client.ip()), client.port());
    let server = (canonical(server.ip()), server.port());
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let table = tokio::fs::read_to_string(file).await.unwrap_or_default();
        for line in table.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() >= 8
                && endpoint(fields[1]) == Some(client)
                && endpoint(fields[2]) == Some(server)
            {
                return fields[7].parse().ok();
            }
        }
    }
    None
}

/// IPv4-mapped IPv6 addresses as IPv4.
fn canonical(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

/// `/proc` writes each 32-bit word of an address in host (little-endian) order.
fn endpoint(field: &str) -> Option<(IpAddr, u16)> {
    let (hex, port) = field.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let mut bytes = Vec::with_capacity(16);
    for word in hex.as_bytes().chunks(8) {
        let word = u32::from_str_radix(std::str::from_utf8(word).ok()?, 16).ok()?;
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    let address = match bytes.len() {
        4 => IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?),
        16 => IpAddr::from(<[u8; 16]>::try_from(bytes).ok()?),
        _ => return None,
    };
    Some((canonical(address), port))
}
