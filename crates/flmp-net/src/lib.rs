//! Peer-to-peer QUIC networking over `iroh 1.7` for FLMP.
//!
//! - `NetMode::LocalOnly`: zero external servers (LAN, direct IP, UPnP/PCP/NAT-PMP).
//! - `NetMode::CustomRelay`: connect through a self-hosted HTTPS `iroh-relay`.
//! - `NetMode::PublicRelay`: encrypted public relays for cross-network NAT traversal (no accounts or storage).
//! - End-to-end encrypted Ed25519 TLS + constant-time session secret authentication.
//! - Prioritized QUIC streams for authoritative ops/control + unreliable QUIC datagrams for
//!   zero-HOL-blocking mid-drag previews and presence.

pub mod client;
pub mod framing;
pub mod host;
pub mod ticket;

use iroh::endpoint::{QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;
use thiserror::Error;

pub use client::{ClientCommand, ClientConfig, ClientEvent, SessionClient};
pub use host::{HostCommand, HostConfig, HostCredentials, HostEvent, SessionHost};
pub use ticket::InviteTicket;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("iroh bind error: {0}")]
    Bind(String),
    #[error("connection failed: {0}")]
    Connect(String),
    #[error("invalid invite ticket: {0}")]
    Ticket(String),
    #[error("protocol/codec error: {0}")]
    Codec(String),
    #[error("session rejected by host: {0}")]
    Rejected(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Network privacy and relay mode.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NetMode {
    /// Zero external providers: LAN, direct IPv4/IPv6, and automatic router port mapping (UPnP/PCP).
    #[default]
    LocalOnly,
    /// Connect through a self-hosted `iroh-relay` URL (still E2E encrypted).
    CustomRelay(RelayUrl),
    /// Opt-in public encrypted relays and DNS discovery (`presets::N0`).
    PublicRelay,
}

/// Bind an `iroh::Endpoint` honoring the chosen [`NetMode`].
pub async fn bind_endpoint(
    mode: &NetMode,
    secret_key: Option<SecretKey>,
    accept_incoming: bool,
) -> Result<Endpoint, NetError> {
    let transport_cfg = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(4u32.into())
        .max_concurrent_uni_streams(4u32.into())
        .build();

    let mut builder = match mode {
        NetMode::LocalOnly => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
        NetMode::CustomRelay(url) => Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(RelayMap::from(url.clone()))),
        NetMode::PublicRelay => Endpoint::builder(presets::N0),
    }
    .transport_config(transport_cfg);

    if let Some(sk) = secret_key {
        builder = builder.secret_key(sk);
    }
    if accept_incoming {
        builder = builder.alpns(vec![flmp_protocol::ALPN.to_vec()]);
    }

    let endpoint = builder
        .bind()
        .await
        .map_err(|e| NetError::Bind(e.to_string()))?;

    // If a relay is configured (for either Host or joining Client), wait briefly for home relay
    // registration so the ticket carries it and client handshakes don't burn timeout on cold warmup.
    if !matches!(mode, NetMode::LocalOnly) {
        let wait = if accept_incoming {
            Duration::from_secs(4)
        } else {
            Duration::from_secs(3)
        };
        let _ = tokio::time::timeout(wait, endpoint.online()).await;
    }

    Ok(endpoint)
}

/// Non-intrusively check whether a cached session invite is currently live and reachable.
///
/// Completes the QUIC + Ed25519 TLS + `flmp/1` ALPN handshake against the exact host
/// `EndpointId` and closes without opening a stream, so the host sees no join/leave noise.
pub async fn probe_ticket_online(ticket: &InviteTicket, timeout_dur: Duration) -> bool {
    probe_ticket_online_with_policy(ticket, timeout_dur, true).await
}

/// Reachability check honoring whether the user allows internet relay connections.
pub async fn probe_ticket_online_with_policy(
    ticket: &InviteTicket,
    timeout_dur: Duration,
    allow_relays: bool,
) -> bool {
    let (mode, target_addr) = if allow_relays && ticket.has_relays() {
        (NetMode::PublicRelay, ticket.host_addr.clone())
    } else {
        let local_addr = ticket.local_only_addr();
        if local_addr.addrs.is_empty() {
            return false;
        }
        (NetMode::LocalOnly, local_addr)
    };
    let Ok(endpoint) = bind_endpoint(&mode, None, false).await else {
        return false;
    };
    let expected_id = target_addr.id;
    let online = match tokio::time::timeout(
        timeout_dur,
        endpoint.connect(target_addr, flmp_protocol::ALPN),
    )
    .await
    {
        Ok(Ok(conn)) => {
            let valid = conn.remote_id() == expected_id;
            conn.close(0u32.into(), b"probe");
            valid
        }
        _ => false,
    };
    endpoint.close().await;
    online
}

/// Concurrently check multiple `(session_id, InviteTicket)` entries for online reachability,
/// strictly honoring `allow_relays` so `LocalOnly` users never contact external relay servers.
pub async fn probe_tickets_online(
    entries: Vec<(String, InviteTicket)>,
    timeout_dur: Duration,
    allow_relays: bool,
) -> Vec<(String, bool)> {
    if entries.is_empty() {
        return Vec::new();
    }
    let any_relay = allow_relays && entries.iter().any(|(_, t)| t.has_relays());
    let mode = if any_relay {
        NetMode::PublicRelay
    } else {
        NetMode::LocalOnly
    };
    let Ok(endpoint) = bind_endpoint(&mode, None, false).await else {
        return entries.into_iter().map(|(id, _)| (id, false)).collect();
    };

    let mut handles = Vec::with_capacity(entries.len());
    for (id, ticket) in entries {
        let ep = endpoint.clone();
        handles.push(tokio::spawn(async move {
            let target_addr = if allow_relays {
                ticket.host_addr
            } else {
                let local = ticket.local_only_addr();
                if local.addrs.is_empty() {
                    return (id, false);
                }
                local
            };
            let expected_id = target_addr.id;
            let ok = match tokio::time::timeout(
                timeout_dur,
                ep.connect(target_addr, flmp_protocol::ALPN),
            )
            .await
            {
                Ok(Ok(conn)) => {
                    let valid = conn.remote_id() == expected_id;
                    conn.close(0u32.into(), b"probe");
                    valid
                }
                _ => false,
            };
            (id, ok)
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(pair) = h.await {
            results.push(pair);
        }
    }
    endpoint.close().await;
    results
}

/// Build a dialable [`EndpointAddr`] for `endpoint`, enriching `ep.addr()` with direct
/// bound socket addresses (including the primary LAN IPv4 address and localhost fallback)
/// so `LocalOnly` tickets work reliably on LAN and same-machine tests without external servers.
pub fn collect_dialable_addr(endpoint: &Endpoint) -> EndpointAddr {
    let mut addr = endpoint.addr();
    let lan_ips = detect_local_lan_ipv4s();
    for sock in endpoint.bound_sockets() {
        let ip = sock.ip();
        if !ip.is_unspecified() {
            addr = addr.with_ip_addr(sock);
        } else {
            // Bound on 0.0.0.0 or [::]: advertise detected LAN IPs + loopback on that UDP port.
            if ip.is_ipv4() {
                for &lan in &lan_ips {
                    addr = addr.with_ip_addr(SocketAddr::new(IpAddr::V4(lan), sock.port()));
                }
                addr = addr.with_ip_addr(SocketAddr::new(
                    IpAddr::V4(Ipv4Addr::LOCALHOST),
                    sock.port(),
                ));
            } else if ip.is_ipv6() {
                addr = addr.with_ip_addr(SocketAddr::new(
                    IpAddr::V6(Ipv6Addr::LOCALHOST),
                    sock.port(),
                ));
            }
        }
    }
    addr
}

/// Best-effort local LAN IPv4 discovery without sending any packets on the wire.
/// Queries kernel route selection for internet + RFC1918 destinations so hosts with multiple
/// adapters (e.g., Windows Wi-Fi + WSL/VPN virtual interfaces) still advertise their real LAN IP.
fn detect_local_lan_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for probe in [
        "192.0.2.1:80",
        "192.168.1.1:80",
        "10.0.0.1:80",
        "172.16.0.1:80",
    ] {
        let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
            continue;
        };
        if sock.connect(probe).is_ok()
            && let Ok(local) = sock.local_addr()
            && let IpAddr::V4(v4) = local.ip()
            && !v4.is_loopback()
            && !v4.is_unspecified()
            && !v4.is_link_local()
            && !out.contains(&v4)
        {
            out.push(v4);
        }
    }
    out
}

/// Helper to extract `(relays, direct_addrs)` from an `EndpointAddr`.
pub(crate) fn split_endpoint_addr(addr: &EndpointAddr) -> (Vec<String>, Vec<SocketAddr>) {
    let mut relays = Vec::new();
    let mut ips = Vec::new();
    for ta in &addr.addrs {
        match ta {
            TransportAddr::Relay(url) => relays.push(url.to_string()),
            TransportAddr::Ip(sock) => ips.push(*sock),
            _ => {}
        }
    }
    (relays, ips)
}

pub(crate) fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
