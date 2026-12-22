//! TCP connection owners and interface addresses.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::windows::io::AsRawHandle as _;
use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
    GetExtendedTcpTable, IP_ADAPTER_ADDRESSES_LH, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
    TCP_TABLE_OWNER_PID_CONNECTIONS,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

use super::owned;
use super::security::{current_user, is_system, process_user};
use crate::net::{Owner, canonical};

type Endpoint = (IpAddr, u16);

pub fn connection_owner(client: Endpoint, server: Endpoint) -> Option<Owner> {
    let v4 = rows::<MIB_TCPROW_OWNER_PID>(AF_INET.into());
    let v4 = v4.iter().map(|row| {
        let local = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
        let remote = Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes());
        (
            (IpAddr::V4(local), port(row.dwLocalPort)),
            (IpAddr::V4(remote), port(row.dwRemotePort)),
            row.dwOwningPid,
        )
    });
    let v6 = rows::<MIB_TCP6ROW_OWNER_PID>(AF_INET6.into());
    let v6 = v6.iter().map(|row| {
        let local = canonical(Ipv6Addr::from(row.ucLocalAddr).into());
        let remote = canonical(Ipv6Addr::from(row.ucRemoteAddr).into());
        (
            (local, port(row.dwLocalPort)),
            (remote, port(row.dwRemotePort)),
            row.dwOwningPid,
        )
    });
    v4.chain(v6)
        .find_map(|(local, remote, pid)| (local == client && remote == server).then_some(pid))
        .map(process_owner)
}

/// The table keeps the port in network order in its low 16 bits.
fn port(value: u32) -> u16 {
    u16::from_be(value as u16)
}

/// The connections of one address family. Both tables are a `u32` count, then
/// the rows, which need only its alignment.
fn rows<Row: Copy>(family: u32) -> Vec<Row> {
    const { assert!(align_of::<Row>() == 4) };
    let mut length = 0;
    let mut buffer: Vec<u32> = Vec::new();
    // Connections opened between two calls can outgrow the buffer.
    for _ in 0..8 {
        // SAFETY: the buffer holds `length` bytes; none at first, which only
        // asks for the length.
        let code = unsafe {
            GetExtendedTcpTable(
                buffer.as_mut_ptr().cast(),
                &mut length,
                0,
                family,
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        match code {
            NO_ERROR if !buffer.is_empty() => {
                let fits = (buffer.len() - 1) * 4 / size_of::<Row>();
                let count = (buffer[0] as usize).min(fits);
                // SAFETY: the call wrote its rows after the count, and `fits`
                // keeps the read inside the buffer.
                return unsafe { std::slice::from_raw_parts(buffer.as_ptr().add(1).cast(), count) }
                    .to_vec();
            }
            NO_ERROR | ERROR_INSUFFICIENT_BUFFER => {
                buffer = vec![0; (length as usize).div_ceil(4) + 64];
                length = (buffer.len() * 4) as u32;
            }
            _ => break,
        }
    }
    Vec::new()
}

fn process_owner(pid: u32) -> Owner {
    // SAFETY: the handle is owned straight away.
    let process = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) });
    let Ok(process) = process else {
        return Owner::Other(format!("process {pid}"));
    };
    if let Ok(user) = process_user(process.as_raw_handle()) {
        return match current_user() {
            Ok(current) if current == user => Owner::Current,
            _ if is_system(&user) => Owner::System,
            _ => Owner::Other(user),
        };
    }
    // An ordinary user can't ask who a service runs as. Tailscale's is known
    // by its file, in a folder only administrators can change, and its
    // session, which a user's own programs aren't in.
    let mut session = u32::MAX;
    // SAFETY: `session` outlives the call.
    let asked = unsafe { ProcessIdToSessionId(pid, &mut session) };
    let mut name = [0_u16; 1024];
    let mut length = name.len() as u32;
    // SAFETY: the buffer holds `length` characters.
    let named = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            name.as_mut_ptr(),
            &mut length,
        )
    };
    if asked != 0 && session == 0 && named != 0 {
        let name = String::from_utf16_lossy(&name[..length as usize]);
        let tailscale = std::env::var_os("ProgramFiles")
            .map(|root| PathBuf::from(root).join(r"Tailscale\tailscaled.exe"));
        if tailscale.is_some_and(|path| path.to_string_lossy().eq_ignore_ascii_case(&name)) {
            return Owner::System;
        }
    }
    Owner::Other(format!("process {pid}"))
}

pub fn machine_addresses() -> Vec<IpAddr> {
    let mut length = 16 * 1024;
    for _ in 0..4 {
        // u64s, so the list's pointers are aligned.
        let mut buffer = vec![0_u64; (length as usize).div_ceil(8)];
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the buffer holds `length` bytes.
        let code = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC.into(),
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                ptr::null(),
                first,
                &mut length,
            )
        };
        match code {
            // SAFETY: the call filled the buffer, which outlives the walk.
            NO_ERROR => return unsafe { addresses(first) },
            ERROR_BUFFER_OVERFLOW => {}
            _ => break,
        }
    }
    Vec::new()
}

/// # Safety
/// `adapter` must head a list `GetAdaptersAddresses` filled in.
unsafe fn addresses(mut adapter: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<IpAddr> {
    let mut found = Vec::new();
    // SAFETY: every link in the list is null or valid, and the family says
    // which address each one holds.
    unsafe {
        while let Some(current) = adapter.as_ref() {
            let mut unicast = current.FirstUnicastAddress.cast_const();
            while let Some(entry) = unicast.as_ref() {
                let address = entry.Address.lpSockaddr;
                match address.as_ref().map(|address| address.sa_family) {
                    Some(AF_INET) => {
                        let v4 = &*address.cast::<SOCKADDR_IN>();
                        found.push(Ipv4Addr::from(v4.sin_addr.S_un.S_addr.to_ne_bytes()).into());
                    }
                    Some(AF_INET6) => {
                        let v6 = &*address.cast::<SOCKADDR_IN6>();
                        found.push(Ipv6Addr::from(v6.sin6_addr.u.Byte).into());
                    }
                    _ => {}
                }
                unicast = entry.Next;
            }
            adapter = current.Next;
        }
    }
    found
}
