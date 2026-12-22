//! Which program is at the other end of a loopback connection. Loopback has
//! no login of its own: another Windows account on this PC can connect to it
//! too, so what only this account may read is checked here.
use std::net::SocketAddr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    pub same_user: bool,
    pub this_process: bool,
}

/// The port this API listens on, kept beside its routes.
#[derive(Clone, Copy, Debug)]
pub struct OwnPort(pub u16);

/// The program that connected from `peer` to `port` on this PC. None when it
/// cannot be told, which callers treat as a refusal.
pub fn connected(peer: SocketAddr, port: u16) -> Option<Program> {
    find(peer, Some(port))
}

/// The program listening on `address` on this PC.
pub fn listening(address: SocketAddr) -> Option<Program> {
    find(address, None)
}

#[cfg(windows)]
fn find(local: SocketAddr, remote: Option<u16>) -> Option<Program> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
        TCP_TABLE_OWNER_PID_CONNECTIONS, TCP_TABLE_OWNER_PID_LISTENER,
    };
    const AF_INET: u32 = 2;
    let SocketAddr::V4(local) = local else {
        return None;
    };
    let class = if remote.is_some() {
        TCP_TABLE_OWNER_PID_CONNECTIONS
    } else {
        TCP_TABLE_OWNER_PID_LISTENER
    };
    let mut size = 64 * 1024u32;
    let mut table: Vec<u32> = vec![];
    let mut status = 1;
    // The table can grow between two calls.
    for _ in 0..4 {
        table = vec![0; size as usize / 4 + 1];
        // SAFETY: the buffer holds at least `size` bytes, aligned for the
        // table's 32-bit fields.
        status = unsafe {
            GetExtendedTcpTable(table.as_mut_ptr().cast(), &mut size, 0, AF_INET, class, 0)
        };
        if status == 0 {
            break;
        }
    }
    if status != 0 {
        return None;
    }
    let count = *table.first()? as usize;
    let start = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
    let fits = (table.len() * 4 - start) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
    // SAFETY: Windows wrote `count` rows after the header; `fits` bounds the
    // slice by the buffer whatever it wrote.
    let rows = unsafe {
        std::slice::from_raw_parts(
            table
                .as_ptr()
                .cast::<u8>()
                .add(start)
                .cast::<MIB_TCPROW_OWNER_PID>(),
            count.min(fits),
        )
    };
    let port = |raw: u32| u16::from_be(raw as u16);
    let ip = |raw: u32| std::net::Ipv4Addr::from(raw.to_ne_bytes());
    let found = |address: std::net::Ipv4Addr| {
        rows.iter().find(|row| {
            port(row.dwLocalPort) == local.port()
                && ip(row.dwLocalAddr) == address
                && remote.is_none_or(|remote| {
                    ip(row.dwRemoteAddr).is_loopback() && port(row.dwRemotePort) == remote
                })
        })
    };
    // Whoever listens on this very address answers before one on all of them.
    let row = match (found(*local.ip()), remote) {
        (None, None) => found(std::net::Ipv4Addr::UNSPECIFIED)?,
        (row, _) => row?,
    };
    let this_process = row.dwOwningPid == std::process::id();
    Some(Program {
        same_user: this_process || same_user(row.dwOwningPid),
        this_process,
    })
}

/// Whether process `pid` runs as this process's Windows account. False when
/// it cannot be opened, as for another account's.
#[cfg(windows)]
fn same_user(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // The user's SID, inside the buffer it was returned in.
    fn user(process: HANDLE) -> Option<Vec<u64>> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `process` is open; the token is closed below, once.
        unsafe {
            if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut buffer = vec![0u64; 32];
            let mut size = 0;
            let ok = GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut size,
            );
            CloseHandle(token);
            (ok != 0).then_some(buffer)
        }
    }

    // SAFETY: the handle is closed once; both buffers hold a TOKEN_USER whose
    // SID pointer points into the same, still live buffer.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let theirs = user(process);
        CloseHandle(process);
        let (Some(theirs), Some(ours)) = (theirs, user(GetCurrentProcess())) else {
            return false;
        };
        let sid = |buffer: &[u64]| (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        EqualSid(sid(&theirs), sid(&ours)) != 0
    }
}

/// Linux lists each connection's user, not its process.
#[cfg(not(windows))]
fn find(local: SocketAddr, remote: Option<u16>) -> Option<Program> {
    use std::os::unix::fs::MetadataExt;
    let SocketAddr::V4(local) = local else {
        return None;
    };
    let shown = |address: &std::net::SocketAddrV4| {
        format!(
            "{:08X}:{:04X}",
            u32::from_ne_bytes(address.ip().octets()),
            address.port()
        )
    };
    let table = std::fs::read_to_string("/proc/net/tcp").ok()?;
    let own = std::fs::metadata("/proc/self").ok()?.uid();
    let any = format!("00000000:{:04X}", local.port());
    let found = |address: String| -> Option<u32> {
        table.lines().skip(1).find_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let matches = *fields.get(1)? == address
                && match remote {
                    Some(remote) => fields.get(2)?.ends_with(&format!(":{remote:04X}")),
                    None => *fields.get(3)? == "0A",
                };
            matches.then(|| fields.get(7)?.parse().ok()).flatten()
        })
    };
    // Whoever listens on this very address answers before one on all of them.
    let user = match (found(shown(&local)), remote) {
        (None, None) => found(any)?,
        (user, _) => user?,
    };
    Some(Program {
        same_user: user == own,
        this_process: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_both_ends_of_a_loopback_connection() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let own = listener.local_addr().unwrap();
        let client = std::net::TcpStream::connect(own).unwrap();
        let peer = client.local_addr().unwrap();
        assert!(connected(peer, own.port()).unwrap().same_user);
        assert!(listening(own).unwrap().same_user);
        assert_eq!(connected(own, 1), None);
        drop(listener);
        assert_eq!(listening(own), None);
    }
}
