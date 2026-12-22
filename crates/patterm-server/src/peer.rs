//! Only this user and the system (tailscaled, for Tailscale Serve) may connect from
//! this machine. Other accounts can reach the loopback listener, and a local
//! process can connect from any of the machine's addresses, so every
//! connection to a loopback listener and every connection from a machine
//! address is checked against the system's table of connections.
//!
//! The check runs off the accept path: a task accepts and checks each socket,
//! and axum only sees sockets that passed.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use patterm_platform::net::{Owner, canonical, connection_owner, machine_addresses};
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
        tokio::spawn(accept_loop(listener, sender));
        Ok(Self { local, accepted })
    }
}

async fn accept_loop(listener: TcpListener, sender: mpsc::Sender<(TcpStream, SocketAddr)>) {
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
                match connection_owner(client, server).await {
                    Some(Owner::Current | Owner::System) => {}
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
