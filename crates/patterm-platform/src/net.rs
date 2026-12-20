//! Who owns the other end of a connection from this machine, and this
//! machine's addresses.

use std::net::{IpAddr, SocketAddr};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// This user.
    Current,
    /// The system itself, whose Tailscale service forwards tailnet requests:
    /// root, or SYSTEM.
    System,
    /// Another account, described for the log.
    Other(String),
}

#[cfg(unix)]
impl Owner {
    fn from_uid(uid: u32) -> Self {
        match uid {
            uid if uid == nix::unistd::getuid().as_raw() => Self::Current,
            0 => Self::System,
            uid => Self::Other(format!("uid {uid}")),
        }
    }
}

/// The owner of the client end of a local TCP connection, or `None` when the
/// system doesn't list it.
pub async fn connection_owner(client: SocketAddr, server: SocketAddr) -> Option<Owner> {
    let client = (canonical(client.ip()), client.port());
    let server = (canonical(server.ip()), server.port());
    #[cfg(target_os = "macos")]
    return tokio::task::spawn_blocking(move || {
        crate::macos::net::connection_owner(client, server)
    })
    .await
    .ok()
    .flatten()
    .map(Owner::from_uid);
    #[cfg(all(unix, not(target_os = "macos")))]
    return proc::connection_owner(client, server)
        .await
        .map(Owner::from_uid);
    #[cfg(windows)]
    tokio::task::spawn_blocking(move || crate::windows::net::connection_owner(client, server))
        .await
        .ok()
        .flatten()
}

/// Every address assigned to this machine.
pub fn machine_addresses() -> Vec<IpAddr> {
    #[cfg(unix)]
    {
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
    #[cfg(windows)]
    crate::windows::net::machine_addresses()
        .into_iter()
        .map(canonical)
        .collect()
}

/// IPv4-mapped IPv6 addresses as IPv4.
pub fn canonical(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod proc {
    use super::*;

    /// The uid in the `/proc` row whose local end is the client's and whose
    /// remote end is the server's.
    pub async fn connection_owner(client: (IpAddr, u16), server: (IpAddr, u16)) -> Option<u32> {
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

    /// `/proc` writes each 32-bit word of an address in host (little-endian)
    /// order.
    pub fn endpoint(field: &str) -> Option<(IpAddr, u16)> {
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
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "fixtures must succeed")]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_connection_from_this_process_is_this_users() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (client, accepted) =
            tokio::join!(tokio::net::TcpStream::connect(address), listener.accept());
        let (_client, (server, client_address)) = (client.unwrap(), accepted.unwrap());
        assert_eq!(
            connection_owner(client_address, server.local_addr().unwrap()).await,
            Some(Owner::Current)
        );
        let nobody = SocketAddr::from(([127, 0, 0, 1], 1));
        assert_eq!(connection_owner(nobody, address).await, None);
        assert!(machine_addresses().iter().any(IpAddr::is_loopback));
    }
}
