//! Compact, copy-pasteable `flmp1...` session invite tickets with strict SSRF & size bounds.

use crate::{NetError, split_endpoint_addr};
use flmp_protocol::{Role, sanitize_display_name};
use iroh::{EndpointAddr, EndpointId, RelayUrl};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

const TICKET_PREFIX: &str = "flmp1";
const TICKET_VERSION: u8 = 1;
const MAX_ENCODED_TICKET_CHARS: usize = 4_096;
const MAX_TICKET_SESSION_NAME_BYTES: usize = 128;
const MAX_TICKET_RELAYS: usize = 4;
const MAX_TICKET_DIRECT_ADDRS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteTicket {
    pub session_name: String,
    pub host_addr: EndpointAddr,
    pub session_secret: [u8; 32],
    pub role: Role,
}

#[derive(Serialize, Deserialize)]
struct WireTicket {
    version: u8,
    session_name: String,
    host_id: [u8; 32],
    relays: Vec<String>,
    direct_addrs: Vec<SocketAddr>,
    session_secret: [u8; 32],
    role: Role,
}

/// Validate that a relay URL embedded in an untrusted invite ticket uses HTTPS and points to a
/// public DNS hostname (blocking cleartext `http://` and loopback/RFC1918/link-local SSRF).
fn is_safe_public_relay_url(url: &RelayUrl) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    let Some(host_str) = url.host_str() else {
        return false;
    };
    let clean_host = host_str.trim_matches(['[', ']']).to_ascii_lowercase();
    if clean_host.is_empty()
        || clean_host == "localhost"
        || clean_host.ends_with(".localhost")
        || clean_host.ends_with(".local")
        || clean_host.parse::<IpAddr>().is_ok()
    {
        return false;
    }
    clean_host.contains('.')
}

impl InviteTicket {
    /// Stable hex identifier for the session's host endpoint (used to deduplicate cached sessions).
    pub fn host_id_hex(&self) -> String {
        let mut s = String::with_capacity(64);
        for b in self.host_addr.id.as_bytes() {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    /// True if this invite carries at least one encrypted relay URL (internet play enabled).
    pub fn has_relays(&self) -> bool {
        let (relays, _) = split_endpoint_addr(&self.host_addr);
        !relays.is_empty()
    }

    /// Direct `IP:port` addresses embedded in this invite ticket.
    pub fn direct_addrs(&self) -> Vec<SocketAddr> {
        let (_, ips) = split_endpoint_addr(&self.host_addr);
        ips
    }

    /// Return a copy of `host_addr` stripped of any relay URLs so `NetMode::LocalOnly`
    /// connects strictly over direct LAN / IP addresses without touching external servers.
    pub fn local_only_addr(&self) -> EndpointAddr {
        let mut addr = EndpointAddr::new(self.host_addr.id);
        for sock in self.direct_addrs() {
            addr = addr.with_ip_addr(sock);
        }
        addr
    }

    pub fn encode(&self) -> String {
        let (relays, direct_addrs) = split_endpoint_addr(&self.host_addr);
        let wire = WireTicket {
            version: TICKET_VERSION,
            session_name: self.session_name.clone(),
            host_id: *self.host_addr.id.as_bytes(),
            relays,
            direct_addrs,
            session_secret: self.session_secret,
            role: self.role,
        };
        let bytes = postcard::to_stdvec(&wire).expect("WireTicket serialization is infallible");
        let mut out = String::from(TICKET_PREFIX);
        data_encoding::BASE32_NOPAD.encode_append(&bytes, &mut out);
        out.make_ascii_lowercase();
        out
    }

    pub fn decode(input: &str) -> Result<Self, NetError> {
        let trimmed = input.trim();
        if trimmed.len() > MAX_ENCODED_TICKET_CHARS {
            return Err(NetError::Ticket(
                "invite ticket exceeds maximum length".into(),
            ));
        }
        let Some(body) = trimmed.strip_prefix(TICKET_PREFIX) else {
            return Err(NetError::Ticket(format!(
                "ticket must start with {TICKET_PREFIX:?}"
            )));
        };
        let bytes = data_encoding::BASE32_NOPAD
            .decode(body.to_ascii_uppercase().as_bytes())
            .map_err(|e| NetError::Ticket(format!("base32 decode: {e}")))?;
        let wire: WireTicket = postcard::from_bytes(&bytes)
            .map_err(|e| NetError::Ticket(format!("postcard decode: {e}")))?;
        if wire.version != TICKET_VERSION {
            return Err(NetError::Ticket(format!(
                "unsupported ticket version {}",
                wire.version
            )));
        }
        if wire.session_name.len() > MAX_TICKET_SESSION_NAME_BYTES {
            return Err(NetError::Ticket("session name too long".into()));
        }
        if wire.relays.len() > MAX_TICKET_RELAYS {
            return Err(NetError::Ticket("too many relay URLs in ticket".into()));
        }
        if wire.direct_addrs.len() > MAX_TICKET_DIRECT_ADDRS {
            return Err(NetError::Ticket(
                "too many direct addresses in ticket".into(),
            ));
        }

        let id = EndpointId::from_bytes(&wire.host_id)
            .map_err(|e| NetError::Ticket(format!("invalid endpoint id: {e}")))?;
        let mut host_addr = EndpointAddr::new(id);
        for r in wire.relays {
            let url = RelayUrl::from_str(&r)
                .map_err(|_| NetError::Ticket("malformed relay URL in ticket".into()))?;
            if !is_safe_public_relay_url(&url) {
                return Err(NetError::Ticket(
                    "relay URL in ticket must use HTTPS on a public domain".into(),
                ));
            }
            host_addr = host_addr.with_relay_url(url);
        }
        for sock in wire.direct_addrs {
            if !sock.ip().is_unspecified() && !sock.ip().is_multicast() && sock.port() != 0 {
                host_addr = host_addr.with_ip_addr(sock);
            }
        }
        let clean_name = sanitize_display_name(&wire.session_name, 64);
        Ok(Self {
            session_name: if clean_name.is_empty() {
                "FLMP Session".into()
            } else {
                clean_name
            },
            host_addr,
            session_secret: wire.session_secret,
            role: wire.role,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use std::net::Ipv4Addr;

    #[test]
    fn invite_ticket_roundtrip_and_ssrf_rejection() {
        let sk = SecretKey::generate();
        let addr = EndpointAddr::new(sk.public()).with_ip_addr(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 42)),
            54321,
        ));
        let ticket = InviteTicket {
            session_name: "Late Night Trap".into(),
            host_addr: addr,
            session_secret: [0xAB; 32],
            role: Role::Editor,
        };
        let encoded = ticket.encode();
        assert!(encoded.starts_with("flmp1"));
        let decoded = InviteTicket::decode(&encoded).unwrap();
        assert_eq!(decoded, ticket);

        // Reject cleartext http:// and localhost/IP-literal SSRF relay URLs in crafted tickets.
        for bad_relay in [
            "http://relay.example.com/",
            "https://127.0.0.1:8443/",
            "https://169.254.169.254/",
            "https://localhost/",
            "https://router.local/",
        ] {
            let wire = WireTicket {
                version: TICKET_VERSION,
                session_name: "Trap".into(),
                host_id: *sk.public().as_bytes(),
                relays: vec![bad_relay.into()],
                direct_addrs: Vec::new(),
                session_secret: [1u8; 32],
                role: Role::Editor,
            };
            let bytes = postcard::to_stdvec(&wire).unwrap();
            let mut bad_str = String::from(TICKET_PREFIX);
            data_encoding::BASE32_NOPAD.encode_append(&bytes, &mut bad_str);
            assert!(
                InviteTicket::decode(&bad_str).is_err(),
                "expected SSRF/scheme rejection for {bad_relay}"
            );
        }
    }
}
