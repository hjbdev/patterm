//! Who owns a TCP connection, from the table `netstat` reads.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use nix::libc;

const TABLE: &std::ffi::CStr = c"net.inet.tcp.pcblist_n";
/// The kinds of record, from `socketvar.h`.
const SOCKET: u32 = 0x1;
const CONNECTION: u32 = 0x10;
/// `xinpgen`, which opens and closes the table.
const HEADER: usize = 24;

/// The uid of the connection whose local end is the client's and whose remote
/// end is the server's.
pub fn connection_owner(client: (IpAddr, u16), server: (IpAddr, u16)) -> Option<u32> {
    owner(&table().ok()?, client, server)
}

fn table() -> io::Result<Vec<u8>> {
    loop {
        let mut size = 0;
        // SAFETY: the name is NUL-terminated, and without a buffer the call
        // only gives the size, with room for new connections.
        let asked = unsafe {
            libc::sysctlbyname(
                TABLE.as_ptr(),
                std::ptr::null_mut(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if asked != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut table = vec![0_u8; size];
        // SAFETY: the buffer is as long as the call is told.
        let read = unsafe {
            libc::sysctlbyname(
                TABLE.as_ptr(),
                table.as_mut_ptr().cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read == 0 {
            table.truncate(size);
            return Ok(table);
        }
        let error = io::Error::last_os_error();
        // It outgrew that room meanwhile.
        if error.raw_os_error() != Some(libc::ENOMEM) {
            return Err(error);
        }
    }
}

/// Each connection is an `xinpcb_n` record followed by others, among them its
/// `xsocket_n`. Every record starts with its length and kind, and the next
/// one at a multiple of eight bytes.
fn owner(table: &[u8], client: (IpAddr, u16), server: (IpAddr, u16)) -> Option<u32> {
    let mut rest = table.get(word(table, 0)?.next_multiple_of(8) as usize..)?;
    let mut matched = false;
    loop {
        let length = word(rest, 0)? as usize;
        if length <= HEADER {
            return None;
        }
        let record = rest.get(..length)?;
        match word(record, 4)? {
            CONNECTION => {
                matched =
                    end(record, 18, 64) == Some(client) && end(record, 16, 48) == Some(server);
            }
            SOCKET if matched => return word(record, 64),
            _ => {}
        }
        rest = rest.get(length.next_multiple_of(8)..)?;
    }
}

/// One end of an `xinpcb_n`. An IPv4 address is the last four bytes of the
/// space for an IPv6 one.
fn end(record: &[u8], port: usize, address: usize) -> Option<(IpAddr, u16)> {
    const IPV4: u8 = 1;
    let port = u16::from_be_bytes(record.get(port..port + 2)?.try_into().ok()?);
    let bytes: [u8; 16] = record.get(address..address + 16)?.try_into().ok()?;
    let address = if record.get(44)? & IPV4 == 0 {
        crate::net::canonical(Ipv6Addr::from(bytes).into())
    } else {
        Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]).into()
    };
    Some((address, port))
}

fn word(record: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(record.get(at..at + 4)?.try_into().ok()?))
}
