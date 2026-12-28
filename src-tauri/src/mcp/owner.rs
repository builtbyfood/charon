//! Which program listens on a local TCP port, asked of the system: nothing is sent to
//! that program. For a busy MCP port (`steady.rs`), and for the stdio proxy, which hands
//! the token only to the Charon that wrote the endpoint file.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub pid: u32,
    /// The program's file name without ".exe", if the system tells.
    pub name: Option<String>,
}

impl Owner {
    pub fn is_charon(&self) -> bool {
        self.name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case("charon"))
    }
}

/// The listener that a connection to 127.0.0.1:`port` reaches. Err = the system can't
/// say (then nothing may be concluded), Ok(None) = nobody listens.
pub fn of(port: u16) -> Result<Option<Owner>, String> {
    sys::pid(port).map(|pid| {
        pid.map(|pid| Owner {
            pid,
            name: sys::name(pid),
        })
    })
}

#[cfg(windows)]
mod sys {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    pub fn pid(port: u16) -> Result<Option<u32>, String> {
        let mut size = 0u32;
        // The table can grow between the two calls: ask again with the new size.
        for _ in 0..5 {
            // u32s, for the alignment of the rows; one spare, so never empty.
            let mut buf = vec![0u32; size as usize / 4 + 1];
            let mut room = (buf.len() * 4) as u32;
            // SAFETY: `room` is the size of `buf`, which the call fills at most.
            let r = unsafe {
                GetExtendedTcpTable(
                    buf.as_mut_ptr().cast(),
                    &mut room,
                    0,
                    AF_INET as u32,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            match r {
                0 => {
                    const ROW: usize = std::mem::size_of::<MIB_TCPROW_OWNER_PID>() / 4;
                    let (rows, _) = buf[1..].as_chunks::<ROW>();
                    return Ok(super::pick(
                        port,
                        // state, local address, local port, remote address, remote port, pid
                        rows.iter()
                            .take(buf[0] as usize)
                            .map(|r| (r[1].to_ne_bytes(), u16::from_be(r[2] as u16), r[5])),
                    ));
                }
                122 => size = room, // ERROR_INSUFFICIENT_BUFFER
                e => return Err(format!("GetExtendedTcpTable: {e}")),
            }
        }
        Err("GetExtendedTcpTable: the table keeps growing".into())
    }

    pub fn name(pid: u32) -> Option<String> {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: the handle is checked and closed; `len` is the room in `buf`.
        let ok = unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(h);
            ok
        };
        if ok == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
    }
}

#[cfg(target_os = "linux")]
mod sys {
    /// Only the user's own processes can be looked into; another user's listener is an Err.
    pub fn pid(port: u16) -> Result<Option<u32>, String> {
        let table = std::fs::read_to_string("/proc/net/tcp").map_err(|e| e.to_string())?;
        let Some(inode) = super::pick(port, super::proc_listeners(&table).into_iter()) else {
            return Ok(None);
        };
        let link = format!("socket:[{inode}]");
        for dir in std::fs::read_dir("/proc")
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let Some(pid) = dir.file_name().to_str().and_then(|s| s.parse().ok()) else {
                continue;
            };
            let Ok(fds) = std::fs::read_dir(dir.path().join("fd")) else {
                continue;
            };
            for fd in fds.flatten() {
                if std::fs::read_link(fd.path()).is_ok_and(|l| l.as_os_str() == link.as_str()) {
                    return Ok(Some(pid));
                }
            }
        }
        Err("the listener belongs to another user".into())
    }

    pub fn name(pid: u32) -> Option<String> {
        std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .map(|s| s.trim().to_string())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod sys {
    pub fn pid(_: u16) -> Result<Option<u32>, String> {
        Err("not known on this system".into())
    }
    pub fn name(_: u32) -> Option<String> {
        None
    }
}

/// Of the listeners (address, port, whose), the one a connection to 127.0.0.1 reaches:
/// the one on that very address, else one on all addresses.
#[cfg(any(windows, target_os = "linux", test))]
fn pick(port: u16, all: impl Iterator<Item = ([u8; 4], u16, u32)>) -> Option<u32> {
    let mut any = None;
    for (addr, p, who) in all {
        if p == port && addr == [127, 0, 0, 1] {
            return Some(who);
        }
        if p == port && addr == [0; 4] {
            any = Some(who);
        }
    }
    any
}

/// The listeners in /proc/net/tcp: address, port, socket inode.
#[cfg(any(target_os = "linux", test))]
fn proc_listeners(table: &str) -> Vec<([u8; 4], u16, u32)> {
    table
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.get(3) != Some(&"0A") {
                return None; // not LISTEN
            }
            let (addr, port) = f.get(1)?.split_once(':')?;
            Some((
                u32::from_str_radix(addr, 16).ok()?.to_le_bytes(),
                u16::from_str_radix(port, 16).ok()?,
                f.get(9)?.parse().ok()?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listener_a_local_connection_reaches() {
        let all = [
            ([0, 0, 0, 0], 80, 1),
            ([127, 0, 0, 1], 80, 2),
            ([10, 0, 0, 5], 81, 3),
            ([0, 0, 0, 0], 82, 4),
        ];
        let of = |p| pick(p, all.into_iter());
        assert_eq!((of(80), of(81), of(82)), (Some(2), None, Some(4)));
    }

    #[test]
    fn proc_net_tcp_is_read() {
        let t = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:5DC1 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 34567 1 0 100 0 0 10 0\n\
   1: 0100007F:5DC2 0100007F:9999 01 00000000:00000000 00:00000000 00000000  1000        0 34568 1 0 100 0 0 10 0\n";
        assert_eq!(proc_listeners(t), vec![([127, 0, 0, 1], 24001, 34567)]);
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn this_process_is_found_by_its_listener() {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let o = of(port).unwrap().unwrap();
        assert_eq!(o.pid, std::process::id());
        assert!(
            o.name.as_deref().unwrap_or_default().starts_with("charon"),
            "{o:?}"
        );
        assert!(!o.is_charon(), "a test program isn't Charon: {o:?}");
        drop(l);
        assert_eq!(of(port).unwrap(), None);
    }
}
