//! Ports for the game's own listeners (a game server's UDP port, a token endpoint, BRP), found
//! the way the MCP port is: the preferred port if it is free, else the next ones — so a second
//! game, or a second server, on one machine starts without a flag. A game records what it got
//! in [`McpHarnessConfig::ports`](crate::McpHarnessConfig::ports), which `client_info` and
//! `run.json` report, so an agent reads a server's game port over MCP and starts its clients
//! with it.

/// One socket a port must take, at an offset from the port found: a game whose token endpoint
/// sits on the port after its UDP game port asks for `[Udp(0), Tcp(1)]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortUse {
    /// A UDP socket on the port plus this offset.
    Udp(u16),
    /// A TCP listener on the port plus this offset.
    Tcp(u16),
}

/// The first port, of [`MCP_PORT_SEARCH`](crate::MCP_PORT_SEARCH) from `preferred`, at which
/// every one of `uses` can bind on every interface (`0.0.0.0`, which also finds a listener on
/// one address), never one that would put a socket on 15703. The sockets are closed again
/// before it returns — the game binds them itself — but the ports stay *claimed* for the
/// process's life: an exclusive lock on a file per port in the runtime directory
/// (`$XDG_RUNTIME_DIR` or the temp directory, `bevy_mcp_harness-ports/`), which the OS drops
/// when the process ends. A game started at the same moment, which would find the same port
/// still unbound, skips a claimed one (five clients launched at once all chose BRP 15702,
/// and four failed to bind it). A process that isn't a harness game can still take a port
/// between the probe and the game's bind; the game's own bind then fails as it would
/// without this. `None`: no candidate is free.
pub fn find_free_port(preferred: u16, uses: &[PortUse]) -> Option<u16> {
    search(preferred, uses, true)
}

fn search(preferred: u16, uses: &[PortUse], claiming: bool) -> Option<u16> {
    crate::mcp::candidate_ports(preferred, false)
        .into_iter()
        .find(|&port| free_at(port, uses, claiming))
}

/// [`find_free_port`], or exactly `port` when `exact` (a port the user named: a taken one
/// fails in the game's own bind, which says so), or `preferred` when nothing is free.
pub fn choose_port(preferred: u16, explicit: Option<u16>, uses: &[PortUse]) -> u16 {
    match explicit {
        Some(port) => port,
        None => find_free_port(preferred, uses).unwrap_or(preferred),
    }
}

/// The claims this process holds, for its whole life.
static CLAIMS: std::sync::Mutex<Vec<std::fs::File>> = std::sync::Mutex::new(Vec::new());

fn claims_dir() -> std::path::PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(std::env::temp_dir)
        .join("bevy_mcp_harness-ports")
}

/// An exclusive lock on `port`'s claim file, or `None` when another open claim holds it (any
/// process, this one included). A directory that can't be written claims nothing and
/// refuses nothing: the socket probe alone decides then.
fn claim(port: u16) -> Option<Option<std::fs::File>> {
    let dir = claims_dir();
    let file = std::fs::create_dir_all(&dir).and_then(|()| {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(format!("{port}.lock")))
    });
    let Ok(file) = file else {
        return Some(None);
    };
    match file.try_lock() {
        Ok(()) => Some(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => None,
        Err(std::fs::TryLockError::Error(_)) => Some(None),
    }
}

/// A claim on one port, held until it is [kept](Claim::keep) for the process's life or
/// dropped (released).
pub(crate) struct Claim(Option<std::fs::File>);

impl Claim {
    pub(crate) fn keep(self) {
        CLAIMS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(self.0);
    }
}

/// Claims `port`; `None` when another claim holds it.
pub(crate) fn claim_port(port: u16) -> Option<Claim> {
    claim(port).map(Claim)
}

fn free_at(port: u16, uses: &[PortUse], claiming: bool) -> bool {
    use std::net::{Ipv4Addr, TcpListener, UdpSocket};
    let mut held = (Vec::new(), Vec::new());
    let mut claims = Vec::new();
    for use_ in uses {
        let offset = match use_ {
            PortUse::Udp(offset) | PortUse::Tcp(offset) => *offset,
        };
        let Some(at) = port.checked_add(offset) else {
            return false;
        };
        if at == crate::mcp::BRP_RENDER_PORT {
            return false;
        }
        if claiming {
            match claim(at) {
                Some(file) => claims.extend(file),
                None => return false,
            }
        }
        match use_ {
            PortUse::Udp(_) => match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, at)) {
                Ok(socket) => held.0.push(socket),
                Err(_) => return false,
            },
            PortUse::Tcp(_) => match TcpListener::bind((Ipv4Addr::UNSPECIFIED, at)) {
                Ok(listener) => held.1.push(listener),
                Err(_) => return false,
            },
        }
    }
    CLAIMS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .extend(claims);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, TcpListener, UdpSocket};

    /// A base port whose next three ports are free for UDP and TCP (probed), so a test can
    /// hold some of them.
    fn free_run() -> u16 {
        (0..256)
            .find_map(|_| {
                let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
                let base = probe.local_addr().ok()?.port();
                drop(probe);
                (base < u16::MAX - 4
                    && (0..4).all(|i| {
                        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, base + i)).is_ok()
                            && TcpListener::bind((Ipv4Addr::UNSPECIFIED, base + i)).is_ok()
                    }))
                .then_some(base)
            })
            .expect("four free ports in a row")
    }

    /// A port held for UDP moves a UDP request on; a TCP listener at its offset moves a pair
    /// on too; a free preferred port is kept (the sockets alone, no claims).
    #[test]
    fn a_held_socket_moves_the_port_on() {
        let base = free_run();
        let find = |uses: &[PortUse]| search(base, uses, false);
        assert_eq!(find(&[PortUse::Udp(0)]), Some(base));
        let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, base)).unwrap();
        assert_eq!(find(&[PortUse::Udp(0)]), Some(base + 1));
        assert_eq!(
            find(&[PortUse::Tcp(0)]),
            Some(base),
            "UDP and TCP ports are separate"
        );
        // A token endpoint on the next port, TCP base+2 taken: base has its UDP held, base+1
        // would put its token on base+2, so the pair goes to base+2 (UDP +2, TCP +3).
        let tcp = TcpListener::bind((Ipv4Addr::UNSPECIFIED, base + 2)).unwrap();
        assert_eq!(find(&[PortUse::Udp(0), PortUse::Tcp(1)]), Some(base + 2));
        assert_eq!(
            choose_port(base, Some(base), &[PortUse::Udp(0)]),
            base,
            "named: kept"
        );
        drop((udp, tcp));
        assert_eq!(find(&[PortUse::Udp(0)]), Some(base), "closed again");
    }

    /// A port found is claimed for the process's life: a second search — another game started
    /// at the same moment, which would find it still unbound — takes the next one, and the
    /// claim file stays locked for any other opener.
    #[test]
    fn a_found_port_stays_claimed() {
        let base = free_run();
        let first = find_free_port(base, &[PortUse::Tcp(0)]).unwrap();
        let second = find_free_port(base, &[PortUse::Tcp(0)]).unwrap();
        assert_eq!((first, second), (base, base + 1));
        assert!(claim(first).is_none(), "the claim file stays locked");
        assert!(claim(base + 2).is_some(), "an unclaimed port's file locks");
    }

    #[test]
    fn no_socket_lands_on_bevy_remotes_render_port() {
        assert!(!free_at(15702, &[PortUse::Tcp(1)], false));
    }
}
